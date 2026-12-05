//! WLAN in der Oberfläche: Scan-Quelle (Demo überall, System-Scan nativ), AP-Tabelle,
//! AP-Kurven im Spektrum, Auswahl.

use eframe::egui::{
    self, Align2, Color32, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, pos2,
};
use egui_extras::{Column, TableBuilder};
use serde::{Deserialize, Serialize};
use wd_core::Band;
use wd_core::wifi::details::Section;
use wd_core::wifi::link::{self, ConnectionView};
use wd_core::wifi::ssid_list::{self, SsidMode};
use wd_core::wifi::{AccessPoint, Mac, demo::DemoWifi};

use crate::history::{self, History};
use crate::monitor_ui::{MonitorSettings, MonitorUi, RemoteMon};
use crate::proto::{RemoteIface, Status, ToServer, WifiMsg};

use crate::spectrum::Spectrum;
use crate::view::FreqView;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WifiSettings {
    /// "demo", "system", "monitor" oder "server"
    pub source: String,
    /// leer = automatisch
    pub iface: String,
    pub interval_s: f32,
    pub paused: bool,
    pub filter: String,
    pub only_band: bool,
    /// Deckkraft der AP-Kurven (0 = ausgeblendet, 1 = volle Stärke)
    pub ap_alpha: f32,
    pub sort: SortCol,
    pub sort_desc: bool,
    /// Eigene SSID-Liste (Namen oder Muster mit * und ?)
    pub ssid_list: Vec<String>,
    pub ssid_mode: SsidMode,
    /// Zeitfenster des Signalverlaufs in s
    pub history_s: u32,
    pub monitor: MonitorSettings,
    /// Zusatzempfänger (ESP32) und Decoder
    pub aux: crate::devices_ui::AuxSettings,
}

