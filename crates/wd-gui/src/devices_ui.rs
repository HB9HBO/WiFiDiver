//! Reiter „Funkgeräte“: Zusatzempfänger (ESP32) und Decoder (§5.5). Generische Ansicht: Geräteliste
//! (nach Protokoll und Adresse zusammengefasst) und Ereignisliste, darüber die Felder des gewählten
//! Geräts. Die Decoder selbst kennen die Oberfläche nicht.

use std::collections::{BTreeSet, HashMap, VecDeque};

use eframe::egui::{self, Color32};
use serde::{Deserialize, Serialize};
use wd_decode::{Decoder, Event};

use crate::proto::{AuxEvent, AuxInfo, AuxStatus, ToServer};
use crate::table::{self, Cell, Sort};

/// höchstens so viele Ereignisse behalten
const MAX_EVENTS: usize = 5000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuxSettings {
    /// Empfänger beim Start verbinden
    pub enabled: bool,
    /// leer = automatisch
    pub port: String,
    pub ble: bool,
    pub ieee802154: bool,
    /// fester 802.15.4-Kanal (11–26)
    pub channel: u16,
    /// alle 802.15.4-Kanäle durchlaufen
    pub hop: bool,
    pub dwell_ms: u32,
}

impl Default for AuxSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: String::new(),
            ble: true,
            ieee802154: true,
            channel: 15,
            hop: true,
            dwell_ms: 500,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sub {
    Devices,
    Events,
}

struct Device {
    protocol: &'static str,
    key: String,
    name: Option<String>,
    vendor: Option<String>,
    kind: String,
    rssi: Option<f32>,
    rssi_max: Option<f32>,
    channels: BTreeSet<u16>,
    count: u64,
    first: f64,
    last: f64,
    summary: String,
    fields: Vec<(String, String)>,
}

/// Empfänger am WifiDiver-Server: Meldungen von dort, Befehle dorthin
#[derive(Default)]
pub struct RemoteAux {
    pub running: bool,
    pub inbox: Vec<AuxEvent>,
    pub outbox: Vec<ToServer>,
}

pub struct DevicesUi {
    #[cfg(not(target_arch = "wasm32"))]
    rx: Option<wd_aux::AuxReceiver>,
    /// gesetzt: Empfänger läuft am Server (WLAN-Quelle „Server“)
    pub remote: Option<RemoteAux>,
    info: Option<AuxInfo>,
    ports: Vec<String>,
    /// letzte Statuszeile mit Empfangszeit (für Raten)
    status: Option<(f64, AuxStatus)>,
    rates: (f32, f32),
    current_channel: u16,
    lost: u64,
    /// Zählerstand „verloren“ der ersten Statuszeile nach dem Verbinden
    lost0: Option<u64>,
    error: String,
    decoders: Vec<Box<dyn Decoder>>,
    devices: HashMap<(&'static str, String), Device>,
    events: VecDeque<Event>,
    sub: Sub,
    sorts: [Sort; 2],
    selected: Option<(&'static str, String)>,
    filter: String,
    /// Protokollfilter ("" = alle)
    proto: &'static str,
    started: bool,
}

impl Default for DevicesUi {
    fn default() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            rx: None,
            remote: None,
            info: None,
            ports: Vec::new(),
            status: None,
            rates: (0.0, 0.0),
            current_channel: 0,
            lost: 0,
            lost0: None,
            error: String::new(),
            decoders: wd_decode::all(),
            devices: HashMap::new(),
            events: VecDeque::new(),
            sub: Sub::Devices,
            sorts: [(8, false), (0, true)],
            selected: None,
            filter: String::new(),
            proto: "",
            started: false,
        }
    }
}

fn ago(t: f64, now: f64) -> String {
    let d = (now - t).max(0.0);
    if d < 90.0 {
        format!("{d:.0} s")
    } else if d < 5400.0 {
        format!("{:.0} min", d / 60.0)
    } else {
        format!("{:.1} h", d / 3600.0)
    }
}

fn proto_color(p: &str) -> Color32 {
    match p {
        "BLE" => Color32::from_rgb(90, 170, 255),
        "Remote ID" => Color32::from_rgb(255, 120, 80),
        "Zigbee" => Color32::from_rgb(240, 200, 60),
        "Thread" => Color32::from_rgb(120, 220, 140),
        _ => Color32::from_rgb(200, 160, 255),
    }
}

