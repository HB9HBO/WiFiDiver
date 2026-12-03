//! Reiter „Monitor“: Monitormodus steuern (Hilfsprogramm, nur nativ unter Linux), Kanalauslastung,
//! Clients, Netze und Ereignisse (Angriffserkennung) anzeigen.

use std::collections::HashMap;

use eframe::egui::{self, Color32, RichText};
use serde::{Deserialize, Serialize};
use wd_core::Band;
use wd_core::wifi::Mac;
use wd_core::wifi::frames::is_unicast;
use wd_core::wifi::monitor::Snapshot;
use wd_core::wifi::threats::{Kind, Target};

use crate::proto::{RemoteIface, ToServer};
use crate::table::{self, Cell, Sort};

/// Monitormodus am Server: Zustand von dort, Befehle dorthin
#[derive(Default)]
pub struct RemoteMon {
    pub running: bool,
    pub ifaces: Vec<RemoteIface>,
    /// Schnappschüsse (Ok) bzw. Ende mit Grund (Err)
    pub inbox: Vec<Result<Box<Snapshot>, String>>,
    pub outbox: Vec<ToServer>,
    /// Start gewünscht, aber die Kanäle des Servers sind noch nicht bekannt
    pub deferred: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorSettings {
    pub iface: String,
    /// 2.4, 5, 6 GHz
    pub bands: [bool; 3],
    /// fester Kanal (MHz), 0 = alle reihum
    pub channel: u32,
    pub dwell_ms: u32,
    pub only_connected: bool,
}

impl Default for MonitorSettings {
    fn default() -> Self {
        Self {
            iface: String::new(),
            bands: [true, true, false],
            channel: 0,
            dwell_ms: 250,
            only_connected: false,
        }
    }
}

const BANDS: [Band; 3] = [Band::B2g4, Band::B5g, Band::B6g];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sub {
    Channels,
    Clients,
    Networks,
    Events,
}

pub struct MonitorUi {
    #[cfg(target_os = "linux")]
    backend: Option<wd_wifi::monitor::Monitor>,
    pub snap: Option<Box<Snapshot>>,
    pub error: String,
    /// Interface, für das `allowed` gilt
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    allowed_for: String,
    allowed: Vec<u32>,
    sub: Sub,
    sorts: [Sort; 4],
    /// ausgewählte Ereigniszeile (Frequenz, Zeit)
    sel_event: Option<(u32, f64)>,
    /// App-Zeit minus Monitor-Zeit (für den Signalverlauf)
    pub clock_off: f64,
    /// gesetzt: Monitormodus läuft am Server
    pub remote: Option<RemoteMon>,
}

impl Default for MonitorUi {
    fn default() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            backend: None,
            snap: None,
            error: String::new(),
            allowed_for: "\0".into(),
            allowed: Vec::new(),
            sub: Sub::Channels,
            sorts: [(1, false), (3, true), (4, true), (0, true)],
            sel_event: None,
            clock_off: 0.0,
            remote: None,
        }
    }
}

fn ch_of(f: u32) -> u32 {
    Band::of_freq(f as f64).map_or(0, |b| b.freq_channel(f as f64))
}

fn ago(t: f64, now: f64) -> String {
    let d = (now - t).max(0.0);
    if d < 90.0 {
        format!("{d:.0} s")
    } else {
        format!("{:.0} min", d / 60.0)
    }
}

/// grün → gelb → rot, halbtransparent
fn busy_color(pct: f32) -> Color32 {
    let p = (pct / 70.0).clamp(0.0, 1.0);
    let r = 60.0 + 190.0 * (p * 2.0).min(1.0);
    let g = 200.0 - 150.0 * (p * 2.0 - 1.0).max(0.0);
    Color32::from_rgba_unmultiplied(r as u8, g as u8, 60, 90)
}

fn bytes(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "kB", "MB", "GB"] {
        if v < 1000.0 {
            return format!("{v:.0} {unit}");
        }
        v /= 1000.0;
    }
    format!("{v:.0} TB")
}

