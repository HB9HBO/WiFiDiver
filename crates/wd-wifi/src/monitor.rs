//! Monitormodus (Linux): startet das Hilfsprogramm `wifidiver-monitor` (C, mit Capabilities, im
//! Repo unter `helper/`), liest seine Datensätze und wertet sie mit
//! [`wd_core::wifi::monitor::MonitorStats`] aus. Die Oberfläche bekommt zweimal pro Sekunde einen
//! Schnappschuss.
//!
//! Die Frames werden hier im unprivilegierten Prozess ausgewertet; das Hilfsprogramm richtet nur
//! das Interface ein, wechselt Kanäle und reicht gekürzte Frames weiter.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use wd_core::Band;
use wd_core::wifi::monitor::{MonitorStats, Snapshot};

use crate::oui::OuiDb;

const HELPER_NAME: &str = "wifidiver-monitor";
const INSTALLED: &str = "/usr/local/lib/wifidiver/wifidiver-monitor";
const SNAPSHOT_S: f64 = 0.5;

/// Hilfsprogramm suchen: `WIFIDIVER_MONITOR`, installiert, im Repo (`helper/`)
pub fn find_helper() -> Option<PathBuf> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../helper")
        .join(HELPER_NAME);
    std::env::var_os("WIFIDIVER_MONITOR")
        .map(PathBuf::from)
        .into_iter()
        .chain([PathBuf::from(INSTALLED), repo])
        .find(|p| p.is_file())
}