fn rssi_cell(r: Option<f32>) -> Cell {
    match r {
        Some(v) => Cell::num(format!("{v:.0}"), v as f64),
        None => Cell::num("–", -999.0),
    }
}

impl DevicesUi {
    pub fn running(&self) -> bool {
        if let Some(r) = &self.remote {
            return r.running;
        }
        self.local_running()
    }

    fn local_running(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.rx.is_some();
        #[cfg(target_arch = "wasm32")]
        false
    }

    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    /// Befehle für den gewünschten Anfangszustand (auch für den Server)
    #[cfg(not(target_arch = "wasm32"))]
    pub fn init_cmds(cfg: &AuxSettings) -> Vec<wd_aux::AuxCmd> {
        use wd_aux::AuxCmd;
        vec![
            AuxCmd::Ble(cfg.ble),
            AuxCmd::Ieee802154(cfg.ieee802154),
            if cfg.hop {
                AuxCmd::Hop(cfg.dwell_ms)
            } else {
                AuxCmd::Channel(cfg.channel)
            },
        ]
    }

    /// Befehle für geänderte Einstellungen
    #[cfg(not(target_arch = "wasm32"))]
    pub fn changed_cmds(old: &AuxSettings, new: &AuxSettings) -> Vec<wd_aux::AuxCmd> {
        use wd_aux::AuxCmd;
        let mut v = Vec::new();
        if new.ble != old.ble {
            v.push(AuxCmd::Ble(new.ble));
        }
        if new.ieee802154 != old.ieee802154 {
            v.push(AuxCmd::Ieee802154(new.ieee802154));
        }
        if new.hop != old.hop
            || (new.hop && new.dwell_ms != old.dwell_ms)
            || (!new.hop && new.channel != old.channel)
        {
            v.push(if new.hop {
                AuxCmd::Hop(new.dwell_ms)
            } else {
                AuxCmd::Channel(new.channel)
            });
        }
        v
    }

    /// Umschalten zwischen lokalem Empfänger und Server (WLAN-Quelle gewechselt); gibt noch zu
    /// sendende Befehle zurück (Ausschalten am Server)
    pub fn set_remote(&mut self, remote: bool, cfg: &AuxSettings) -> Vec<ToServer> {
        if remote == self.remote.is_some() {
            return Vec::new();
        }
        self.stop();
        let rest = self.remote.take().map(|r| r.outbox).unwrap_or_default();
        if remote {
            let mut r = RemoteAux::default();
            if cfg.enabled {
                r.outbox.push(ToServer::Aux {
                    on: true,
                    cfg: cfg.clone(),
                });
            }
            self.remote = Some(r);
        } else {
            // lokal wie beim Programmstart: eingeschaltet → verbinden
            self.started = false;
        }
        rest
    }

    /// Verbindung zum Server neu: gewünschten Zustand erneut senden
    pub fn on_reconnect(&mut self, cfg: &AuxSettings) {
        if let Some(r) = &mut self.remote
            && cfg.enabled
        {
            r.outbox.push(ToServer::Aux {
                on: true,
                cfg: cfg.clone(),
            });
        }
    }

