//! Scan-Thread: liest periodisch den Scan-Cache und löst neue Scans aus.
//!
//! Neue Scans: direkt über nl80211 (braucht CAP_NET_ADMIN), sonst über das Hilfsprogramm
//! (`wifidiver-monitor --scan`, hat die Capability), sonst über NetworkManager
//! (`nmcli dev wifi rescan`), sonst wird nur der Cache gelesen (der füllt sich, wenn ein anderes
//! Programm scannt).

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use wd_core::wifi::AccessPoint;
use wd_core::wifi::link::LinkInfo;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::oui::OuiDb;

#[derive(Debug)]
pub enum WifiEvent {
    /// vollständige Liste eines Scans
    Aps {
        iface: String,
        aps: Vec<AccessPoint>,
    },
    /// Hinweis (z.B. „nur Kernel-Cache“); leer = alles normal
    Status(String),
    /// Zustand der Verbindung (etwa jede Sekunde)
    Link(Box<LinkInfo>),
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct IfaceInfo {
    pub name: String,
    pub monitor: bool,
    /// mit einem Netz verbunden (Linux: operstate „up“); die Karte ist dann auf dessen Kanal
    /// festgelegt, der Monitormodus kann nicht wechseln
    pub connected: bool,
}

/// WLAN-Interfaces (Linux: über nl80211)
pub fn interfaces() -> Vec<IfaceInfo> {
    #[cfg(target_os = "linux")]
    {
        crate::nl80211::Nl80211::open()
            .and_then(|mut nl| nl.interfaces())
            .map(|v| {
                v.into_iter()
                    .map(|i| {
                        let monitor = i.iftype == crate::nl80211::IFTYPE_MONITOR;
                        let up =
                            std::fs::read_to_string(format!("/sys/class/net/{}/operstate", i.name))
                                .is_ok_and(|s| s.trim() == "up");
                        IfaceInfo {
                            connected: up && !monitor,
                            monitor,
                            name: i.name,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    #[cfg(target_os = "macos")]
    return crate::corewlan::interfaces();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    Vec::new()
}

enum Cmd {
    Interval(f32),
    Iface(String),
    Paused(bool),
    Now,
}

pub struct WifiScanner {
    cmds: Sender<Cmd>,
    events: Receiver<WifiEvent>,
}

impl WifiScanner {
    /// `iface` leer = erstes geeignetes Interface
    pub fn start(iface: &str, interval_s: f32, paused: bool) -> Self {
        let (ctx, crx) = mpsc::channel();
        let (etx, erx) = mpsc::channel();
        let w = Worker {
            cmds: crx,
            tx: etx,
            iface: iface.to_string(),
            interval_s,
            paused,
        };
        std::thread::Builder::new()
            .name("wifi-scan".into())
            .spawn(move || w.run())
            .expect("Thread für WLAN-Scan");
        Self {
            cmds: ctx,
            events: erx,
        }
    }

    pub fn set_interval(&self, s: f32) {
        self.cmds.send(Cmd::Interval(s)).ok();
    }
    pub fn set_iface(&self, name: &str) {
        self.cmds.send(Cmd::Iface(name.to_string())).ok();
    }
    pub fn set_paused(&self, p: bool) {
        self.cmds.send(Cmd::Paused(p)).ok();
    }
    pub fn scan_now(&self) {
        self.cmds.send(Cmd::Now).ok();
    }

    pub fn poll(&self) -> Vec<WifiEvent> {
        self.events.try_iter().collect()
    }
}

struct Worker {
    cmds: Receiver<Cmd>,
    tx: Sender<WifiEvent>,
    iface: String,
    interval_s: f32,
    paused: bool,
}

impl Worker {
    /// Höchstens `d` auf Befehle warten
    fn wait(&mut self, d: Duration) -> Wake {
        let until = Instant::now() + d;
        loop {
            let rest = until.saturating_duration_since(Instant::now());
            match self.cmds.recv_timeout(rest) {
                Ok(Cmd::Interval(s)) => self.interval_s = s,
                Ok(Cmd::Iface(n)) => {
                    self.iface = n;
                    return Wake::Scan;
                }
                Ok(Cmd::Paused(p)) => {
                    self.paused = p;
                    if !p {
                        return Wake::Scan;
                    }
                }
                Ok(Cmd::Now) if !self.paused => return Wake::Scan,
                Ok(Cmd::Now) => {}
                Err(RecvTimeoutError::Timeout) => return Wake::Timeout,
                Err(RecvTimeoutError::Disconnected) => return Wake::Quit,
            }
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn run(mut self) {
        self.tx
            .send(WifiEvent::Error(
                "WLAN-Scan auf dieser Plattform noch nicht umgesetzt".into(),
            ))
            .ok();
        while !matches!(self.wait(Duration::from_secs(3600)), Wake::Quit) {}
    }

    /// macOS: CoreWLAN; scannt im Intervall, dazwischen jede Sekunde die Verbindung
    #[cfg(target_os = "macos")]
    fn run(mut self) {
        use crate::corewlan;

        let oui = OuiDb::load();
        let t0 = Instant::now();
        let mut last_status = None::<String>;
        loop {
            let Some(i) = corewlan::interface(&self.iface) else {
                let msg = if self.iface.is_empty() {
                    "kein WLAN-Interface gefunden (zum Testen: WLAN > Quelle > Demo)".to_string()
                } else {
                    format!("WLAN-Interface {} nicht gefunden", self.iface)
                };
                self.tx.send(WifiEvent::Error(msg)).ok();
                if matches!(self.wait(Duration::from_secs(5)), Wake::Quit) {
                    return;
                }
                continue;
            };
            // SAFETY: Eigenschaft lesen
            let name = unsafe { i.interfaceName() }
                .map(|n| n.to_string())
                .unwrap_or_default();
            let mut status = String::new();
            if !self.paused {
                match corewlan::scan(&i) {
                    Ok(mut s) => {
                        for ap in &mut s.aps {
                            ap.vendor = oui.lookup(&ap.bssid);
                        }
                        if s.hidden_by_os > 0 && s.aps.is_empty() {
                            status = corewlan::LOCATION_HINT.into();
                        }
                        let ev = WifiEvent::Aps {
                            iface: name.clone(),
                            aps: s.aps,
                        };
                        if self.tx.send(ev).is_err() {
                            return;
                        }
                    }
                    Err(e) => status = format!("Scan: {e}"),
                }
            }
            if last_status.as_ref() != Some(&status) {
                self.tx.send(WifiEvent::Status(status.clone())).ok();
                last_status = Some(status);
            }
            let next = Instant::now() + Duration::from_secs_f32(self.interval_s.clamp(1.0, 600.0));
            loop {
                let link = corewlan::link(&i, t0.elapsed().as_secs_f64());
                if self.tx.send(WifiEvent::Link(Box::new(link))).is_err() {
                    return;
                }
                let rest = next.saturating_duration_since(Instant::now());
                if rest.is_zero() && !self.paused {
                    break;
                }
                let step = if self.paused {
                    Duration::from_secs(1)
                } else {
                    rest.min(Duration::from_secs(1))
                };
                match self.wait(step) {
                    Wake::Quit => return,
                    Wake::Scan => break,
                    Wake::Timeout => {}
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn run(mut self) {
        use crate::nl80211::{IFTYPE_MONITOR, Nl80211, Trigger};

        let oui = OuiDb::load();
        let nm = nm_running();
        // Hilfsprogramm mit CAP_NET_ADMIN (falls installiert) zum Auslösen der Scans
        let helper = crate::monitor::helper_status().ok();
        let mut nl: Option<Nl80211> = None;
        let mut last_status = None::<String>;
        let t0 = Instant::now();
        loop {
            if nl.is_none() {
                match Nl80211::open() {
                    Ok(n) => nl = Some(n),
                    Err(e) => {
                        self.tx.send(WifiEvent::Error(format!("nl80211: {e}"))).ok();
                        if matches!(self.wait(Duration::from_secs(5)), Wake::Quit) {
                            return;
                        }
                        continue;
                    }
                }
            }
            let n = nl.as_mut().unwrap();
            let ifs = n.interfaces().unwrap_or_default();
            let chosen = ifs
                .iter()
                .find(|i| i.name == self.iface && i.iftype != IFTYPE_MONITOR)
                .or_else(|| {
                    if self.iface.is_empty() {
                        ifs.iter().find(|i| i.iftype != IFTYPE_MONITOR)
                    } else {
                        None
                    }
                })
                .cloned();
            let mut status = String::new();
            match chosen.clone().filter(|_| !self.paused) {
                None if self.paused && chosen.is_some() => {}
                None => {
                    let msg = if self.iface.is_empty() {
                        "kein WLAN-Interface gefunden (zum Testen: WLAN > Quelle > Demo)"
                            .to_string()
                    } else if ifs.iter().any(|i| i.name == self.iface) {
                        format!(
                            "{} ist im Monitormodus – dort gibt es keinen Scan",
                            self.iface
                        )
                    } else {
                        format!("WLAN-Interface {} nicht gefunden", self.iface)
                    };
                    self.tx.send(WifiEvent::Error(msg)).ok();
                }
                Some(i) => {
                    if !iface_up(&i.name) {
                        status = format!(
                            "{} ist ausgeschaltet (down) – z.B. „sudo ip link set {} up“",
                            i.name, i.name
                        );
                    }
                    match n.scan_dump(i.index) {
                        Ok(mut aps) => {
                            for ap in &mut aps {
                                ap.vendor = oui.lookup(&ap.bssid);
                            }
                            if self
                                .tx
                                .send(WifiEvent::Aps {
                                    iface: i.name.clone(),
                                    aps,
                                })
                                .is_err()
                            {
                                return;
                            }
                        }
                        Err(e) => {
                            self.tx
                                .send(WifiEvent::Error(format!("Scan-Cache von {}: {e}", i.name)))
                                .ok();
                            nl = None; // Socket neu öffnen
                        }
                    }
                    // nächsten Scan auslösen; das Ergebnis liest der nächste Durchgang
                    if let Some(n) = nl.as_mut() {
                        match n.trigger_scan(i.index) {
                            Trigger::Started | Trigger::Busy => {}
                            // ausgeschaltetes Interface: das Hilfsprogramm schaltet es ein
                            Trigger::NotPermitted | Trigger::Failed(libc::ENETDOWN)
                                if helper.is_some() =>
                            {
                                if let Err(e) = helper_scan(helper.as_deref().unwrap(), &i.name)
                                    && status.is_empty()
                                {
                                    status = e;
                                }
                            }
                            Trigger::NotPermitted if nm => nm_rescan(&i.name),
                            Trigger::NotPermitted => {
                                if status.is_empty() {
                                    status = "Scan auslösen braucht CAP_NET_ADMIN, das Hilfsprogramm (cd helper && make && sudo make install) oder NetworkManager – es wird nur der Kernel-Cache gelesen".into();
                                }
                            }
                            Trigger::Failed(e) if status.is_empty() => {
                                status = format!(
                                    "Scan auslösen: {}",
                                    std::io::Error::from_raw_os_error(e)
                                );
                            }
                            Trigger::Failed(_) => {}
                        }
                    }
                }
            }
            if last_status.as_ref() != Some(&status) {
                self.tx.send(WifiEvent::Status(status.clone())).ok();
                last_status = Some(status);
            }
            // bis zum nächsten Scan: jede Sekunde die Verbindung abfragen
            let next = Instant::now() + Duration::from_secs_f32(self.interval_s.clamp(1.0, 600.0));
            loop {
                if let (Some(i), Some(n)) = (&chosen, nl.as_mut()) {
                    let link = query_link(n, i, t0);
                    if self.tx.send(WifiEvent::Link(Box::new(link))).is_err() {
                        return;
                    }
                }
                let rest = next.saturating_duration_since(Instant::now());
                if rest.is_zero() && !self.paused {
                    break;
                }
                let step = if self.paused {
                    Duration::from_secs(1)
                } else {
                    rest.min(Duration::from_secs(1))
                };
                match self.wait(step) {
                    Wake::Quit => return,
                    Wake::Scan => break,
                    Wake::Timeout => {}
                }
            }
        }
    }
}

enum Wake {
    Timeout,
    Scan,
    Quit,
}

/// Verbindung eines Interface abfragen (Fehler = als „nicht verbunden“ melden)
#[cfg(target_os = "linux")]
fn query_link(
    n: &mut crate::nl80211::Nl80211,
    i: &crate::nl80211::Interface,
    t0: Instant,
) -> LinkInfo {
    let station = n.station(i.index).ok().flatten();
    let survey = if station.is_some() {
        n.survey(i.index).ok().flatten()
    } else {
        None
    };
    // SSID/Frequenz ändern sich beim Roaming: frisch lesen
    let cur = n
        .interfaces()
        .ok()
        .and_then(|v| v.into_iter().find(|x| x.index == i.index));
    LinkInfo {
        iface: i.name.clone(),
        ssid: cur.as_ref().map_or(i.ssid.clone(), |c| c.ssid.clone()),
        freq: cur.and_then(|c| c.freq),
        station,
        survey,
        t: t0.elapsed().as_secs_f64(),
    }
}

#[cfg(target_os = "linux")]
fn iface_up(name: &str) -> bool {
    std::fs::read_to_string(format!("/sys/class/net/{name}/flags"))
        .ok()
        .and_then(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok())
        .is_none_or(|f| f & 1 != 0)
}

#[cfg(target_os = "linux")]
fn nm_running() -> bool {
    run_with_timeout(
        "nmcli",
        &["-t", "-f", "RUNNING", "general"],
        Duration::from_secs(3),
    )
    .is_some_and(|out| out.contains("running"))
}

#[cfg(target_os = "linux")]
fn nm_rescan(iface: &str) {
    // NetworkManager begrenzt die Rate selbst; Fehler (z.B. „Scanning not allowed“) sind harmlos
    let _ = run_with_timeout(
        "nmcli",
        &["dev", "wifi", "rescan", "ifname", iface],
        Duration::from_secs(5),
    );
}

/// Scan über das Hilfsprogramm auslösen (`wifidiver-monitor --scan IFACE`)
#[cfg(target_os = "linux")]
fn helper_scan(helper: &std::path::Path, iface: &str) -> Result<(), String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut c = Command::new(helper)
        .args(["--scan", iface])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Hilfsprogramm: {e}"))?;
    let until = Instant::now() + Duration::from_secs(5);
    let st = loop {
        match c.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = c.kill();
                let _ = c.wait();
                return Err("Hilfsprogramm antwortet nicht".into());
            }
        }
    };
    match st.code() {
        // 0 = gestartet, 3 = es läuft schon ein Scan
        Some(0 | 3) => Ok(()),
        Some(2) => Err(
            "Hilfsprogramm kennt --scan noch nicht – neu installieren: cd helper && make && \
             sudo make install"
                .into(),
        ),
        _ => {
            let mut e = String::new();
            if let Some(mut err) = c.stderr.take() {
                let _ = err.read_to_string(&mut e);
            }
            Err(format!("Scan auslösen (Hilfsprogramm): {}", e.trim()))
        }
    }
}

/// Programm starten, höchstens `t` warten; stdout bei Erfolg
#[cfg(target_os = "linux")]
fn run_with_timeout(prog: &str, args: &[&str], t: Duration) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut c = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let until = Instant::now() + t;
    loop {
        match c.try_wait() {
            Ok(Some(st)) => {
                let mut s = String::new();
                c.stdout.take()?.read_to_string(&mut s).ok()?;
                return st.success().then_some(s);
            }
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = c.kill();
                let _ = c.wait();
                return None;
            }
        }
    }
}