impl MonitorUi {
    pub fn running(&self) -> bool {
        if let Some(r) = &self.remote {
            return r.running;
        }
        #[cfg(target_os = "linux")]
        {
            self.backend.as_ref().is_some_and(|b| b.running())
        }
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// Auffällige Ereignisse der letzten 5 Minuten
    pub fn alerts(&self) -> usize {
        self.snap.as_ref().map_or(0, |s| {
            s.events
                .iter()
                .filter(|e| e.severity >= 1 && s.t - e.last < 300.0)
                .count()
        })
    }

    /// Frequenzen der gewählten Bänder (für `iface`)
    fn freqs(&mut self, cfg: &MonitorSettings) -> Vec<u32> {
        if let Some(r) = &self.remote {
            self.allowed = r
                .ifaces
                .iter()
                .find(|i| i.name == cfg.iface)
                .map_or(Vec::new(), |i| i.freqs.clone());
            self.allowed_for = "\0".into();
        } else if cfg!(target_os = "linux") && self.allowed_for != cfg.iface {
            self.allowed_for = cfg.iface.clone();
            #[cfg(target_os = "linux")]
            {
                self.allowed = if cfg.iface.is_empty() {
                    Vec::new()
                } else {
                    wd_wifi::monitor::allowed_freqs(&cfg.iface)
                };
            }
        }
        self.allowed
            .iter()
            .copied()
            .filter(|&f| {
                BANDS
                    .iter()
                    .zip(cfg.bands)
                    .any(|(b, on)| on && Band::of_freq(f as f64) == Some(*b))
            })
            .collect()
    }

    fn hop_list(&mut self, cfg: &MonitorSettings) -> Vec<u32> {
        let f = self.freqs(cfg);
        if cfg.channel != 0 && f.contains(&cfg.channel) {
            vec![cfg.channel]
        } else {
            f
        }
    }

    pub fn start(&mut self, cfg: &MonitorSettings) {
        self.stop();
        self.snap = None;
        if self.remote.is_some() {
            if cfg.iface.is_empty() {
                self.error = "kein WLAN-Interface gewählt".into();
                return;
            }
            let freqs = self.hop_list(cfg);
            if let Some(r) = &mut self.remote {
                if r.ifaces.is_empty() {
                    r.deferred = true;
                    self.error = "warte auf den Server …".into();
                    return;
                }
                r.outbox.push(ToServer::MonStart {
                    iface: cfg.iface.clone(),
                    freqs,
                    dwell_ms: cfg.dwell_ms,
                });
                r.running = true; // bis der Server etwas anderes meldet
            }
            self.error.clear();
            return;
        }
        #[cfg(target_os = "linux")]
        {
            if cfg.iface.is_empty() {
                self.error = "kein WLAN-Interface gewählt".into();
                return;
            }
            let hops = self.hop_list(cfg);
            match wd_wifi::monitor::Monitor::start(&cfg.iface, &hops, cfg.dwell_ms) {
                Ok(m) => {
                    self.backend = Some(m);
                    self.error.clear();
                }
                Err(e) => self.error = e,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = cfg;
            self.error = "Monitormodus gibt es nur unter Linux".into();
        }
    }

    pub fn stop(&mut self) {
        if let Some(r) = &mut self.remote {
            if r.running {
                r.outbox.push(ToServer::MonStop);
                r.running = false;
                self.error = "gestoppt".into();
            }
        } else {
            #[cfg(target_os = "linux")]
            if let Some(b) = self.backend.take() {
                drop(b); // beendet das Hilfsprogramm und stellt das Interface zurück
                self.error = "gestoppt".into();
            }
        }
    }

    fn retune(&mut self, cfg: &MonitorSettings) {
        let hops = self.hop_list(cfg);
        if let Some(r) = &mut self.remote {
            if r.running {
                r.outbox.push(ToServer::MonHop {
                    freqs: hops,
                    dwell_ms: cfg.dwell_ms,
                });
            }
            return;
        }
        #[cfg(target_os = "linux")]
        if let Some(b) = &self.backend {
            b.set_hop(&hops, cfg.dwell_ms);
        }
        let _ = hops;
    }

    /// Neue Schnappschüsse abholen; gibt die Pegelwerte für den Signalverlauf zurück
    /// (Zeit in App-Sekunden). `None` = nichts Neues.
    pub fn poll(&mut self, now: f64) -> Option<Vec<(f64, Mac, f32)>> {
        if let Some(r) = &mut self.remote {
            if r.inbox.is_empty() {
                return None;
            }
            let mut samples = Vec::new();
            for e in std::mem::take(&mut r.inbox) {
                match e {
                    Ok(s) => self.take_snapshot(s, now, &mut samples),
                    Err(reason) => {
                        self.error = reason;
                        if let Some(r) = &mut self.remote {
                            r.running = false;
                        }
                    }
                }
            }
            return Some(samples);
        }
        #[cfg(target_os = "linux")]
        {
            use wd_wifi::monitor::MonitorEvent;
            let b = self.backend.as_ref()?;
            let mut samples = Vec::new();
            let mut changed = false;
            let mut ended = false;
            let events = b.poll();
            let alive = b.running();
            for e in events {
                changed = true;
                match e {
                    MonitorEvent::Snapshot(s) => self.take_snapshot(s, now, &mut samples),
                    MonitorEvent::End(r) => {
                        self.error = r;
                        ended = true;
                    }
                }
            }
            if ended || !alive {
                self.backend = None;
                changed = true;
            }
            changed.then_some(samples)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = now;
            None
        }
    }

    fn take_snapshot(
        &mut self,
        mut s: Box<Snapshot>,
        now: f64,
        samples: &mut Vec<(f64, Mac, f32)>,
    ) {
        self.clock_off = now - s.t;
        samples.extend(
            std::mem::take(&mut s.samples)
                .into_iter()
                .map(|(t, m, v)| (t + self.clock_off, m, v)),
        );
        self.snap = Some(s);
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        cfg: &mut MonitorSettings,
        // (Name, verbunden)
        ifaces: &[(String, bool)],
        names: &HashMap<Mac, String>,
    ) {
        if cfg!(target_arch = "wasm32") && self.remote.is_none() {
            ui.add_space(8.0);
            ui.weak(
                "Der Monitormodus ist nur in der nativen Version (Linux) oder über den Server \
                 (WLAN-Quelle „Server“) verfügbar.",
            );
            return;
        }
        let running = self.running();
        let before = cfg.clone();
        ui.horizontal_wrapped(|ui| {
            ui.label("Interface");
            // noch keine Wahl: bevorzugt eine nicht verbundene Karte (eine verbundene ist auf den
            // Kanal ihres Netzes festgelegt)
            if cfg.iface.is_empty()
                && let Some(i) = ifaces.iter().find(|i| !i.1).or(ifaces.first())
            {
                cfg.iface = i.0.clone();
            }
            ui.add_enabled_ui(!running, |ui| {
                egui::ComboBox::from_id_salt("mon_if")
                    .selected_text(if cfg.iface.is_empty() {
                        "–"
                    } else {
                        &cfg.iface
                    })
                    .show_ui(ui, |ui| {
                        for (i, conn) in ifaces {
                            let label = if *conn {
                                format!("{i} (verbunden)")
                            } else {
                                i.clone()
                            };
                            ui.selectable_value(&mut cfg.iface, i.clone(), label);
                        }
                    })
                    .response
                    .on_hover_text(
                        "WLAN-Adapter für den Monitormodus; er sollte nicht von NetworkManager \
                         verwaltet werden (siehe README)",
                    );
            });
            if !running && ifaces.iter().any(|(n, c)| *c && *n == cfg.iface) {
                ui.colored_label(ui.visuals().warn_fg_color, "⚠ verbunden")
                    .on_hover_text(
                        "Diese Karte ist mit einem Netz verbunden und bleibt auf dessen Kanal – \
                         der Monitormodus kann keine Kanäle wechseln. Einen anderen Adapter wählen \
                         oder die Verbindung trennen.",
                    );
            }
            let freqs = self.freqs(cfg);
            for (k, b) in BANDS.iter().enumerate() {
                let avail = self.allowed.is_empty()
                    || self
                        .allowed
                        .iter()
                        .any(|&f| Band::of_freq(f as f64) == Some(*b));
                ui.add_enabled(avail, egui::Checkbox::new(&mut cfg.bands[k], b.label()))
                    .on_disabled_hover_text(
                        "Keine freigegebenen Kanäle (Adapter oder Regulierungsdomäne)",
                    );
            }
            ui.label("Kanal");
            let shown = if cfg.channel == 0 || !freqs.contains(&cfg.channel) {
                format!("alle ({})", freqs.len())
            } else {
                format!("{} ({} MHz)", ch_of(cfg.channel), cfg.channel)
            };
            egui::ComboBox::from_id_salt("mon_kanal")
                .selected_text(shown)
                .height(400.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut cfg.channel, 0, format!("alle ({})", freqs.len()));
                    for &f in &freqs {
                        ui.selectable_value(
                            &mut cfg.channel,
                            f,
                            format!("{}  ({f} MHz)", ch_of(f)),
                        );
                    }
                })
                .response
                .on_hover_text(
                    "„alle“: Kanäle reihum abhören (Überblick)\nfester Kanal: dauerhaft zuhören \
                     (genaue Auslastung, feiner Signalverlauf)",
                );
            ui.label("Verweilzeit");
            ui.add(
                egui::DragValue::new(&mut cfg.dwell_ms)
                    .range(50..=2000)
                    .speed(10.0)
                    .suffix(" ms"),
            )
            .on_hover_text("So lange bleibt der Adapter beim Kanalwechsel auf jedem Kanal");
            let label = if running { "Stop" } else { "Start" };
            if ui
                .add(egui::Button::new(RichText::new(label).strong()).selected(running))
                .clicked()
            {
                if running {
                    self.stop();
                } else {
                    self.start(cfg);
                }
            }
        });
        if running && *cfg != before {
            self.retune(cfg);
        }
        self.status_line(ui, cfg);

        let s = self.snap.as_deref();
        let (n_sta, n_net, n_ev, n_alert) = s.map_or((0, 0, 0, 0), |s| {
            (
                s.sta.len(),
                s.bss.iter().filter(|(_, b)| b.ap.is_some()).count(),
                s.events.len(),
                self.alerts(),
            )
        });
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.sub, Sub::Channels, "Kanäle");
            ui.selectable_value(&mut self.sub, Sub::Networks, format!("Netze ({n_net})"));
            ui.selectable_value(&mut self.sub, Sub::Clients, format!("Clients ({n_sta})"));
            let ev = if n_alert > 0 {
                RichText::new(format!("Ereignisse ({n_alert} auffällig)"))
                    .color(Color32::from_rgb(240, 110, 80))
            } else {
                RichText::new(format!("Ereignisse ({n_ev})"))
            };
            ui.selectable_value(&mut self.sub, Sub::Events, ev);
            if self.sub == Sub::Clients {
                ui.separator();
                ui.checkbox(&mut cfg.only_connected, "nur verbundene Clients");
            }
        });
        let hopping = self.hop_list(cfg).len() > 1;
        let Some(s) = self.snap.as_deref() else {
            ui.add_space(8.0);
            ui.weak("Noch keine Daten – Monitormodus starten.");
            return;
        };
        let mut names = names.clone();
        for (k, b) in &s.bss {
            if !b.ssid.is_empty() {
                names.insert(*k, b.ssid.clone());
            }
        }
        match self.sub {
            Sub::Channels => {
                Self::channels(ui, s, &mut self.sorts[0], hopping && cfg.dwell_ms < 1000)
            }
            Sub::Clients => Self::clients(ui, s, &mut self.sorts[1], cfg.only_connected, &names),
            Sub::Networks => Self::networks(ui, s, &mut self.sorts[2], &names),
            Sub::Events => {
                if let Some(f) = self.events(ui, &names) {
                    cfg.channel = f;
                    self.retune(cfg);
                }
            }
        }
    }

    fn status_line(&mut self, ui: &mut egui::Ui, cfg: &MonitorSettings) {
        let hops = self.hop_list(cfg).len();
        let grey = Color32::from_gray(150);
        let warn = Color32::from_rgb(224, 160, 64);
        if !self.running() {
            #[cfg(target_os = "linux")]
            let helper = if self.remote.is_some() {
                None // Hilfsprogramm am Server; Fehler kommen von dort
            } else {
                wd_wifi::monitor::helper_status().err()
            };
            #[cfg(not(target_os = "linux"))]
            let helper: Option<String> = None;
            let (t, c) = match (&self.error, helper) {
                (e, _) if !e.is_empty() && e != "gestoppt" => (e.clone(), warn),
                (_, Some(h)) => (h, warn),
                (e, None) if !e.is_empty() => (e.clone(), grey),
                _ => ("gestoppt".into(), grey),
            };
            ui.label(RichText::new(t).color(c));
            return;
        }
        let Some(s) = self.snap.as_deref() else {
            ui.label(RichText::new("starte …").color(grey));
            return;
        };
        let Some((name, mode)) = &s.ready else {
            ui.label(RichText::new("starte …").color(grey));
            return;
        };
        let mut parts = vec![format!("{name} ({mode})")];
        if hops > 1 && cfg.dwell_ms < 1000 {
            parts.push(format!(
                "wechselt über {hops} Kanäle, je {} ms",
                cfg.dwell_ms
            ));
        } else if s.freq != 0 {
            parts.push(format!("Kanal {} ({} MHz)", ch_of(s.freq), s.freq));
        }
        if hops > 1 && s.cycle_s > 0.0 {
            parts.push(format!("Durchlauf {:.1} s", s.cycle_s));
        }
        parts.push(format!("{} Frames, {} Beacons", s.frames, s.beacons));
        if s.bad > 0 {
            parts.push(format!("{} fehlerhaft (FCS)", s.bad));
        }
        if s.drops > 0 {
            parts.push(format!("{} verworfen (CPU zu langsam?)", s.drops));
        }
        if let Some(m) = s.messages.last() {
            parts.push(m.clone());
        }
        let mut col = grey;
        if s.frames >= 30 && s.beacons == 0 {
            // bekannter Fehler: mt7921 mit Kernel 6.17/6.18 filtert im Monitormodus die Beacons
            col = warn;
            parts.push(
                "Es kommen Frames, aber keine Beacons an – Treiberproblem? mt7921 (z.B. \
                 AWUS036AXML) braucht Kernel ≤ 6.16 oder ≥ 6.19, siehe README"
                    .into(),
            );
        }
        ui.add(egui::Label::new(RichText::new(parts.join("   ·   ")).color(col)).wrap());
    }

    fn channels(ui: &mut egui::Ui, s: &Snapshot, sort: &mut Sort, hopping: bool) {
        let mut nets: HashMap<u32, u32> = HashMap::new();
        for (_, b) in &s.bss {
            if let Some(ap) = &b.ap {
                *nets.entry(ap.freq as u32).or_default() += 1;
            }
        }
        let mut clients: HashMap<u32, u32> = HashMap::new();
        for (_, st) in &s.sta {
            if st.bssid.is_some() && st.freq != 0 {
                *clients.entry(st.freq).or_default() += 1;
            }
        }
        let cur = Color32::from_rgb(120, 200, 255);
        let mut rows: Vec<Vec<Cell>> = s
            .chan
            .iter()
            .map(|(f, c)| {
                let busy = c.busy.unwrap_or(0.0);
                let ch = ch_of(*f);
                let mut r = vec![
                    Cell::num(
                        ch.to_string(),
                        ch as f64 + if *f > 5900 { 1000.0 } else { 0.0 },
                    ),
                    Cell::num(f.to_string(), *f as f64),
                    Cell::num(format!("{busy:.0} %"), busy as f64).bg(busy_color(busy)),
                    Cell::num(format!("{:.0}", c.fps), c.fps as f64),
                    Cell::num(format!("{:.0} %", c.retry), c.retry as f64),
                    Cell::num(
                        nets.get(f).copied().unwrap_or(0).to_string(),
                        nets.get(f).copied().unwrap_or(0) as f64,
                    ),
                    Cell::num(
                        clients.get(f).copied().unwrap_or(0).to_string(),
                        clients.get(f).copied().unwrap_or(0) as f64,
                    ),
                    Cell::num(format!("{:.0} s", c.observed), c.observed),
                    Cell::num(c.frames_tot.to_string(), c.frames_tot as f64),
                ];
                if *f == s.freq && !hopping {
                    for c in &mut r {
                        c.fg = Some(cur);
                    }
                }
                r
            })
            .collect();
        ui.weak(
            "Belegung geschätzt aus den empfangenen Frames, nur der 20-MHz-Kanal, auf dem der \
             Adapter gerade hört",
        );
        table::show(
            ui,
            "mon_kanaele",
            &[
                ("Kanal", 55.0),
                ("MHz", 60.0),
                ("Belegung", 80.0),
                ("Frames/s", 75.0),
                ("Wiederholungen", 110.0),
                ("Netze", 55.0),
                ("Clients", 60.0),
                ("beobachtet", 85.0),
                ("Frames gesamt", 100.0),
            ],
            &mut rows,
            sort,
            |_| false,
        );
    }

    fn clients(
        ui: &mut egui::Ui,
        s: &Snapshot,
        sort: &mut Sort,
        only: bool,
        names: &HashMap<Mac, String>,
    ) {
        let n_conn = s.sta.iter().filter(|(_, x)| x.bssid.is_some()).count();
        ui.weak(format!(
            "{n_conn} verbunden, {} suchend",
            s.sta.len() - n_conn
        ));
        let mut rows: Vec<Vec<Cell>> = s
            .sta
            .iter()
            .filter(|(_, x)| !only || x.bssid.is_some())
            .map(|(m, d)| {
                let ap = d.bssid.map_or("– (sucht)".to_string(), |b| {
                    format!("{}  ({b})", names.get(&b).map_or("?", |n| n.as_str()))
                });
                let retry = if d.frames > 0 {
                    d.retries as f64 / d.frames as f64 * 100.0
                } else {
                    0.0
                };
                vec![
                    Cell::text(m.to_string()),
                    Cell::text(d.vendor.clone()),
                    Cell::text(ap),
                    Cell::num(
                        d.signal.map_or("–".into(), |v| format!("{v:.0} dBm")),
                        d.signal.map_or(-999.0, f64::from),
                    ),
                    Cell::num(d.frames.to_string(), d.frames as f64),
                    Cell::num(bytes(d.bytes), d.bytes as f64),
                    Cell::num(format!("{retry:.0} %"), retry),
                    Cell::num(
                        if d.freq != 0 {
                            ch_of(d.freq).to_string()
                        } else {
                            "–".into()
                        },
                        d.freq as f64,
                    ),
                    Cell::num(ago(d.first, s.t), -d.first),
                    Cell::num(ago(d.last, s.t), -d.last),
                    Cell::text(d.probes.iter().cloned().collect::<Vec<_>>().join(", ")),
                ]
            })
            .collect();
        table::show(
            ui,
            "mon_clients",
            &[
                ("Client (MAC)", 135.0),
                ("Hersteller", 140.0),
                ("Verbunden mit", 220.0),
                ("Pegel", 70.0),
                ("Frames", 60.0),
                ("Daten", 70.0),
                ("Wiederh.", 65.0),
                ("Kanal", 50.0),
                ("seit", 55.0),
                ("zuletzt", 60.0),
                ("Gesuchte Netze", 150.0),
            ],
            &mut rows,
            sort,
            |_| false,
        );
    }

    fn networks(ui: &mut egui::Ui, s: &Snapshot, sort: &mut Sort, names: &HashMap<Mac, String>) {
        let mut rows: Vec<Vec<Cell>> = s
            .bss
            .iter()
            .filter(|(_, b)| b.ap.is_some() || b.deauth > 0)
            .map(|(k, d)| {
                let name = if d.ssid.is_empty() {
                    names.get(k).cloned().unwrap_or_default()
                } else {
                    d.ssid.clone()
                };
                let ssid = match (name.is_empty(), d.hidden) {
                    (false, true) => format!("{name} (versteckt)"),
                    (false, false) => name,
                    (true, true) => "(versteckt)".into(),
                    (true, false) => String::new(),
                };
                let ap = d.ap.as_ref();
                let f = ap.map_or(0, |a| a.freq as u32);
                let pmf = ap.map_or(String::new(), |a| {
                    match a.pmf {
                        wd_core::wifi::ies::Pmf::Required => "erforderlich",
                        wd_core::wifi::ies::Pmf::Capable => "optional",
                        wd_core::wifi::ies::Pmf::None => "nein",
                    }
                    .into()
                });
                let retry = if d.frames > 0 {
                    d.retries as f64 / d.frames as f64 * 100.0
                } else {
                    0.0
                };
                let mut deauth = Cell::num(d.deauth.to_string(), d.deauth as f64);
                if d.deauth > 0 {
                    deauth = deauth.bg(Color32::from_rgba_unmultiplied(230, 160, 60, 110));
                }
                vec![
                    Cell::text(ssid),
                    Cell::text(k.to_string()),
                    Cell::text(d.vendor.clone()),
                    Cell::num(
                        if f != 0 {
                            ch_of(f).to_string()
                        } else {
                            "–".into()
                        },
                        f as f64,
                    ),
                    Cell::num(
                        d.signal.map_or("–".into(), |v| format!("{v:.0} dBm")),
                        d.signal.map_or(-999.0, f64::from),
                    ),
                    Cell::text(ap.map_or(String::new(), |a| a.security.clone())),
                    Cell::text(pmf),
                    Cell::num(d.beacons.to_string(), d.beacons as f64),
                    Cell::num(d.frames.to_string(), d.frames as f64),
                    Cell::num(format!("{retry:.0} %"), retry),
                    Cell::num(d.clients.to_string(), d.clients as f64),
                    deauth,
                    Cell::num(ago(d.first, s.t), -d.first),
                    Cell::num(ago(d.last, s.t), -d.last),
                ]
            })
            .collect();
        table::show(
            ui,
            "mon_netze",
            &[
                ("SSID", 150.0),
                ("BSSID", 135.0),
                ("Hersteller", 130.0),
                ("Kanal", 50.0),
                ("Pegel", 70.0),
                ("Sicherheit", 160.0),
                ("PMF", 85.0),
                ("Beacons", 65.0),
                ("Daten-Frames", 90.0),
                ("Wiederh.", 65.0),
                ("Clients", 55.0),
                ("Deauth/Disassoc", 110.0),
                ("seit", 55.0),
                ("zuletzt", 60.0),
            ],
            &mut rows,
            sort,
            |_| false,
        );
    }

    /// Ereignisse; gibt eine Frequenz zurück, wenn auf deren Kanal geblieben werden soll
    fn events(&mut self, ui: &mut egui::Ui, names: &HashMap<Mac, String>) -> Option<u32> {
        let s = self.snap.as_deref()?;
        let mut hold = None;
        // Ortung: Pegel des letzten Deauth/Disassoc
        ui.horizontal(|ui| {
            ui.label("Ortung:");
            let recent = s.threat_last.filter(|h| s.t - h.1 < 10.0);
            let frac = recent.map_or(0.0, |h| ((h.0 + 100.0) / 80.0).clamp(0.0, 1.0));
            ui.add(egui::ProgressBar::new(frac).desired_width(220.0))
                .on_hover_text(
                    "Pegel des zuletzt empfangenen Deauth/Disassoc-Frames. Zum Aufspüren des \
                     Senders einen festen Kanal wählen und mit dem Adapter (am besten mit \
                     Richtantenne) dem steigenden Pegel folgen.",
                );
            match recent {
                Some((sig, t, f, b)) => {
                    let n = names.get(&b).cloned().unwrap_or_else(|| b.to_string());
                    ui.label(RichText::new(format!("{sig:.0} dBm").to_string()).strong());
                    ui.label(format!(
                        "vor {:.0} s, Kanal {}, Netz {n}",
                        s.t - t,
                        ch_of(f)
                    ));
                }
                None => {
                    ui.weak("kein Deauth/Disassoc in den letzten 10 s");
                }
            }
            if ui
                .button("Auf diesem Kanal bleiben")
                .on_hover_text(
                    "Kanalwechsel beenden und auf dem Kanal des ausgewählten (sonst des letzten) \
                     Ereignisses zuhören",
                )
                .clicked()
            {
                hold = self
                    .sel_event
                    .map(|(f, _)| f)
                    .or(s.threat_last.map(|h| h.2))
                    .filter(|&f| f != 0);
            }
        });
        let label = |m: &Mac| {
            names
                .get(m)
                .map_or(m.to_string(), |n| format!("{n}  ({m})"))
        };
        let red = Color32::from_rgba_unmultiplied(230, 70, 60, 110);
        let orange = Color32::from_rgba_unmultiplied(230, 160, 60, 90);
        let mut rows: Vec<Vec<Cell>> = s
            .events
            .iter()
            .map(|e| {
                let tg: Vec<String> = e
                    .targets
                    .iter()
                    .take(3)
                    .map(|t| match t {
                        Target::Mac(m) if !is_unicast(m) => "alle".into(),
                        Target::Mac(m) => names.get(m).cloned().unwrap_or_else(|| m.to_string()),
                        Target::Ssid(x) => x.clone(),
                    })
                    .collect();
                let mut tg = tg.join(", ");
                if e.n_targets > 3 {
                    tg += &format!(" … ({})", e.n_targets);
                }
                let mut sig = e.signal.map_or("–".into(), |v| format!("{v:.0} dBm"));
                if let (Some(_), Some(r)) = (e.signal, e.reference) {
                    sig += &format!(" (Absender {r:.0})");
                }
                let sus: Vec<String> = e
                    .suspects
                    .iter()
                    .map(|(m, v)| format!("{m} {v:.0} dBm"))
                    .collect();
                let none = e.bssid == Mac::default();
                let mut verdict = Cell::num(e.verdict.clone(), -(e.severity as f64));
                match e.severity {
                    2 => verdict = verdict.bg(red),
                    1 => verdict = verdict.bg(orange),
                    _ => {}
                }
                vec![
                    // Zeit; Frequenz für „Auf diesem Kanal bleiben“ im Sortierschlüssel versteckt
                    Cell::num(format!("vor {}", ago(e.last, s.t)), -e.last)
                        .fg(Color32::from_gray(200)),
                    verdict,
                    Cell::text(e.kind.label()),
                    Cell::text(if none { String::new() } else { label(&e.bssid) }),
                    Cell::text(if none || e.kind == Kind::EvilTwin {
                        String::new()
                    } else {
                        e.src.to_string()
                    }),
                    Cell::text(tg),
                    Cell::num(e.count.to_string(), e.count as f64),
                    Cell::text(e.reasons.join(", ")),
                    Cell::num(sig, e.signal.map_or(-999.0, f64::from)),
                    Cell::text(
                        e.hints
                            .iter()
                            .filter(|h| !h.is_empty())
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("; "),
                    ),
                    Cell::text(sus.join(", ")),
                    Cell::num(String::new(), e.freq as f64),
                ]
            })
            .collect();
        let sel = self.sel_event;
        let r = table::show(
            ui,
            "mon_ereignisse",
            &[
                ("Zeit", 70.0),
                ("Bewertung", 150.0),
                ("Art", 80.0),
                ("Netz", 180.0),
                ("Absender (angeblich)", 135.0),
                ("Ziel", 120.0),
                ("Anzahl", 55.0),
                ("Grund", 120.0),
                ("Pegel", 120.0),
                ("Hinweise", 260.0),
                ("Möglicher Sender", 160.0),
                ("", 1.0),
            ],
            &mut rows,
            &mut self.sorts[3],
            |cells| {
                sel.is_some_and(|(f, t)| key_of(&cells[11]) == f as f64 && key_of(&cells[0]) == -t)
            },
        );
        let pick = |i: usize| (key_of(&rows[i][11]) as u32, -key_of(&rows[i][0]));
        if let Some(i) = r.clicked {
            self.sel_event = Some(pick(i));
        }
        if let Some(i) = r.double_clicked {
            self.sel_event = Some(pick(i));
            hold = Some(pick(i).0).filter(|&f| f != 0);
        }
        ui.weak(
            "Rein passive Erkennung. Gefälschte Frames tragen die Adresse des Opfers – „Möglicher \
             Sender“ sind nur Geräte, die zur selben Zeit mit ähnlichem Pegel gehört wurden. Beim \
             Kanalwechsel wird jeder Kanal nur kurz abgehört; zur Überwachung einen festen Kanal \
             wählen.",
        );
        hold
    }
}