    fn start(&mut self, cfg: &AuxSettings) {
        self.error.clear();
        self.info = None;
        self.status = None;
        if let Some(r) = &mut self.remote {
            r.outbox.push(ToServer::Aux {
                on: true,
                cfg: cfg.clone(),
            });
        } else {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.rx = Some(wd_aux::AuxReceiver::start(&cfg.port, Self::init_cmds(cfg)));
            }
        }
    }

    fn stop(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.rx = None;
        }
        if let Some(r) = &mut self.remote {
            r.outbox.push(ToServer::Aux {
                on: false,
                cfg: AuxSettings::default(),
            });
        }
        self.info = None;
        self.status = None;
        self.rates = (0.0, 0.0);
    }

    /// geänderte Einstellungen an den laufenden Empfänger
    fn apply(&mut self, old: &AuxSettings, cfg: &AuxSettings) {
        if let Some(r) = &mut self.remote {
            if r.running {
                r.outbox.push(ToServer::Aux {
                    on: true,
                    cfg: cfg.clone(),
                });
            }
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(rx) = &self.rx {
            for c in Self::changed_cmds(old, cfg) {
                rx.send(c);
            }
        }
        let _ = old;
    }

    /// Meldungen des Empfängers abholen und dekodieren; `true` = etwas Neues
    pub fn poll(&mut self, cfg: &AuxSettings, now: f64) -> bool {
        let evs: Vec<AuxEvent> = if let Some(r) = &mut self.remote {
            std::mem::take(&mut r.inbox)
        } else {
            if !self.started {
                self.started = true;
                if cfg.enabled {
                    self.start(cfg);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.rx
                    .as_ref()
                    .map(|rx| rx.drain().into_iter().map(Into::into).collect())
                    .unwrap_or_default()
            }
            #[cfg(target_arch = "wasm32")]
            Vec::new()
        };
        let changed = !evs.is_empty();
        for m in evs {
            match m {
                AuxEvent::Info(i) => {
                    self.error.clear();
                    self.lost0 = None;
                    self.info = Some(i);
                }
                AuxEvent::Status(s) => {
                    if let Some((t0, s0)) = &self.status {
                        let dt = (now - t0).max(0.2) as f32;
                        self.rates = (
                            s.ble.saturating_sub(s0.ble) as f32 / dt,
                            s.ieee802154.saturating_sub(s0.ieee802154) as f32 / dt,
                        );
                    }
                    self.current_channel = s.channel;
                    // die Firmware zählt seit ihrem Start (auch ohne Leser am Anschluss)
                    let base = *self.lost0.get_or_insert(s.lost);
                    self.lost = s.lost.saturating_sub(base);
                    self.error.clear();
                    self.status = Some((now, s));
                }
                AuxEvent::Error(e) => {
                    self.error = e;
                    self.info = None;
                }
                AuxEvent::Packet(mut p) => {
                    // Empfangszeit auf die Uhr der Anwendung
                    p.t = now;
                    if let Some(e) = wd_decode::decode(&mut self.decoders, &p) {
                        self.add(e);
                    }
                }
            }
        }
        changed
    }

    fn add(&mut self, e: Event) {
        if let Some(key) = &e.device {
            let d = self
                .devices
                .entry((e.protocol, key.clone()))
                .or_insert_with(|| Device {
                    protocol: e.protocol,
                    key: key.clone(),
                    name: None,
                    vendor: None,
                    kind: String::new(),
                    rssi: None,
                    rssi_max: None,
                    channels: BTreeSet::new(),
                    count: 0,
                    first: e.t,
                    last: e.t,
                    summary: String::new(),
                    fields: Vec::new(),
                });
            d.count += 1;
            d.last = e.t;
            if e.name.is_some() {
                d.name = e.name.clone();
            }
            if e.vendor.is_some() {
                d.vendor = e.vendor.clone();
            }
            d.kind = e.kind.clone();
            d.rssi = e.rssi;
            d.rssi_max = match (d.rssi_max, e.rssi) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            if let Some(c) = e.channel {
                d.channels.insert(c);
            }
            d.summary = e.summary.clone();
            // Felder zusammenführen: neue Werte ersetzen alte gleichen Namens (Scan-Antwort und
            // Advertising ergänzen sich so)
            for (k, v) in &e.fields {
                match d.fields.iter_mut().find(|(a, _)| a == k) {
                    Some(f) => f.1 = v.clone(),
                    None => d.fields.push((k.clone(), v.clone())),
                }
            }
        }
        self.events.push_back(e);
        if self.events.len() > MAX_EVENTS {
            self.events.pop_front();
        }
    }

    fn matches(&self, proto: &str, texts: &[&str]) -> bool {
        if !self.proto.is_empty() && proto != self.proto {
            return false;
        }
        let f = self.filter.trim().to_lowercase();
        f.is_empty() || texts.iter().any(|t| t.to_lowercase().contains(&f))
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cfg: &mut AuxSettings, now: f64) {
        if cfg!(target_arch = "wasm32") && self.remote.is_none() {
            ui.add_space(8.0);
            ui.weak(
                "Zusatzempfänger (ESP32) gibt es in der nativen Version oder über den Server \
                 (WLAN-Quelle „Server“).",
            );
            return;
        }
        self.controls(ui, cfg);
        ui.separator();
        self.lists(ui, now);
    }

    fn controls(&mut self, ui: &mut egui::Ui, cfg: &mut AuxSettings) {
        let before = cfg.clone();
        let remote = self.remote.is_some();
        ui.horizontal_wrapped(|ui| {
            let running = self.running();
            let mut on = running;
            ui.toggle_value(&mut on, "Empfänger")
                .on_hover_text("ESP32 mit WifiDiver-Firmware (firmware/esp32) über USB");
            if on != running {
                cfg.enabled = on;
                if on {
                    self.start(cfg);
                } else {
                    self.stop();
                }
            }
            if remote {
                ui.weak("am Server");
            }
            ui.label("Anschluss");
            // am Server wird der erste ESP32 genommen (die Anschlüsse dort kennt die Oberfläche nicht)
            ui.add_enabled_ui(!running && !remote, |ui| {
                let r = egui::ComboBox::from_id_salt("aux_port")
                    .selected_text(if cfg.port.is_empty() {
                        "automatisch"
                    } else {
                        &cfg.port
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut cfg.port, String::new(), "automatisch");
                        for p in &self.ports {
                            ui.selectable_value(&mut cfg.port, p.clone(), p);
                        }
                    });
                #[cfg(not(target_arch = "wasm32"))]
                if r.response.clicked() {
                    self.ports = wd_aux::list_ports();
                }
                let _ = r;
            });
            ui.separator();
            ui.checkbox(&mut cfg.ble, "BLE");
            ui.checkbox(&mut cfg.ieee802154, "802.15.4");
            ui.add_enabled_ui(cfg.ieee802154, |ui| {
                ui.checkbox(&mut cfg.hop, "Kanäle durchlaufen")
                    .on_hover_text("Kanäle 11–26 nacheinander abhören");
                if cfg.hop {
                    ui.add(
                        egui::DragValue::new(&mut cfg.dwell_ms)
                            .range(100..=10_000)
                            .speed(10)
                            .suffix(" ms"),
                    )
                    .on_hover_text("Verweildauer pro Kanal");
                } else {
                    egui::ComboBox::from_id_salt("aux_ch")
                        .selected_text(format!(
                            "Kanal {} ({:.0} MHz)",
                            cfg.channel,
                            wd_decode::ieee802154::freq(cfg.channel)
                        ))
                        .show_ui(ui, |ui| {
                            for c in 11..=26u16 {
                                ui.selectable_value(
                                    &mut cfg.channel,
                                    c,
                                    format!("{c} ({:.0} MHz)", wd_decode::ieee802154::freq(c)),
                                );
                            }
                        });
                }
            });
            ui.separator();
            if ui.button("Leeren").clicked() {
                self.devices.clear();
                self.events.clear();
                self.selected = None;
            }
        });
        if *cfg != before {
            self.apply(&before, cfg);
        }
        // Zustandszeile
        ui.horizontal_wrapped(|ui| {
            if let Some(i) = &self.info {
                let mut caps = Vec::new();
                if i.ble {
                    caps.push("BLE");
                }
                if i.ieee802154 {
                    caps.push("802.15.4");
                }
                ui.label(format!(
                    "{} an {} (Firmware {}): {}",
                    i.chip.to_uppercase(),
                    i.port,
                    i.firmware,
                    caps.join(", ")
                ));
                ui.separator();
                ui.label(format!(
                    "BLE {:.0}/s · 802.15.4 {:.0}/s · Kanal {}",
                    self.rates.0, self.rates.1, self.current_channel
                ));
                if self.lost > 0 {
                    ui.colored_label(
                        Color32::from_rgb(240, 160, 60),
                        format!("{} verloren", self.lost),
                    )
                    .on_hover_text("Pakete, die im ESP32 nicht mehr in die Warteschlange passten");
                }
            } else if !self.error.is_empty() {
                ui.colored_label(Color32::from_rgb(240, 100, 70), &self.error);
            } else if self.running() {
                ui.weak("verbinde …");
            } else {
                ui.weak(
                    "Empfänger aus. ESP32 mit der WifiDiver-Firmware anschliessen (firmware/esp32) \
                     und einschalten.",
                );
            }
        });
    }

    fn lists(&mut self, ui: &mut egui::Ui, now: f64) {
        let n_ev = self.events.len();
        let n_dev = self.devices.len();
        ui.horizontal_wrapped(|ui| {
            let strong = |t: String| egui::RichText::new(t).strong();
            ui.selectable_value(
                &mut self.sub,
                Sub::Devices,
                strong(format!("Geräte ({n_dev})")),
            );
            ui.selectable_value(
                &mut self.sub,
                Sub::Events,
                strong(format!("Ereignisse ({n_ev})")),
            );
            ui.separator();
            for (p, l) in [
                ("", "Alle"),
                ("BLE", "BLE"),
                ("Remote ID", "Remote ID"),
                ("Zigbee", "Zigbee"),
                ("Thread", "Thread"),
                ("802.15.4", "802.15.4"),
            ] {
                ui.selectable_value(&mut self.proto, p, l);
            }
            ui.separator();
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filter (Adresse, Name, Hersteller …)")
                    .desired_width(220.0),
            );
        });
        if let Some(sel) = &self.selected
            && let Some(d) = self.devices.get(sel)
        {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(proto_color(d.protocol), d.protocol);
                    ui.strong(d.name.as_deref().unwrap_or(&d.key));
                    ui.weak(format!(
                        "{} Pakete, zuerst vor {}, zuletzt vor {}",
                        d.count,
                        ago(d.first, now),
                        ago(d.last, now)
                    ));
                });
                ui.horizontal_wrapped(|ui| {
                    for (k, v) in &d.fields {
                        ui.weak(format!("{k}:"));
                        ui.label(v);
                        ui.add_space(8.0);
                    }
                });
            });
        }
        match self.sub {
            Sub::Devices => self.device_table(ui, now),
            Sub::Events => self.event_table(ui, now),
        }
    }

    fn device_table(&mut self, ui: &mut egui::Ui, now: f64) {
        const COLS: &[(&str, f32)] = &[
            ("Protokoll", 80.0),
            ("Adresse", 170.0),
            ("Name", 140.0),
            ("Art / Hersteller", 220.0),
            ("Pegel", 50.0),
            ("Max", 45.0),
            ("Kanal", 70.0),
            ("Pakete", 60.0),
            ("Zuletzt", 60.0),
            ("Inhalt", 200.0),
        ];
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        for d in self.devices.values() {
            let name = d.name.clone().unwrap_or_default();
            let vendor = d.vendor.clone().unwrap_or_else(|| d.kind.clone());
            if !self.matches(d.protocol, &[&d.key, &name, &vendor, &d.summary]) {
                continue;
            }
            let chans = d
                .channels
                .iter()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let stale = now - d.last > 60.0;
            let mut r = vec![
                Cell::text(d.protocol).fg(proto_color(d.protocol)),
                Cell::text(&d.key),
                Cell::text(name),
                Cell::text(vendor),
                rssi_cell(d.rssi),
                rssi_cell(d.rssi_max),
                Cell::text(chans),
                Cell::num(d.count.to_string(), d.count as f64),
                Cell::num(ago(d.last, now), now - d.last),
                Cell::text(&d.summary),
            ];
            if stale {
                for c in r.iter_mut().skip(1) {
                    c.fg = Some(Color32::GRAY);
                }
            }
            rows.push(r);
        }
        let sel = self.selected.clone();
        let resp = table::show(ui, "aux_dev", COLS, &mut rows, &mut self.sorts[0], |c| {
            sel.as_ref()
                .is_some_and(|(p, k)| c[0].text == *p && c[1].text == *k)
        });
        if let Some(i) = resp.clicked {
            let p = rows[i][0].text.clone();
            let k = rows[i][1].text.clone();
            let key = self
                .devices
                .keys()
                .find(|(a, b)| *a == p && *b == k)
                .cloned();
            self.selected = if self.selected == key { None } else { key };
        }
    }

    fn event_table(&mut self, ui: &mut egui::Ui, now: f64) {
        const COLS: &[(&str, f32)] = &[
            ("Zeit", 55.0),
            ("Protokoll", 80.0),
            ("Art", 140.0),
            ("Gerät", 170.0),
            ("Pegel", 50.0),
            ("Kanal", 50.0),
            ("Inhalt", 300.0),
        ];
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        for (i, e) in self.events.iter().enumerate().rev() {
            let dev = e.device.clone().unwrap_or_default();
            if !self.matches(e.protocol, &[&dev, &e.summary, &e.kind]) {
                continue;
            }
            rows.push(vec![
                Cell::num(ago(e.t, now), i as f64),
                Cell::text(e.protocol).fg(proto_color(e.protocol)),
                Cell::text(&e.kind),
                Cell::text(dev),
                rssi_cell(e.rssi),
                Cell::num(
                    e.channel.map_or(String::new(), |c| c.to_string()),
                    e.channel.unwrap_or(0) as f64,
                ),
                Cell::text(&e.summary),
            ]);
            if rows.len() >= 2000 {
                break;
            }
        }
        let resp = table::show(ui, "aux_ev", COLS, &mut rows, &mut self.sorts[1], |_| false);
        if let Some(i) = resp.clicked {
            let p = rows[i][1].text.clone();
            let k = rows[i][3].text.clone();
            self.selected = self
                .devices
                .keys()
                .find(|(a, b)| *a == p && *b == k)
                .cloned();
        }
    }
}