impl Default for WifiSettings {
    fn default() -> Self {
        Self {
            source: if cfg!(target_arch = "wasm32") {
                "demo".into()
            } else {
                "system".into()
            },
            iface: String::new(),
            interval_s: 3.0,
            paused: false,
            filter: String::new(),
            only_band: false,
            ap_alpha: 1.0,
            sort: SortCol::Signal,
            sort_desc: true,
            ssid_list: Vec::new(),
            ssid_mode: SsidMode::All,
            history_s: 120,
            monitor: MonitorSettings::default(),
            aux: Default::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortCol {
    Ssid,
    Bssid,
    Vendor,
    Band,
    Channel,
    Width,
    Center,
    Signal,
    Security,
    Generation,
    Utilization,
    Stations,
    Seen,
}

const COLUMNS: [(SortCol, &str, f32); 13] = [
    (SortCol::Ssid, "SSID", 160.0),
    (SortCol::Bssid, "BSSID", 145.0),
    (SortCol::Vendor, "Hersteller", 150.0),
    (SortCol::Band, "Band", 55.0),
    (SortCol::Channel, "Kanal", 55.0),
    (SortCol::Width, "Breite", 55.0),
    (SortCol::Center, "Mitte", 60.0),
    (SortCol::Signal, "Signal", 70.0),
    (SortCol::Security, "Sicherheit", 190.0),
    (SortCol::Generation, "Generation", 75.0),
    (SortCol::Utilization, "Auslastung", 75.0),
    (SortCol::Stations, "Clients", 55.0),
    (SortCol::Seen, "Zuletzt", 60.0),
];

/// Reiter im unteren Bereich
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Networks,
    History,
    Details,
    Connection,
    Monitor,
    Devices,
}

/// Ereignis aus Tabelle oder Kanalgraph
pub enum ApAction {
    Select(Option<Mac>),
    /// Doppelklick: Band wechseln und auf den Kanal zoomen
    Zoom(Mac),
}

pub struct Wifi {
    pub cfg: WifiSettings,
    pub aps: Vec<AccessPoint>,
    pub selected: Option<Mac>,
    pub tab: Tab,
    pub status: String,
    pub error: String,
    /// Interface des letzten Scans
    pub iface: String,
    pub scans: u64,
    pub history: History,
    pub conn: ConnectionView,
    pub mon: MonitorUi,
    pub dev: crate::devices_ui::DevicesUi,
    /// Scan wurde wegen des Monitormodus angehalten
    paused_by_monitor: bool,
    next_demo_link: f64,
    ssid_dialog: bool,
    ssid_input: String,
    demo: DemoWifi,
    next_demo: f64,
    #[cfg(not(target_arch = "wasm32"))]
    scanner: Option<wd_wifi::WifiScanner>,
    #[cfg(not(target_arch = "wasm32"))]
    pub ifaces: Vec<wd_wifi::IfaceInfo>,
    /// Quelle „Server“: empfangene Nachrichten, zu sendende Befehle, Zustand von dort
    pub inbox: Vec<WifiMsg>,
    outbox: Vec<ToServer>,
    pub remote_ifaces: Vec<RemoteIface>,
    remote_held: bool,
    remote_connected: bool,
}

impl Wifi {
    pub fn new(cfg: WifiSettings) -> Self {
        let mut w = Self {
            cfg,
            aps: Vec::new(),
            selected: None,
            tab: Tab::Networks,
            status: String::new(),
            error: String::new(),
            iface: String::new(),
            scans: 0,
            history: History::default(),
            conn: ConnectionView::default(),
            mon: MonitorUi::default(),
            dev: Default::default(),
            paused_by_monitor: false,
            next_demo_link: 0.0,
            ssid_dialog: false,
            ssid_input: String::new(),
            demo: DemoWifi::default(),
            next_demo: 0.0,
            #[cfg(not(target_arch = "wasm32"))]
            scanner: None,
            #[cfg(not(target_arch = "wasm32"))]
            ifaces: Vec::new(),
            inbox: Vec::new(),
            outbox: Vec::new(),
            remote_ifaces: Vec::new(),
            remote_held: false,
            remote_connected: false,
        };
        w.restart();
        w
    }

    pub fn is_demo(&self) -> bool {
        !self.is_server()
            && (cfg!(target_arch = "wasm32")
                || !matches!(self.cfg.source.as_str(), "system" | "monitor"))
    }

    /// Scan und Monitormodus laufen am WifiDiver-Server
    pub fn is_server(&self) -> bool {
        self.cfg.source == "server"
    }

    fn wifi_cmd(&self, on: bool) -> ToServer {
        ToServer::Wifi {
            on,
            iface: self.cfg.iface.clone(),
            interval_s: self.cfg.interval_s,
            paused: self.cfg.paused,
        }
    }

    /// Verbindung zum Server (neu) hergestellt: Scan dort einschalten
    pub fn on_reconnect(&mut self) {
        if self.is_server() {
            self.outbox.push(self.wifi_cmd(true));
        }
        self.dev.on_reconnect(&self.cfg.aux);
    }

    /// Zustand vom Server übernehmen (jedes Bild)
    pub fn server_status(&mut self, connected: bool, st: Option<&Status>) {
        if !self.is_server() {
            return;
        }
        if connected != self.remote_connected {
            self.remote_connected = connected;
            if !connected {
                self.status = "Server nicht verbunden".into();
            }
        }
        let Some(st) = st.filter(|_| connected) else {
            return;
        };
        if self.remote_ifaces != st.wifi_ifaces {
            self.remote_ifaces = st.wifi_ifaces.clone();
        }
        self.remote_held = st.mon_running;
        if let Some(r) = &mut self.dev.remote {
            r.running = st.aux_running;
        }
        if let Some(r) = &mut self.mon.remote
            && r.deferred
            && !self.remote_ifaces.is_empty()
        {
            r.deferred = false;
            r.ifaces.clone_from(&self.remote_ifaces);
            let c = self.cfg.monitor.clone();
            self.mon.start(&c);
        }
        if let Some(r) = &mut self.mon.remote {
            r.ifaces.clone_from(&self.remote_ifaces);
            if r.running != st.mon_running {
                r.running = st.mon_running;
                if !st.mon_running && !st.mon_error.is_empty() {
                    self.mon.error = st.mon_error.clone();
                }
            }
        }
    }

    /// Befehle an den Server (auch die des Monitormodus)
    pub fn take_outbox(&mut self) -> Vec<ToServer> {
        let mut v = std::mem::take(&mut self.outbox);
        if let Some(r) = &mut self.mon.remote {
            v.append(&mut r.outbox);
        }
        if let Some(r) = &mut self.dev.remote {
            v.append(&mut r.outbox);
        }
        v
    }

    /// Interfaces zur Auswahl: (Name, steht im Monitormodus)
    /// (Name, im Monitormodus, verbunden)
    pub fn iface_list(&self) -> Vec<(String, bool, bool)> {
        if self.is_server() {
            return self
                .remote_ifaces
                .iter()
                .map(|i| (i.name.clone(), i.monitor, i.connected))
                .collect();
        }
        #[cfg(not(target_arch = "wasm32"))]
        return self
            .ifaces
            .iter()
            .map(|i| (i.name.clone(), i.monitor, i.connected))
            .collect();
        #[cfg(target_arch = "wasm32")]
        Vec::new()
    }

    /// Tabelle aus dem Monitormodus füllen?
    pub fn is_monitor(&self) -> bool {
        !self.is_demo() && self.cfg.source == "monitor"
    }

    /// Quelle (neu) starten, z.B. nach einem Wechsel
    pub fn restart(&mut self) {
        self.aps.clear();
        self.history.clear();
        self.conn.clear();
        self.next_demo_link = 0.0;
        self.status.clear();
        self.error.clear();
        self.next_demo = 0.0;
        self.inbox.clear();
        if self.is_server() {
            if self.mon.remote.is_none() {
                self.mon.stop();
                self.mon.remote = Some(RemoteMon::default());
                self.mon.snap = None;
            }
            self.outbox.push(self.wifi_cmd(true));
            self.status = "verbinde mit dem Server …".into();
            let mut rest = self.dev.set_remote(true, &self.cfg.aux);
            self.outbox.append(&mut rest);
        } else if self.mon.remote.is_some() {
            // Scan am Server aus; ein dort laufender Monitormodus läuft weiter
            self.outbox.push(self.wifi_cmd(false));
            self.mon.remote = None;
            self.mon.snap = None;
        }
        if !self.is_server() && self.dev.remote.is_some() {
            // Empfänger am Server ausschalten, lokal weiter wie eingestellt
            let mut rest = self.dev.set_remote(false, &self.cfg.aux);
            self.outbox.append(&mut rest);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.scanner = None;
            self.ifaces = wd_wifi::interfaces();
            if !self.is_demo() && !self.is_monitor() && !self.is_server() {
                self.scanner = Some(wd_wifi::WifiScanner::start(
                    &self.cfg.iface,
                    self.cfg.interval_s,
                    self.cfg.paused || self.paused_by_monitor,
                ));
            }
        }
    }

    /// Scan wegen des Monitormodus angehalten (System-Scan als Quelle)
    pub fn scan_held_by_monitor(&self) -> bool {
        if self.is_server() {
            return self.remote_held;
        }
        self.paused_by_monitor && !self.is_demo() && !self.is_monitor()
    }

    /// Pause durch den Benutzer (wird gespeichert)
    pub fn set_paused(&mut self, p: bool) {
        self.cfg.paused = p;
        if self.is_server() {
            self.outbox.push(self.wifi_cmd(true));
        }
        self.apply_pause();
    }

    /// Scanner anhalten, wenn der Benutzer pausiert hat oder der Monitormodus läuft
    fn apply_pause(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(s) = &self.scanner {
            s.set_paused(self.cfg.paused || self.paused_by_monitor);
        }
    }

    pub fn set_interval(&mut self, s: f32) {
        self.cfg.interval_s = s;
        if self.is_server() {
            self.outbox.push(self.wifi_cmd(true));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(sc) = &self.scanner {
            sc.set_interval(s);
        }
    }

    pub fn set_iface(&mut self, name: String) {
        self.cfg.iface = name;
        self.aps.clear();
        if self.is_server() {
            self.outbox.push(self.wifi_cmd(true));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(sc) = &self.scanner {
            sc.set_iface(&self.cfg.iface);
        }
    }

    /// Neue Ergebnisse abholen; `true`, wenn sich die Liste geändert hat
    pub fn poll(&mut self, now: f64) -> bool {
        // vom Server: Monitormodus an dessen Anzeige, der Rest unten
        let mut remote_msgs = Vec::new();
        for m in std::mem::take(&mut self.inbox) {
            match (m, &mut self.mon.remote) {
                (WifiMsg::Snapshot(s), Some(r)) => r.inbox.push(Ok(s)),
                (WifiMsg::MonEnd(e), Some(r)) => r.inbox.push(Err(e)),
                (WifiMsg::Aux(v), _) => {
                    if let Some(r) = &mut self.dev.remote {
                        r.inbox.extend(v);
                    }
                }
                (m, _) => remote_msgs.push(m),
            }
        }
        let mut mon_changed = false;
        if let Some(samples) = self.mon.poll(now) {
            self.history.add_samples(&samples);
            mon_changed = self.is_server();
            if self.is_monitor()
                && let Some(s) = &self.mon.snap
            {
                self.aps = s
                    .bss
                    .iter()
                    .filter_map(|(_, b)| b.ap.clone().filter(|_| b.signal.is_some()))
                    .collect();
                self.iface = s.ready.as_ref().map_or(String::new(), |r| r.0.clone());
                self.history.add_scan_missing(&self.aps, now);
                self.status = format!("Monitormodus ({} Netze)", self.aps.len());
                mon_changed = true;
            }
        }
        // normalen Scan anhalten, solange der Monitormodus läuft (Adapter ist belegt);
        // ändert die gespeicherte Pause-Einstellung des Benutzers nicht
        let mon_running = self.mon.running();
        if mon_running != self.paused_by_monitor {
            self.paused_by_monitor = mon_running;
            self.apply_pause();
        }
        if self.is_monitor() {
            return mon_changed;
        }
        if self.is_server() {
            let mut changed = false;
            for m in remote_msgs {
                match m {
                    WifiMsg::Aps { iface, aps } => {
                        self.history.add_scan(&aps, now);
                        self.aps = aps;
                        self.iface = iface;
                        self.scans += 1;
                        self.error.clear();
                        changed = true;
                    }
                    WifiMsg::Status(s) => self.status = s,
                    WifiMsg::Link(l) => self.conn.push(*l),
                    WifiMsg::Error(e) => {
                        self.error = e;
                        self.aps.clear();
                        changed = true;
                    }
                    WifiMsg::Snapshot(_) | WifiMsg::MonEnd(_) | WifiMsg::Aux(_) => {}
                }
            }
            // Monitormodus am Server: Scan ist dort angehalten, Netze aus dem Monitor
            if mon_changed
                && self.remote_held
                && let Some(s) = &self.mon.snap
            {
                self.aps = s
                    .bss
                    .iter()
                    .filter_map(|(_, b)| b.ap.clone().filter(|_| b.signal.is_some()))
                    .collect();
                self.history.add_scan_missing(&self.aps, now);
                self.status = format!("Monitormodus am Server ({} Netze)", self.aps.len());
                changed = true;
            }
            if self.remote_connected && self.status.starts_with("verbinde") {
                self.status.clear();
            }
            return changed;
        }
        if self.is_demo() {
            // Demo-Verbindung: jede Sekunde neue Zähler
            if now >= self.next_demo_link {
                self.next_demo_link = now + 1.0;
                self.conn.push(link::demo_link(now));
            }
            if self.cfg.paused || now < self.next_demo {
                return false;
            }
            self.next_demo = now + self.cfg.interval_s.max(1.0) as f64;
            self.aps = self.demo.scan();
            self.history.add_scan(&self.aps, now);
            self.iface = "demo".into();
            self.scans += 1;
            self.status = "Demo-Daten".into();
            return true;
        }
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut changed = false;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(sc) = &self.scanner {
            use wd_wifi::WifiEvent;
            for e in sc.poll() {
                match e {
                    WifiEvent::Aps { iface, aps } => {
                        self.history.add_scan(&aps, now);
                        self.aps = aps;
                        self.iface = iface;
                        self.scans += 1;
                        self.error.clear();
                        changed = true;
                    }
                    WifiEvent::Status(s) => self.status = s,
                    WifiEvent::Link(l) => self.conn.push(*l),
                    WifiEvent::Error(e) => {
                        self.error = e;
                        self.aps.clear();
                        changed = true;
                    }
                }
            }
        }
        let _ = now;
        changed
    }

    pub fn find(&self, m: Mac) -> Option<&AccessPoint> {
        self.aps.iter().find(|a| a.bssid == m)
    }

    /// Steht die SSID in der eigenen Liste?
    pub fn marked(&self, ssid: &str) -> bool {
        ssid_list::matches(&self.cfg.ssid_list, ssid)
    }

    fn matches(&self, ap: &AccessPoint, band: Band) -> bool {
        if self.cfg.only_band && ap.band() != Some(band) {
            return false;
        }
        if !ssid_list::accepts(&self.cfg.ssid_list, self.cfg.ssid_mode, &ap.ssid) {
            return false;
        }
        let f = self.cfg.filter.trim().to_lowercase();
        if f.is_empty() {
            return true;
        }
        let hay = format!(
            "{} {} {} {} {} {} {}",
            ap.display_ssid(),
            ap.bssid,
            ap.vendor,
            ap.security,
            ap.channel(),
            ap.generation_label(),
            ap.band().map_or("", |b| b.label())
        )
        .to_lowercase();
        f.split_whitespace().all(|w| hay.contains(w))
    }

    /// Sichtbare APs (Filter), sortiert, als Indizes in `aps`
    pub fn rows(&self, band: Band) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.aps.len())
            .filter(|&i| self.matches(&self.aps[i], band))
            .collect();
        let key = self.cfg.sort;
        v.sort_by(|&a, &b| {
            let (a, b) = (&self.aps[a], &self.aps[b]);
            use std::cmp::Ordering;
            let o = match key {
                SortCol::Ssid => a
                    .display_ssid()
                    .to_lowercase()
                    .cmp(&b.display_ssid().to_lowercase()),
                SortCol::Bssid => a.bssid.cmp(&b.bssid),
                SortCol::Vendor => a.vendor.cmp(&b.vendor),
                SortCol::Band | SortCol::Channel | SortCol::Center => a.freq.total_cmp(&b.freq),
                SortCol::Width => a.width.cmp(&b.width),
                SortCol::Signal => a.signal_dbm.total_cmp(&b.signal_dbm),
                SortCol::Security => a.security.cmp(&b.security),
                SortCol::Generation => a.generation.cmp(&b.generation),
                SortCol::Utilization => a
                    .utilization
                    .unwrap_or(-1.0)
                    .total_cmp(&b.utilization.unwrap_or(-1.0)),
                SortCol::Stations => a.stations.cmp(&b.stations),
                SortCol::Seen => a
                    .last_seen_ms
                    .unwrap_or(u32::MAX)
                    .cmp(&b.last_seen_ms.unwrap_or(u32::MAX)),
            };
            // gleiche Werte: stabil nach Signal, dann BSSID
            let o = o
                .then_with(|| b.signal_dbm.total_cmp(&a.signal_dbm))
                .then_with(|| a.bssid.cmp(&b.bssid));
            if self.cfg.sort_desc { o.reverse() } else { o }.then(Ordering::Equal)
        });
        v
    }

    /// Filterzeile und Tabelle
    /// Unterer Bereich: Reiter „Netze“ (Tabelle), „Signalverlauf“ und „Details“
    pub fn bottom_ui(&mut self, ui: &mut egui::Ui, band: Band, now: f64) -> Option<ApAction> {
        let sel_name = self
            .selected
            .and_then(|m| self.find(m))
            .map(|a| a.display_ssid().to_string());
        // umbrechen statt überlaufen: sonst wird der ganze untere Bereich breiter als sichtbar
        ui.horizontal_wrapped(|ui| {
            let strong = |t: &str| egui::RichText::new(t).strong();
            ui.selectable_value(&mut self.tab, Tab::Networks, strong("Netze"));
            ui.selectable_value(&mut self.tab, Tab::History, strong("Signalverlauf"));
            let dl = match &sel_name {
                Some(n) => format!("Details: {n}"),
                None => "Details".into(),
            };
            ui.selectable_value(&mut self.tab, Tab::Details, strong(&dl))
                .on_hover_text("AP in der Tabelle oder im Spektrum auswählen");
            ui.selectable_value(&mut self.tab, Tab::Connection, strong("Verbindung"))
                .on_hover_text("Aktuelle WLAN-Verbindung dieses Geräts");
            let alerts = self.mon.alerts();
            let ml = if alerts > 0 {
                egui::RichText::new(format!("Monitor ({alerts}!)"))
                    .strong()
                    .color(Color32::from_rgb(240, 100, 70))
            } else if self.mon.running() {
                egui::RichText::new("Monitor (läuft)").strong()
            } else {
                strong("Monitor")
            };
            ui.selectable_value(&mut self.tab, Tab::Monitor, ml)
                .on_hover_text("Monitormodus: Kanalauslastung, Clients, Angriffserkennung");
            let n = self.dev.device_count();
            let dl = if self.dev.running() {
                format!("Funkgeräte ({n})")
            } else {
                "Funkgeräte".into()
            };
            ui.selectable_value(&mut self.tab, Tab::Devices, strong(&dl))
                .on_hover_text("BLE, Zigbee, Thread über einen Zusatzempfänger (ESP32)");
            ui.separator();
            if matches!(self.tab, Tab::Networks | Tab::History) {
                self.filter_row(ui, band);
            }
        });
        if self.ssid_dialog {
            self.ssid_dialog_ui(ui.ctx());
        }
        match self.tab {
            Tab::Networks => self.table_ui(ui, band),
            Tab::History => self.history_ui(ui, band, now),
            Tab::Details => {
                self.details_ui(ui);
                None
            }
            Tab::Connection => {
                self.connection_ui(ui);
                None
            }
            Tab::Monitor => {
                let ifaces: Vec<(String, bool)> =
                    self.iface_list().into_iter().map(|i| (i.0, i.2)).collect();
                let names: std::collections::HashMap<Mac, String> = self
                    .aps
                    .iter()
                    .filter(|a| !a.ssid.is_empty())
                    .map(|a| (a.bssid, a.ssid.clone()))
                    .collect();
                self.mon.ui(ui, &mut self.cfg.monitor, &ifaces, &names);
                None
            }
            Tab::Devices => {
                self.dev.ui(ui, &mut self.cfg.aux, now);
                None
            }
        }
    }

    fn history_ui(&mut self, ui: &mut egui::Ui, band: Band, now: f64) -> Option<ApAction> {
        let names: std::collections::HashMap<Mac, String> = self
            .aps
            .iter()
            .filter(|a| self.matches(a, band))
            .map(|a| (a.bssid, a.display_ssid().to_string()))
            .collect();
        let click = self
            .history
            .ui(ui, now, self.cfg.history_s as f64, self.selected, |m| {
                names.get(&m).cloned()
            });
        // Klick auf eine Kurve wählt den AP, Klick ins Leere hebt die Auswahl auf
        click.map(ApAction::Select)
    }

    /// Dialog zum Bearbeiten der SSID-Liste
    fn ssid_dialog_ui(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let mut current: Vec<String> = self
            .aps
            .iter()
            .filter(|a| !a.ssid.is_empty())
            .map(|a| a.ssid.clone())
            .collect();
        current.sort_by_key(|s| s.to_lowercase());
        current.dedup();
        let list = &mut self.cfg.ssid_list;
        egui::Window::new("SSID-Liste")
            .open(&mut open)
            .collapsible(false)
            .default_width(380.0)
            .show(ctx, |ui| {
                ui.label(
                    "Eigene bzw. bekannte Netze. Über „Nur Liste“ oder „Liste ausblenden“ werden \
                     Tabelle, Kanalgraph und Signalverlauf eingeschränkt. Muster mit * und ? sind \
                     möglich, z.B. „FRITZ!Box*“.",
                );
                ui.add_space(6.0);
                let mut remove = None;
                egui::ScrollArea::vertical()
                    .id_salt("ssid_liste")
                    .max_height(180.0)
                    .show(ui, |ui| {
                        if list.is_empty() {
                            ui.weak("(leer)");
                        }
                        for (k, e) in list.iter().enumerate() {
                            ui.horizontal(|ui| {
                                if ui.small_button("x").on_hover_text("Entfernen").clicked() {
                                    remove = Some(k);
                                }
                                ui.label(e);
                            });
                        }
                    });
                if let Some(k) = remove {
                    list.remove(k);
                }
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.ssid_input)
                            .hint_text("SSID oder Muster …")
                            .desired_width(220.0),
                    );
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.button("Hinzufügen").clicked() || enter {
                        let t = self.ssid_input.trim().to_string();
                        if !t.is_empty() && !list.contains(&t) {
                            list.push(t);
                        }
                        self.ssid_input.clear();
                    }
                });
                egui::CollapsingHeader::new("Aus aktuellem Scan").show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("ssid_scan")
                        .max_height(200.0)
                        .show(ui, |ui| {
                            for s in &current {
                                let mut on = list.contains(s);
                                if ui.checkbox(&mut on, s).changed() {
                                    if on {
                                        list.push(s.clone());
                                    } else {
                                        list.retain(|e| e != s);
                                    }
                                }
                            }
                        });
                });
            });
        self.ssid_dialog = open;
    }

    fn filter_row(&mut self, ui: &mut egui::Ui, band: Band) {
        {
            ui.add(
                egui::TextEdit::singleline(&mut self.cfg.filter)
                    .hint_text("Filter: SSID, BSSID, Hersteller, Sicherheit, Kanal …")
                    .desired_width(320.0),
            );
            if !self.cfg.filter.is_empty()
                && ui
                    .small_button("x")
                    .on_hover_text("Filter löschen")
                    .clicked()
            {
                self.cfg.filter.clear();
            }
            ui.checkbox(&mut self.cfg.only_band, "nur aktuelles Band");
            egui::ComboBox::from_id_salt("ssid_modus")
                .selected_text(self.cfg.ssid_mode.label())
                .show_ui(ui, |ui| {
                    for m in SsidMode::ALL {
                        ui.selectable_value(&mut self.cfg.ssid_mode, m, m.label());
                    }
                })
                .response
                .on_hover_text("Anzeige mit der eigenen SSID-Liste einschränken");
            if ui
                .button(format!("SSID-Liste ({})", self.cfg.ssid_list.len()))
                .on_hover_text("Eigene Netze markieren (★), Muster mit * und ?")
                .clicked()
            {
                self.ssid_dialog = true;
            }
            if self.tab == Tab::History {
                egui::ComboBox::from_id_salt("verlauf_fenster")
                    .selected_text(fmt_window(self.cfg.history_s))
                    .show_ui(ui, |ui| {
                        for w in history::WINDOWS {
                            ui.selectable_value(&mut self.cfg.history_s, w, fmt_window(w));
                        }
                    });
            }
            let rows = self.rows(band).len();
            ui.weak(format!("{rows} von {} Netzen", self.aps.len()));
            if !self.error.is_empty() {
                ui.colored_label(Color32::from_rgb(230, 110, 90), &self.error);
            } else if !self.status.is_empty() {
                ui.colored_label(Color32::from_rgb(224, 160, 64), &self.status);
            }
        }
    }

    fn details_ui(&mut self, ui: &mut egui::Ui) {
        let Some(m) = self.selected else {
            ui.add_space(8.0);
            ui.weak("AP in der Tabelle oder im Spektrum auswählen, um Details zu sehen.");
            return;
        };
        let Some(ap) = self.find(m) else {
            ui.add_space(8.0);
            ui.weak(format!("{m}: nicht mehr im Scan"));
            return;
        };
        let mut sections = wd_core::wifi::details::ap_details(ap);
        // Monitormodus: was er über dieses Netz weiss (nach „Allgemein“)
        if let Some(snap) = &self.mon.snap
            && let Some(b) = snap.bss(&m)
        {
            let k = 1.min(sections.len());
            sections.insert(k, wd_core::wifi::details::monitor_section(b, snap.t));
        }
        let raw = wd_core::wifi::details::raw_text(&ap.ies);
        let title = format!("{}   ({})", ap.display_ssid(), ap.bssid);
        sections_ui(ui, &title, &sections, &raw);
    }

    fn connection_ui(&mut self, ui: &mut egui::Ui) {
        let (title, sections) = self.conn.sections(&self.aps);
        if sections.is_empty() {
            ui.add_space(8.0);
            ui.label(egui::RichText::new(title).strong());
            ui.weak(if self.is_demo() {
                "Demo-Verbindung startet …"
            } else if self.is_server() {
                "Verbindung des Servers – wird jede Sekunde dort abgefragt."
            } else {
                "Die Verbindung wird jede Sekunde über nl80211 abgefragt (ohne besondere Rechte)."
            });
            return;
        }
        sections_ui(ui, &title, &sections, "");
    }

    fn table_ui(&mut self, ui: &mut egui::Ui, band: Band) -> Option<ApAction> {
        let mut action = None;
        let rows = self.rows(band);
        let selected = self.selected;
        let mut sort_click = None;
        let mut list_op: Option<(String, bool)> = None;
        let mut open_dialog = false;
        let row_h = 20.0;
        // Text nicht markierbar: sonst fängt er den Klick ab und die Zeile wird nicht gewählt
        ui.style_mut().interaction.selectable_labels = false;
        let mut tb = TableBuilder::new(ui)
            .id_salt("ap_tabelle")
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .auto_shrink([false, false])
            // egui_extras nimmt sonst mindestens 200 px, auch wenn weniger sichtbar ist: die
            // Tabelle ragt dann unter die Statusleiste und kurze Listen lassen sich nicht scrollen
            .min_scrolled_height(0.0)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
        for (k, &(_, _, w)) in COLUMNS.iter().enumerate() {
            tb = tb.column(if k + 1 == COLUMNS.len() {
                Column::remainder().at_least(w)
            } else {
                Column::initial(w).clip(true)
            });
        }
        tb.header(row_h, |mut h| {
            for &(col, name, _) in &COLUMNS {
                h.col(|ui| {
                    let arrow = if self.cfg.sort == col {
                        if self.cfg.sort_desc { " v" } else { " ^" }
                    } else {
                        ""
                    };
                    let r = ui.add(
                        egui::Label::new(egui::RichText::new(format!("{name}{arrow}")).strong())
                            .sense(Sense::click()),
                    );
                    if r.clicked() {
                        sort_click = Some(col);
                    }
                });
            }
        })
        .body(|body| {
            body.rows(row_h, rows.len(), |mut row| {
                let ap = &self.aps[rows[row.index()]];
                row.set_selected(selected == Some(ap.bssid));
                let col = ap_color(&ap.bssid);
                row.col(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                    ui.painter().rect_filled(r, 2.0, col);
                    if ssid_list::matches(&self.cfg.ssid_list, &ap.ssid) {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), Sense::hover());
                        paint_star(
                            ui.painter(),
                            r.center(),
                            6.0,
                            Color32::from_rgb(240, 200, 60),
                        );
                    }
                    let t = egui::RichText::new(ap.display_ssid());
                    let t = if ap.ssid.is_empty() {
                        t.italics().weak()
                    } else {
                        t
                    };
                    let t = if ap.connected { t.strong() } else { t };
                    ui.label(t)
                        .on_hover_text(if ap.connected { "verbunden" } else { "" });
                });
                row.col(|ui| {
                    ui.monospace(ap.bssid.to_string());
                });
                row.col(|ui| {
                    ui.label(&ap.vendor);
                });
                row.col(|ui| {
                    ui.label(ap.band().map_or("", |b| b.label()));
                });
                row.col(|ui| {
                    let dfs = if ap.dfs() { " DFS" } else { "" };
                    ui.label(format!("{}{dfs}", ap.channel()));
                });
                row.col(|ui| {
                    ui.label(format!("{}", ap.width));
                });
                row.col(|ui| {
                    ui.label(format!("{:.0}", ap.center));
                });
                row.col(|ui| {
                    ui.colored_label(
                        signal_color(ap.signal_dbm),
                        format!("{:.0} dBm", ap.signal_dbm),
                    );
                });
                row.col(|ui| {
                    ui.label(&ap.security);
                });
                row.col(|ui| {
                    ui.label(ap.generation_label());
                });
                row.col(|ui| {
                    ui.label(
                        ap.utilization
                            .map_or(String::new(), |u| format!("{u:.0} %")),
                    );
                });
                row.col(|ui| {
                    ui.label(ap.stations.map_or(String::new(), |s| s.to_string()));
                });
                row.col(|ui| {
                    ui.label(ap.last_seen_ms.map_or(String::new(), fmt_age));
                });
                let r = row.response();
                let ssid = ap.ssid.clone();
                r.context_menu(|ui| {
                    if !ssid.is_empty() {
                        if self.cfg.ssid_list.contains(&ssid) {
                            if ui
                                .button(format!("„{ssid}“ aus SSID-Liste entfernen"))
                                .clicked()
                            {
                                list_op = Some((ssid.clone(), false));
                            }
                        } else if ssid_list::matches(&self.cfg.ssid_list, &ssid) {
                            ui.weak("über ein Muster in der SSID-Liste");
                        } else if ui
                            .button(format!("„{ssid}“ zur SSID-Liste hinzufügen"))
                            .clicked()
                        {
                            list_op = Some((ssid.clone(), true));
                        }
                    }
                    if ui.button("SSID-Liste bearbeiten …").clicked() {
                        open_dialog = true;
                    }
                });
                if r.double_clicked() {
                    action = Some(ApAction::Zoom(ap.bssid));
                } else if r.clicked() {
                    action = Some(ApAction::Select(if selected == Some(ap.bssid) {
                        None
                    } else {
                        Some(ap.bssid)
                    }));
                }
            });
        });
        match list_op {
            Some((s, true)) => self.cfg.ssid_list.push(s),
            Some((s, false)) => self.cfg.ssid_list.retain(|e| *e != s),
            None => {}
        }
        if open_dialog {
            self.ssid_dialog = true;
        }
        if let Some(c) = sort_click {
            if self.cfg.sort == c {
                self.cfg.sort_desc = !self.cfg.sort_desc;
            } else {
                self.cfg.sort = c;
                // Zahlen absteigend, Texte aufsteigend
                self.cfg.sort_desc = matches!(
                    c,
                    SortCol::Signal
                        | SortCol::Utilization
                        | SortCol::Stations
                        | SortCol::Width
                        | SortCol::Generation
                );
            }
        }
        action
    }

    /// AP-Kurven über die belegte Kanalbreite ins Spektrum zeichnen
    pub fn paint_curves(
        &self,
        painter: &Painter,
        rect: Rect,
        view: &FreqView,
        sp: &Spectrum,
        band: Band,
    ) {
        if self.cfg.ap_alpha <= 0.0 {
            return;
        }
        let clip = painter.with_clip_rect(rect);
        let mut aps: Vec<&AccessPoint> = self
            .aps
            .iter()
            .filter(|a| a.band() == Some(band) && self.matches(a, band))
            .collect();
        // ausgewählter zuletzt (oben)
        aps.sort_by_key(|a| Some(a.bssid) == self.selected);
        let any_sel = self.selected.is_some();
        for ap in aps {
            let (lo, hi) = ap.span();
            if hi < view.lo || lo > view.hi {
                continue;
            }
            let sel = Some(ap.bssid) == self.selected;
            let col = ap_color(&ap.bssid);
            let n = 48;
            let bottom = rect.bottom();
            let top = sp.y_of(ap.signal_dbm, rect);
            let mut pts: Vec<Pos2> = (0..=n)
                .map(|k| {
                    let u = -1.0 + 2.0 * k as f64 / n as f64;
                    let f = ap.center + u * ap.width as f64 / 2.0;
                    // Fuss immer am unteren Rand, Spitze beim Signalpegel
                    let y = bottom + (top - bottom) * (1.0 - (u as f32).powi(8));
                    pos2(view.x_of(f, rect), y)
                })
                .collect();
            let fill_a = if sel {
                110
            } else if any_sel {
                25
            } else {
                45
            };
            // Füllung als Streifen (die Kurve ist nicht konvex)
            let base = bottom;
            let k = self.cfg.ap_alpha.clamp(0.0, 1.0);
            let fill = Color32::from_rgba_unmultiplied(
                col.r(),
                col.g(),
                col.b(),
                (fill_a as f32 * k) as u8,
            );
            let mut mesh = egui::Mesh::default();
            for w in pts.windows(2) {
                let i = mesh.vertices.len() as u32;
                for p in [w[0], w[1], pos2(w[1].x, base), pos2(w[0].x, base)] {
                    mesh.colored_vertex(p, fill);
                }
                mesh.add_triangle(i, i + 1, i + 2);
                mesh.add_triangle(i, i + 2, i + 3);
            }
            clip.add(Shape::mesh(mesh));
            let line = if sel || !any_sel {
                col
            } else {
                col.gamma_multiply(0.7)
            }
            .gamma_multiply(k);
            clip.add(Shape::line(
                std::mem::take(&mut pts),
                Stroke::new(if sel { 3.0 } else { 1.5 }, line),
            ));
            let top = pos2(
                view.x_of(ap.center, rect),
                sp.y_of(ap.signal_dbm, rect) - 2.0,
            );
            clip.text(
                top,
                Align2::CENTER_BOTTOM,
                ap.display_ssid(),
                FontId::proportional(if sel { 13.0 } else { 11.5 }),
                line,
            );
        }
    }

    /// Markierung des ausgewählten AP (z.B. im Wasserfall)
    pub fn paint_selection(&self, painter: &Painter, rect: Rect, view: &FreqView, band: Band) {
        let Some(ap) = self.selected.and_then(|m| self.find(m)) else {
            return;
        };
        if ap.band() != Some(band) {
            return;
        }
        let (lo, hi) = ap.span();
        let x0 = view.x_of(lo, rect).max(rect.left());
        let x1 = view.x_of(hi, rect).min(rect.right());
        if x1 <= x0 {
            return;
        }
        let col = ap_color(&ap.bssid);
        let r = Rect::from_x_y_ranges(x0..=x1, rect.y_range());
        painter.rect_stroke(
            r,
            0.0,
            Stroke::new(1.5, col.gamma_multiply(0.9)),
            egui::StrokeKind::Inside,
        );
    }

    /// AP unter dem Mauszeiger im Spektrum (die am knappsten getroffene Kurve)
    pub fn hit(&self, f: f64, db: f32, band: Band) -> Option<Mac> {
        if self.cfg.ap_alpha <= 0.0 {
            return None;
        }
        self.aps
            .iter()
            .filter(|a| a.band() == Some(band) && self.matches(a, band))
            .filter(|a| (f - a.center).abs() <= a.width as f64 / 2.0 && db <= a.signal_dbm)
            .min_by(|a, b| (a.signal_dbm - db).total_cmp(&(b.signal_dbm - db)))
            .map(|a| a.bssid)
    }
}