fn has_caps(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: gültige C-Zeichenketten, Puffer NULL/0 = nur Grösse abfragen
    let n = unsafe {
        libc::getxattr(
            c.as_ptr(),
            c"security.capability".as_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    n > 0
}

fn executable(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: gültige C-Zeichenkette
    unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 }
}

/// Pfad des Hilfsprogramms, wenn startbereit; sonst ein Hinweis, was fehlt
pub fn helper_status() -> Result<PathBuf, String> {
    let Some(p) = find_helper() else {
        return Err(
            "Hilfsprogramm fehlt – einmalig: cd helper && make && sudo make install (siehe README)"
                .into(),
        );
    };
    if !executable(&p) {
        return Err(format!(
            "{} ist nicht ausführbar (Gruppe netdev?)",
            p.display()
        ));
    }
    // ohne Capabilities nur zum Testen (Variable gesetzt)
    if !has_caps(&p) && std::env::var_os("WIFIDIVER_MONITOR").is_none() {
        return Err(format!(
            "{} hat keine Capabilities – einmalig: cd helper && sudo make install",
            p.display()
        ));
    }
    Ok(p)
}

/// Frequenzen, die der Adapter laut Regulierung nutzen darf (ohne „disabled“), aus `iw phy info`
pub fn allowed_freqs(iface: &str) -> Vec<u32> {
    let Ok(phy) = std::fs::read_to_string(format!("/sys/class/net/{iface}/phy80211/name")) else {
        return Vec::new();
    };
    let iw = ["/usr/sbin/iw", "/sbin/iw", "/usr/bin/iw"]
        .into_iter()
        .find(|p| Path::new(p).exists())
        .unwrap_or("iw");
    let Ok(out) = Command::new(iw)
        .args(["phy", phy.trim(), "info"])
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    parse_phy_freqs(&String::from_utf8_lossy(&out.stdout))
}

/// Zeilen wie „* 2412.0 MHz [1] (22.0 dBm)“; „disabled“ auslassen
fn parse_phy_freqs(text: &str) -> Vec<u32> {
    let mut v: Vec<u32> = text
        .lines()
        .filter_map(|l| {
            let l = l.trim_start().strip_prefix("* ")?;
            let (num, rest) = l.split_once(" MHz [")?;
            if rest.contains("disabled") {
                return None;
            }
            let f = num.parse::<f64>().ok()?;
            Band::of_freq(f).map(|_| f.round() as u32)
        })
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

fn monotonic_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: gültiger Zeiger
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// Aktuelle Zeit der Uhr, in der die Schnappschüsse rechnen (CLOCK_MONOTONIC, s)
pub fn monotonic_s() -> f64 {
    monotonic_ns() as f64 / 1e9
}

#[derive(Debug)]
pub enum MonitorEvent {
    Snapshot(Box<Snapshot>),
    /// Hilfsprogramm beendet (Grund)
    End(String),
}

enum Cmd {
    Hop(Vec<u32>, u32),
    Stop,
}

/// Laufender Monitormodus; `Drop` beendet ihn (Interface wird zurückgestellt)
pub struct Monitor {
    cmds: Sender<Cmd>,
    events: Receiver<MonitorEvent>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Monitor {
    /// Hilfsprogramm für `iface` starten; `freqs` = Kanalliste (1 Eintrag = fester Kanal)
    pub fn start(iface: &str, freqs: &[u32], dwell_ms: u32) -> Result<Self, String> {
        let helper = helper_status()?;
        if freqs.is_empty() {
            return Err("keine Kanäle ausgewählt".into());
        }
        let mut child = Command::new(&helper)
            .arg(iface)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Hilfsprogramm nicht startbar: {e}"))?;
        let mut stdin = child.stdin.take().unwrap();
        send_hop(&mut stdin, freqs, dwell_ms);
        let (ctx, crx) = mpsc::channel();
        let (etx, erx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("wifi-monitor".into())
            .spawn(move || worker(child, stdin, crx, etx))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            cmds: ctx,
            events: erx,
            thread: Some(thread),
        })
    }

    pub fn set_hop(&self, freqs: &[u32], dwell_ms: u32) {
        if !freqs.is_empty() {
            self.cmds.send(Cmd::Hop(freqs.to_vec(), dwell_ms)).ok();
        }
    }

    pub fn poll(&self) -> Vec<MonitorEvent> {
        self.events.try_iter().collect()
    }

    /// Läuft der Auswerte-Thread noch?
    pub fn running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.cmds.send(Cmd::Stop).ok();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn send_hop(stdin: &mut ChildStdin, freqs: &[u32], dwell_ms: u32) {
    let list: Vec<String> = freqs.iter().map(|f| f.to_string()).collect();
    let _ = write!(
        stdin,
        "D {}\nF {}\n",
        dwell_ms.clamp(50, 10_000),
        list.join(" ")
    );
    let _ = stdin.flush();
}

fn worker(mut child: Child, mut stdin: ChildStdin, cmds: Receiver<Cmd>, tx: Sender<MonitorEvent>) {
    // stdout in eigenem Thread lesen (blockierend), Stücke über einen Kanal
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let (dtx, drx) = mpsc::channel::<Vec<u8>>();
    let reader = std::thread::Builder::new()
        .name("wifi-monitor-lesen".into())
        .spawn(move || {
            let mut b = vec![0u8; 1 << 18];
            while let Ok(n) = stdout.read(&mut b) {
                if n == 0 || dtx.send(b[..n].to_vec()).is_err() {
                    break;
                }
            }
        })
        .ok();
    let oui = OuiDb::load();
    let mut stats = MonitorStats::default();
    let mut buf: Vec<u8> = Vec::new();
    let mut last_snap = Instant::now() - Duration::from_secs(1);
    let mut reason = String::new();
    'outer: loop {
        match drx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                buf.extend_from_slice(&chunk);
                // weitere wartende Stücke gleich mitnehmen
                while let Ok(c) = drx.try_recv() {
                    buf.extend_from_slice(&c);
                }
                let used = stats.feed(&buf);
                buf.drain(..used);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break, // Hilfsprogramm beendet
        }
        loop {
            match cmds.try_recv() {
                Ok(Cmd::Hop(f, d)) => send_hop(&mut stdin, &f, d),
                Ok(Cmd::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = stdin.write_all(b"Q\n");
                    let _ = stdin.flush();
                    reason = "gestoppt".into();
                    break 'outer;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if last_snap.elapsed().as_secs_f64() >= SNAPSHOT_S {
            last_snap = Instant::now();
            let now = monotonic_ns();
            stats.tick(now);
            let mut snap = stats.snapshot(now as f64 / 1e9);
            for (m, b) in &mut snap.bss {
                b.vendor = oui.lookup(m);
                if let Some(ap) = b.ap.as_mut() {
                    ap.vendor = b.vendor.clone();
                }
            }
            for (m, st) in &mut snap.sta {
                st.vendor = if m.is_local() {
                    "zufällige Adresse".into()
                } else {
                    oui.lookup(m)
                };
            }
            if tx.send(MonitorEvent::Snapshot(Box::new(snap))).is_err() {
                let _ = stdin.write_all(b"Q\n");
                reason = "gestoppt".into();
                break;
            }
        }
    }
    drop(stdin); // EOF beendet das Hilfsprogramm ebenfalls
    let deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                // SIGTERM: das Hilfsprogramm stellt das Interface dann noch zurück
                // SAFETY: Prozess-ID eines eigenen Kindprozesses
                unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
                std::thread::sleep(Duration::from_millis(500));
                let _ = child.kill();
                break child.wait().ok();
            }
        }
    };
    if let Some(r) = reader {
        let _ = r.join();
    }
    let mut err = String::new();
    let _ = stderr.read_to_string(&mut err);
    let failed = status.is_some_and(|s| !s.success());
    if reason.is_empty() || failed {
        reason = err
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .map(str::to_string)
            .or_else(|| stats.messages.last().cloned())
            .unwrap_or_else(|| {
                format!(
                    "Hilfsprogramm beendet ({})",
                    status
                        .and_then(|s| s.code())
                        .map_or("?".into(), |c| c.to_string())
                )
            });
    }
    tx.send(MonitorEvent::End(reason)).ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phy_freqs() {
        let t = "\
		Frequencies:
			* 2412.0 MHz [1] (20.0 dBm)
			* 2467.0 MHz [12] (disabled)
			* 5180.0 MHz [36] (23.0 dBm)
			* 5180.0 MHz [36] (23.0 dBm)
			* 5955.0 MHz [1] (no IR)
";
        assert_eq!(parse_phy_freqs(t), vec![2412, 5180, 5955]);
    }
}