fn key_of(c: &Cell) -> f64 {
    match c.key {
        table::Key::Num(v) => v,
        table::Key::Text(_) => f64::NAN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wd_core::wifi::monitor::StaStat;

    /// Client-Reiter in einem festen Rechteck (wie das untere Panel), Mausrad nach unten drehen
    /// (oberste, unterste Zeile) nach dem Scrollen ganz sichtbar
    fn rows_visible_after_wheel(sub: Sub, height: f32, clients: u16) -> (bool, bool) {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, height));
        let mut m = MonitorUi {
            sub,
            remote: Some(RemoteMon {
                running: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        // neuer Schnappschuss wie vom Monitor: mehr Clients, andere Werte
        let snap = |n: u16| {
            let sta = (0..clients)
                .map(|i| {
                    let [a, b] = i.to_be_bytes();
                    (
                        Mac([2, 0, 0, 0, a, b]),
                        StaStat {
                            signal: Some(-30.0 - i as f32 * 0.1),
                            frames: 10 + n as u64,
                            probes: ["a".to_string()].into(),
                            ..Default::default()
                        },
                    )
                })
                .collect();
            Box::new(Snapshot {
                sta,
                t: 1.0 + n as f64,
                ready: Some(("wdmon1".into(), "neu".into())),
                frames: 1000 * n as u64,
                beacons: 100,
                ..Default::default()
            })
        };
        m.snap = Some(snap(0));
        let top = Mac([2, 0, 0, 0, 0, 0]).to_string();
        let [a, b] = (clients - 1).to_be_bytes();
        let last = Mac([2, 0, 0, 0, a, b]).to_string();
        let mut cfg = MonitorSettings::default();
        let mut seen = (true, false);
        for frame in 0..12u16 {
            let mut input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            input
                .events
                .push(egui::Event::PointerMoved(egui::pos2(400.0, height - 15.0)));
            if frame >= 2 {
                input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -200.0),
                    modifiers: Default::default(),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                });
            }
            if frame % 3 == 0 {
                m.snap = Some(snap(frame));
            }
            let mut out = ctx.run_ui(input, |ui| {
                let rect = ui.available_rect_before_wrap();
                let mut child =
                    ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
                child.set_clip_rect(rect);
                m.ui(&mut child, &mut cfg, &[], &HashMap::new());
            });
            // ohne Renderer: Texturänderungen verwerfen (sonst Debug-Assert in epaint)
            out.textures_delta.clear();
            // ganz sichtbar = Zeile (20 px) nicht beschnitten
            let full = |mac: &str| {
                out.shapes.iter().any(|s| {
                    matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == mac)
                        && s.clip_rect.height() >= 19.0
                })
            };
            seen = (full(&top), full(&last));
        }
        seen
    }

    #[test]
    fn clients_scroll() {
        assert!(!rows_visible_after_wheel(Sub::Clients, 450.0, 300).0);
    }

    /// Wenig Platz unter den Bedienelementen (Notebook, 150 %): die Tabelle darf nicht über den
    /// sichtbaren Bereich hinausragen (egui_extras nimmt sonst mindestens 200 px), sonst passen
    /// die Zeilen scheinbar hinein und es lässt sich nicht scrollen
    #[test]
    fn clients_scroll_in_small_area() {
        assert!(rows_visible_after_wheel(Sub::Clients, 180.0, 4).1);
    }
}