/// Feste Farbe je BSSID
pub fn ap_color(m: &Mac) -> Color32 {
    // FNV-1a
    let mut h: u32 = 0x811c9dc5;
    for b in m.0 {
        h = (h ^ b as u32).wrapping_mul(0x0100_0193);
    }
    let hue = (h % 360) as f32 / 360.0;
    let sat = (170 + (h >> 9) % 60) as f32 / 255.0;
    egui::ecolor::Hsva::new(hue, sat, 0.9, 1.0).into()
}

pub fn signal_color(dbm: f32) -> Color32 {
    if dbm >= -60.0 {
        Color32::from_rgb(80, 200, 120)
    } else if dbm >= -70.0 {
        Color32::from_rgb(200, 200, 80)
    } else if dbm >= -80.0 {
        Color32::from_rgb(230, 150, 60)
    } else {
        Color32::from_rgb(220, 80, 80)
    }
}

fn fmt_age(ms: u32) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.0} s", ms as f32 / 1000.0)
    }
}

fn fmt_window(s: u32) -> String {
    if s >= 120 {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

/// Fünfzackiger Stern (Markierung der eigenen SSID-Liste)
fn paint_star(painter: &Painter, c: Pos2, r: f32, col: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(c, col);
    for k in 0..10 {
        let a = -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::PI / 5.0;
        let rr = if k % 2 == 0 { r } else { r * 0.42 };
        mesh.colored_vertex(c + egui::vec2(a.cos(), a.sin()) * rr, col);
    }
    for k in 0..10u32 {
        mesh.add_triangle(0, 1 + k, 1 + (k + 1) % 10);
    }
    painter.add(mesh);
}

/// Titel und Abschnitte in 1–3 Spalten (nach Zeilenzahl ausgeglichen), optional Rohdaten
fn sections_ui(ui: &mut egui::Ui, title: &str, sections: &[Section], raw: &str) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.heading(title);
            ui.add_space(4.0);
            let ncol = if ui.available_width() > 900.0 {
                3
            } else if ui.available_width() > 560.0 {
                2
            } else {
                1
            };
            let mut cols: Vec<Vec<&Section>> = vec![Vec::new(); ncol];
            let mut load = vec![0usize; ncol];
            for sec in sections {
                let k = (0..ncol).min_by_key(|&k| load[k]).unwrap_or(0);
                load[k] += sec.rows.len() + 2;
                cols[k].push(sec);
            }
            ui.columns(ncol, |uis| {
                for (k, col) in cols.iter().enumerate() {
                    let ui = &mut uis[k];
                    for sec in col {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.strong(&sec.title);
                            egui::Grid::new(("abschnitt", &sec.title))
                                .num_columns(2)
                                .spacing([12.0, 3.0])
                                .show(ui, |ui| {
                                    for (k, v) in &sec.rows {
                                        ui.weak(k);
                                        ui.add(egui::Label::new(v).wrap().selectable(true));
                                        ui.end_row();
                                    }
                                });
                        });
                        ui.add_space(6.0);
                    }
                }
            });
            if !raw.is_empty() {
                egui::CollapsingHeader::new("Rohdaten (Informationselemente)").show(ui, |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(raw).monospace()).selectable(true));
                });
            }
        });
}
