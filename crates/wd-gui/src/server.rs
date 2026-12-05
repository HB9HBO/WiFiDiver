//! Server ohne Bildschirm (`wifidiver --server`): betreibt die SDR-Quelle und liefert auf demselben
//! Port die Web-Oberfläche (HTTP) und die Daten (WebSocket, siehe [`crate::proto`]).
//!
//! Aufbau: ein Kern-Thread besitzt die Quelle, rastert die Sweeps und verteilt 25 Zeilen/s an alle
//! verbundenen Oberflächen; pro Verbindung ein Thread. Ohne verbundene Oberfläche wird nicht
//! gerastert (nur die Quelle läuft weiter).
//!
//! Sicherheit: standardmässig HTTPS/WSS (selbstsigniertes Zertifikat, falls keines angegeben),
//! WebSocket nur mit Token (`?token=`), Verbindungen nur aus lokalen Netzen. Die Web-Oberfläche
//! selbst (HTML/JS/WASM) ist ohne Token abrufbar; sie enthält keine Daten.

use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wd_core::e310::E310Settings;
use wd_core::grid::nan_max;
use wd_core::hackrf::HackrfSettings;
use wd_core::uhd::UhdSettings;
use wd_core::{Band, Grid, Sweep};

use crate::proto::{self, RemoteIface, Status, ToClient, ToServer, WifiMsg};
use crate::source::{SourceKind, Sources};

pub enum Tls {
    Off,
    /// selbstsigniertes Zertifikat (wird einmalig erzeugt)
    Auto,
    Files {
        cert: PathBuf,
        key: PathBuf,
    },
}

pub struct ServerOptions {
    /// Adresse:Port zum Lauschen
    pub listen: String,
    /// Verzeichnis der Web-Oberfläche (`trunk build` → `dist`)
    pub web: PathBuf,
    pub tls: Tls,
    /// `None` = gespeichertes bzw. neu erzeugtes Token, `Some("")` = ohne Anmeldung
    pub token: Option<String>,
    /// auch Verbindungen von öffentlichen Adressen annehmen
    pub allow_public: bool,
}

impl Default for ServerOptions {
    fn default() -> Self {
        let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist");
        let web = if dev.join("index.html").is_file() {
            dev
        } else {
            data_dir().unwrap_or_default().join("web")
        };
        Self {
            listen: format!("0.0.0.0:{}", proto::DEFAULT_PORT),
            web,
            tls: Tls::Auto,
            token: None,
            allow_public: false,
        }
    }
}

/// ~/.local/share/wifidiver
pub fn data_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("wifidiver"))
}

/// Zustand, der einen Neustart des Servers übersteht
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    kind: String,
    running: bool,
    range: (f64, f64),
    e310: E310Settings,
    hackrf: HackrfSettings,
    uhd: UhdSettings,
    demo_rate: f32,
    wifi_iface: String,
    wifi_interval_s: f32,
    wifi_paused: bool,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            kind: "demo".into(),
            running: true,
            range: Band::B2g4.range_mhz(),
            e310: Default::default(),
            hackrf: Default::default(),
            uhd: Default::default(),
            demo_rate: 25.0,
            wifi_iface: String::new(),
            wifi_interval_s: 3.0,
            wifi_paused: false,
        }
    }
}

fn saved_path() -> Option<PathBuf> {
    Some(data_dir()?.join("server.json"))
}

fn load_saved() -> Saved {
    saved_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn store_saved(s: &Saved) {
    if let Some(p) = saved_path() {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(t) = serde_json::to_string_pretty(s) {
            let _ = std::fs::write(p, t);
        }
    }
}

enum Out {
    Text(String),
    Bin(Vec<u8>),
}

enum Cmd {
    Join(u64, SyncSender<Out>),
    Leave(u64),
    Msg(ToServer),
}

/// Zeilenabstand (s), wie der Wasserfall der Oberfläche
const ROW_S: f64 = 0.040;
/// Ausgehende Nachrichten je Verbindung, bevor Zeilen verworfen werden (langsames Netz)
const QUEUE: usize = 50;

/// Gemeinsame Angaben für alle Verbindungen
struct Ctx {
    web: PathBuf,
    tls: Option<Arc<rustls::ServerConfig>>,
    token: String,
}

/// Server starten; kehrt nur bei einem Fehler zurück
pub fn run(opts: ServerOptions) -> io::Result<()> {
    let dir = data_dir().unwrap_or_else(|| PathBuf::from("."));
    let token = match opts.token {
        Some(t) => t,
        None => load_or_create_token(&dir)?,
    };
    let (tls, fp) = match &opts.tls {
        Tls::Off => (None, None),
        Tls::Auto => {
            let (c, k) = crate::tls::self_signed(&dir, cert_names()).map_err(io::Error::other)?;
            let (cfg, fp) = crate::tls::server_config(&c, &k).map_err(io::Error::other)?;
            (Some(cfg), Some(fp))
        }
        Tls::Files { cert, key } => {
            let (cfg, fp) = crate::tls::server_config(cert, key).map_err(io::Error::other)?;
            (Some(cfg), Some(fp))
        }
    };
    let listener = TcpListener::bind(&opts.listen)?;
    let port = listener.local_addr()?.port();
    let scheme = if tls.is_some() { "https" } else { "http" };
    let host = local_ip().map_or("<Adresse dieses Rechners>".to_string(), |ip| ip.to_string());
    eprintln!("WifiDiver-Server lauscht auf {}", opts.listen);
    if token.is_empty() {
        eprintln!("  im Browser: {scheme}://{host}:{port}/");
        eprintln!("  ACHTUNG: ohne Anmeldung (--no-auth) – jeder im Netz kann zusehen und steuern");
    } else {
        eprintln!("  im Browser: {scheme}://{host}:{port}/?token={token}");
        eprintln!(
            "  (der Browser merkt sich das Token; gespeichert in {})",
            dir.join("server-token").display()
        );
    }
    if let Some(fp) = &fp {
        eprintln!("  Zertifikat SHA-256: {fp}");
        if matches!(opts.tls, Tls::Auto) {
            eprintln!(
                "  (selbstsigniert: der Browser warnt beim ersten Aufruf – Fingerabdruck \
                 vergleichen und Ausnahme zulassen)"
            );
        }
    } else {
        eprintln!("  ohne TLS (--no-tls): Daten und Token gehen unverschlüsselt übers Netz");
    }
    if opts.allow_public {
        eprintln!("  nimmt Verbindungen von allen Adressen an (--allow-public)");
    } else {
        eprintln!("  nur Geräte aus lokalen Netzen (--allow-public für alle)");
    }
    if !opts.web.join("index.html").is_file() {
        eprintln!(
            "  Hinweis: Web-Oberfläche fehlt in {} – einmalig: cd crates/wd-gui && trunk build \
             --release (oder --web DIR)",
            opts.web.display()
        );
    }
    let ctx = Arc::new(Ctx {
        web: opts.web,
        tls,
        token,
    });
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("wd-kern".into())
        .spawn(move || core(rx))?;
    let mut next_id = 0u64;
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let peer = stream.peer_addr().ok();
        if !opts.allow_public && !peer.is_some_and(|a| is_local(a.ip())) {
            log::debug(&format!("abgewiesen (nicht lokal): {peer:?}"));
            continue;
        }
        next_id += 1;
        let (tx, ctx, id) = (tx.clone(), ctx.clone(), next_id);
        let _ = std::thread::Builder::new()
            .name(format!("wd-verbindung-{id}"))
            .spawn(move || {
                if let Err(e) = connection(stream, tx, &ctx, id) {
                    log::debug(&format!("Verbindung {id}: {e}"));
                }
            });
    }
    Ok(())
}

fn load_or_create_token(dir: &Path) -> io::Result<String> {
    let p = dir.join("server-token");
    if let Ok(t) = std::fs::read_to_string(&p)
        && !t.trim().is_empty()
    {
        return Ok(t.trim().to_string());
    }
    std::fs::create_dir_all(dir)?;
    let t = crate::tls::random_token();
    crate::tls::write_private(&p, format!("{t}\n").as_bytes()).map_err(io::Error::other)?;
    Ok(t)
}

/// Adresse, über die dieser Rechner ins Netz geht (es wird nichts gesendet)
fn local_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    Some(s.local_addr().ok()?.ip())
}

/// Namen im selbstsignierten Zertifikat
fn cert_names() -> Vec<String> {
    let mut v = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    if let Ok(h) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        let h = h.trim();
        if !h.is_empty() {
            v.push(h.to_string());
            v.push(format!("{h}.local"));
        }
    }
    if let Some(ip) = local_ip() {
        v.push(ip.to_string());
    }
    v.dedup();
    v
}

/// Loopback, private Netze, Link-local, Carrier-NAT (z.B. Tailscale), IPv6-ULA
fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => is_local(IpAddr::V4(v4)),
            None => {
                let s0 = a.segments()[0];
                a.is_loopback() || (s0 & 0xfe00) == 0xfc00 || (s0 & 0xffc0) == 0xfe80
            }
        },
    }
}

mod log {
    pub fn debug(msg: &str) {
        if std::env::var_os("WIFIDIVER_DEBUG").is_some() {
            eprintln!("{msg}");
        }
    }
}

// ---------------------------------------------------------------- Kern

struct Core {
    src: Sources,
    saved: Saved,
    clients: Vec<(u64, SyncSender<Out>)>,
    t0: Instant,
    grid: Option<Grid>,
    tmp: Vec<f32>,
    tick_max: Vec<f32>,
    has_data: bool,
    next_row: f64,
    next_status: f64,
    /// HackRF: Neustart nach geänderten Einstellungen (verzögert, wie in der Oberfläche)
    restart_at: Option<f64>,
    wifi: WifiSide,
    /// gesendete Bytes je Oberfläche seit `rate_since` (Ausgabe mit WIFIDIVER_DEBUG)
    sent: u64,
    rate_since: f64,
}

/// WLAN am Server: Scan (solange eine Oberfläche ihn will) und Monitormodus
#[derive(Default)]
struct WifiSide {
    scanner: Option<wd_wifi::WifiScanner>,
    /// letzte Scan-Liste und Verbindung (für neu verbundene Oberflächen)
    last_aps: Option<Vec<u8>>,
    last_link: Option<Vec<u8>>,
    last_status: Option<Vec<u8>>,
    #[cfg(target_os = "linux")]
    monitor: Option<wd_wifi::monitor::Monitor>,
    mon_error: String,
    ifaces: Vec<RemoteIface>,
    /// Scanner wegen des Monitormodus angehalten
    held: bool,
    /// Zusatzempfänger (ESP32) und seine zuletzt gewünschten Einstellungen
    aux: Option<wd_aux::AuxReceiver>,
    aux_cfg: crate::devices_ui::AuxSettings,
    /// letzte Kennung des Empfängers (für neu verbundene Oberflächen)
    last_aux_info: Option<Vec<u8>>,
}

impl WifiSide {
    fn refresh_ifaces(&mut self) {
        self.ifaces = wd_wifi::interfaces()
            .into_iter()
            .map(|i| RemoteIface {
                #[cfg(target_os = "linux")]
                freqs: wd_wifi::monitor::allowed_freqs(&i.name),
                #[cfg(not(target_os = "linux"))]
                freqs: Vec::new(),
                name: i.name,
                monitor: i.monitor,
                connected: i.connected,
            })
            .collect();
    }

    fn mon_running(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.monitor.as_ref().is_some_and(|m| m.running());
        #[cfg(not(target_os = "linux"))]
        false
    }
}

fn core(rx: Receiver<Cmd>) {
    let saved = load_saved();
    let kind = match SourceKind::from_key(&saved.kind) {
        SourceKind::Server => SourceKind::Demo,
        k => k,
    };
    let mut src = Sources::new(kind);
    src.e310.settings = saved.e310.clone();
    src.hackrf.settings = saved.hackrf.clone();
    src.uhd.settings = saved.uhd.clone();
    src.demo_rate = saved.demo_rate;
    let mut c = Core {
        src,
        saved,
        clients: Vec::new(),
        t0: Instant::now(),
        grid: None,
        tmp: Vec::new(),
        tick_max: Vec::new(),
        has_data: false,
        next_row: 0.0,
        next_status: 0.0,
        restart_at: None,
        wifi: WifiSide::default(),
        sent: 0,
        rate_since: 0.0,
    };
    if c.saved.running {
        let (lo, hi) = c.saved.range;
        let now = c.now();
        c.src.start(lo, hi, now);
        eprintln!("Quelle: {}", c.src.status_text());
    }
    let mut sweeps: Vec<Sweep> = Vec::new();
    loop {
        let mut dirty = false;
        let first = match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        for m in first.into_iter().chain(rx.try_iter()) {
            dirty = true;
            c.command(m);
        }
        let now = c.now();
        if c.restart_at.is_some_and(|t| now >= t) {
            c.restart_at = None;
            if c.src.running() {
                let (lo, hi) = c.saved.range;
                c.src.start(lo, hi, now);
            }
        }
        dirty |= c.poll_wifi();
        c.src.poll(now, &mut sweeps);
        if !c.clients.is_empty() {
            c.accumulate(&sweeps);
        }
        if now >= c.next_row {
            if now - c.next_row > 1.0 {
                c.next_row = now;
            }
            c.next_row += ROW_S;
            if c.has_data
                && let Some(g) = c.grid
            {
                let row = proto::encode_row(g.lo_mhz, g.hi_mhz, &c.tick_max);
                c.broadcast(|| Out::Bin(row.clone()), false);
            }
            c.tick_max.fill(f32::NAN);
            c.has_data = false;
        }
        if now - c.rate_since >= 10.0 {
            if !c.clients.is_empty() {
                log::debug(&format!(
                    "Datenrate je Oberfläche: {:.0} kbit/s",
                    c.sent as f64 * 8.0 / 1000.0 / (now - c.rate_since)
                ));
            }
            c.sent = 0;
            c.rate_since = now;
        }
        if dirty || now >= c.next_status {
            c.next_status = now + 0.5;
            let st = c.status();
            if let Ok(t) = serde_json::to_string(&ToClient::Status(Box::new(st))) {
                c.broadcast(|| Out::Text(t.clone()), true);
            }
        }
    }
}

impl Core {
    fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    fn command(&mut self, m: Cmd) {
        let now = self.now();
        match m {
            Cmd::Join(id, tx) => {
                // letzter Stand des WLANs, damit die Tabelle nicht bis zum nächsten Scan leer ist
                let w = &self.wifi;
                for b in [&w.last_status, &w.last_aps, &w.last_link, &w.last_aux_info]
                    .into_iter()
                    .flatten()
                {
                    let _ = tx.try_send(Out::Bin(b.clone()));
                }
                if self.clients.is_empty() || self.wifi.ifaces.is_empty() {
                    self.wifi.refresh_ifaces();
                }
                self.clients.push((id, tx));
                log::debug(&format!(
                    "Oberfläche {id} verbunden ({})",
                    self.clients.len()
                ));
            }
            Cmd::Leave(id) => {
                self.clients.retain(|c| c.0 != id);
                if self.clients.is_empty() && self.wifi.scanner.take().is_some() {
                    // niemand schaut zu: Scan beenden (Monitormodus läuft weiter)
                    self.wifi.last_aps = None;
                    self.wifi.last_link = None;
                    log::debug("WLAN-Scan beendet");
                }
                if self.clients.is_empty() && self.wifi.aux.take().is_some() {
                    self.wifi.last_aux_info = None;
                    eprintln!("Zusatzempfänger beendet (keine Oberfläche verbunden)");
                }
                log::debug(&format!(
                    "Oberfläche {id} getrennt ({})",
                    self.clients.len()
                ));
            }
            Cmd::Msg(msg) => {
                match msg {
                    ToServer::Start { lo, hi } => {
                        // gleicher Bereich bei laufender Quelle (z.B. weitere Oberfläche
                        // verbindet sich): nicht neu starten
                        if !(self.src.running() && self.saved.range == (lo, hi)) {
                            self.saved.range = (lo, hi);
                            self.saved.running = true;
                            self.src.start(lo, hi, now);
                        }
                    }
                    ToServer::Stop => {
                        self.saved.running = false;
                        self.src.stop();
                    }
                    ToServer::Kind { kind } => {
                        let k = SourceKind::from_key(&kind);
                        if k != SourceKind::Server && k != self.src.kind {
                            let was = self.src.running();
                            self.src.set_kind(k);
                            self.saved.kind = k.key().into();
                            if was {
                                let (lo, hi) = self.saved.range;
                                self.src.start(lo, hi, now);
                            }
                        }
                    }
                    ToServer::E310 { s } => self.src.e310.apply(s),
                    ToServer::Hackrf { s } => {
                        if s != self.src.hackrf.settings {
                            self.src.hackrf.settings = s;
                            // hackrf_sweep hat keine Live-Steuerung → neu starten
                            self.restart_at = Some(now + 0.6);
                        }
                    }
                    ToServer::Uhd { s } => self.src.uhd.apply(s),
                    ToServer::DemoRate { rate } => self.src.demo_rate = rate.clamp(1.0, 100.0),
                    ToServer::Wifi {
                        on,
                        iface,
                        interval_s,
                        paused,
                    } => self.wifi_cmd(on, iface, interval_s, paused),
                    ToServer::MonStart {
                        iface,
                        freqs,
                        dwell_ms,
                    } => self.mon_start(&iface, &freqs, dwell_ms),
                    ToServer::MonHop { freqs, dwell_ms } => {
                        #[cfg(target_os = "linux")]
                        if let Some(m) = &self.wifi.monitor {
                            m.set_hop(&freqs, dwell_ms);
                        }
                        let _ = (freqs, dwell_ms);
                    }
                    ToServer::MonStop =>
                    {
                        #[cfg(target_os = "linux")]
                        if self.wifi.monitor.take().is_some() {
                            self.wifi.mon_error = "gestoppt".into();
                            eprintln!("Monitormodus gestoppt");
                        }
                    }
                    ToServer::Aux { on, cfg } => self.aux_cmd(on, cfg),
                }
                self.saved.e310 = self.src.e310.settings.clone();
                self.saved.hackrf = self.src.hackrf.settings.clone();
                self.saved.uhd = self.src.uhd.settings.clone();
                self.saved.demo_rate = self.src.demo_rate;
                store_saved(&self.saved);
            }
        }
    }

    fn wifi_cmd(&mut self, on: bool, iface: String, interval_s: f32, paused: bool) {
        let w = &mut self.wifi;
        let iface_changed = iface != self.saved.wifi_iface;
        self.saved.wifi_iface = iface;
        self.saved.wifi_interval_s = interval_s.clamp(1.0, 60.0);
        self.saved.wifi_paused = paused;
        if !on {
            w.scanner = None;
            return;
        }
        let pause = paused || w.held;
        // z.B. „Interfaces neu suchen“ oder neu eingesteckter Adapter
        w.refresh_ifaces();
        match &w.scanner {
            None => {
                w.scanner = Some(wd_wifi::WifiScanner::start(
                    &self.saved.wifi_iface,
                    self.saved.wifi_interval_s,
                    pause,
                ));
                log::debug("WLAN-Scan gestartet");
            }
            Some(sc) => {
                sc.set_interval(self.saved.wifi_interval_s);
                sc.set_paused(pause);
                if iface_changed {
                    w.last_aps = None;
                    sc.set_iface(&self.saved.wifi_iface);
                }
            }
        }
    }

    /// Zusatzempfänger ein/aus; bei laufendem Empfänger nur die Änderungen schicken
    fn aux_cmd(&mut self, on: bool, cfg: crate::devices_ui::AuxSettings) {
        use crate::devices_ui::DevicesUi;
        let w = &mut self.wifi;
        if !on {
            if w.aux.take().is_some() {
                w.last_aux_info = None;
                eprintln!("Zusatzempfänger gestoppt");
            }
            w.aux_cfg = cfg;
            return;
        }
        match &w.aux {
            None => {
                eprintln!("Zusatzempfänger gestartet");
                w.aux = Some(wd_aux::AuxReceiver::start(
                    &cfg.port,
                    DevicesUi::init_cmds(&cfg),
                ));
            }
            Some(rx) => {
                for c in DevicesUi::changed_cmds(&w.aux_cfg, &cfg) {
                    rx.send(c);
                }
            }
        }
        w.aux_cfg = cfg;
    }

    fn mon_start(&mut self, iface: &str, freqs: &[u32], dwell_ms: u32) {
        #[cfg(target_os = "linux")]
        {
            let w = &mut self.wifi;
            w.monitor = None;
            match wd_wifi::monitor::Monitor::start(iface, freqs, dwell_ms) {
                Ok(m) => {
                    w.monitor = Some(m);
                    w.mon_error.clear();
                    eprintln!("Monitormodus auf {iface} ({} Kanäle)", freqs.len());
                }
                Err(e) => {
                    eprintln!("Monitormodus: {e}");
                    w.mon_error = e;
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (iface, freqs, dwell_ms);
            self.wifi.mon_error = "Monitormodus gibt es nur unter Linux".into();
        }
    }

    /// Ereignisse von Scan und Monitormodus verteilen; `true` = Zustand geändert
    fn poll_wifi(&mut self) -> bool {
        let mut msgs = Vec::new();
        let mut dirty = false;
        if let Some(sc) = &self.wifi.scanner {
            use wd_wifi::WifiEvent;
            for e in sc.poll() {
                msgs.push(match e {
                    WifiEvent::Aps { iface, aps } => WifiMsg::Aps { iface, aps },
                    WifiEvent::Status(s) => WifiMsg::Status(s),
                    WifiEvent::Link(l) => WifiMsg::Link(l),
                    // Hinweis auf die Demo-Quelle passt am Server nicht
                    WifiEvent::Error(e) => WifiMsg::Error(format!(
                        "am Server: {}",
                        e.split(" (zum Testen").next().unwrap_or(&e)
                    )),
                });
            }
        }
        #[cfg(target_os = "linux")]
        if let Some(m) = &self.wifi.monitor {
            use wd_wifi::monitor::MonitorEvent;
            for e in m.poll() {
                match e {
                    MonitorEvent::Snapshot(s) => msgs.push(WifiMsg::Snapshot(s)),
                    MonitorEvent::End(r) => {
                        eprintln!("Monitormodus beendet: {r}");
                        self.wifi.mon_error = r.clone();
                        msgs.push(WifiMsg::MonEnd(r));
                    }
                }
            }
            if !m.running() {
                self.wifi.monitor = None;
                dirty = true;
            }
        }
        if let Some(rx) = &self.wifi.aux {
            let evs: Vec<proto::AuxEvent> = rx.drain().into_iter().map(Into::into).collect();
            if let Some(i) = evs
                .iter()
                .rev()
                .find(|e| matches!(e, proto::AuxEvent::Info(_)))
            {
                self.wifi.last_aux_info = Some(proto::encode_wifi(&WifiMsg::Aux(vec![i.clone()])));
            }
            if !evs.is_empty() {
                msgs.push(WifiMsg::Aux(evs));
            }
        }
        // Scan anhalten, solange der Monitormodus den Adapter belegt
        let held = self.wifi.mon_running();
        if held != self.wifi.held {
            self.wifi.held = held;
            dirty = true;
            if let Some(sc) = &self.wifi.scanner {
                sc.set_paused(self.saved.wifi_paused || held);
            }
        }
        for m in msgs {
            let b = proto::encode_wifi(&m);
            match m {
                WifiMsg::Aps { .. } | WifiMsg::Error(_) => self.wifi.last_aps = Some(b.clone()),
                WifiMsg::Link(_) => self.wifi.last_link = Some(b.clone()),
                WifiMsg::Status(_) => self.wifi.last_status = Some(b.clone()),
                _ => {}
            }
            self.broadcast(|| Out::Bin(b.clone()), true);
        }
        dirty
    }

    /// Sweeps auf das Raster des aktuellen Bereichs bringen, Maximum je Zeile
    fn accumulate(&mut self, sweeps: &[Sweep]) {
        if sweeps.is_empty() {
            return;
        }
        let g = Grid::from_range(self.src.range());
        if self.grid != Some(g) {
            self.grid = Some(g);
            self.tmp = vec![f32::NAN; g.n];
            self.tick_max = vec![f32::NAN; g.n];
        }
        for s in sweeps {
            g.resample_max(s, &mut self.tmp);
            for (m, &v) in self.tick_max.iter_mut().zip(&self.tmp) {
                *m = nan_max(*m, v);
            }
            self.has_data = true;
        }
    }

    /// An alle Oberflächen senden; volle Warteschlangen verlieren Zeilen, Zustand wird versucht
    fn broadcast(&mut self, msg: impl Fn() -> Out, important: bool) {
        if !self.clients.is_empty() {
            self.sent += match msg() {
                Out::Text(t) => t.len(),
                Out::Bin(b) => b.len(),
            } as u64;
        }
        self.clients.retain(|(_, tx)| match tx.try_send(msg()) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                if important {
                    log::debug("Warteschlange voll, Zustand verworfen");
                }
                true
            }
            Err(TrySendError::Disconnected(_)) => false,
        });
    }

    fn status(&self) -> Status {
        let s = &self.src;
        Status {
            kinds: SourceKind::all()
                .iter()
                .filter(|k| **k != SourceKind::Server)
                .map(|k| (k.key().to_string(), k.label().to_string()))
                .collect(),
            kind: s.kind.key().into(),
            running: s.running(),
            state: s.state.clone(),
            error: s.error.clone(),
            text: s.status_text(),
            device: s.device_range(),
            range: if s.running() {
                s.range()
            } else {
                self.saved.range
            },
            e310: s.e310.settings.clone(),
            hackrf: s.hackrf.settings.clone(),
            uhd: s.uhd.settings.clone(),
            demo_rate: s.demo_rate,
            clients: self.clients.len(),
            wifi_ifaces: self.wifi.ifaces.clone(),
            mon_running: self.wifi.mon_running(),
            mon_error: self.wifi.mon_error.clone(),
            aux_running: self.wifi.aux.is_some(),
        }
    }
}

// ---------------------------------------------------------------- Verbindungen

trait Stream: Read + Write + Send {
    fn tcp(&self) -> &TcpStream;
    /// vor dem Schliessen (TLS: close_notify)
    fn finish(&mut self) {}
}

impl Stream for TcpStream {
    fn tcp(&self) -> &TcpStream {
        self
    }
}

impl Stream for rustls::StreamOwned<rustls::ServerConnection, TcpStream> {
    fn tcp(&self) -> &TcpStream {
        &self.sock
    }
    fn finish(&mut self) {
        self.conn.send_close_notify();
        let _ = self.flush();
    }
}

/// Strom, dem die schon gelesenen Bytes (HTTP-Kopf) vorangestellt sind
struct Prefixed {
    head: Vec<u8>,
    pos: usize,
    inner: Box<dyn Stream>,
}

impl Read for Prefixed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.head.len() {
            let n = buf.len().min(self.head.len() - self.pos);
            buf[..n].copy_from_slice(&self.head[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        self.inner.read(buf)
    }
}

impl Write for Prefixed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// HTTP-Kopf lesen (bis zur Leerzeile)
fn read_head(s: &mut dyn Stream) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    let mut buf = [0u8; 4096];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        if head.len() > 65536 {
            return Err(io::Error::other("Kopf zu lang"));
        }
        let n = s.read(&mut buf)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "leer"));
        }
        head.extend_from_slice(&buf[..n]);
    }
    Ok(head)
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

fn token_of(path: &str) -> Option<&str> {
    path.split_once('?')?
        .1
        .split('&')
        .find_map(|kv| kv.strip_prefix("token="))
}

/// Vergleich ohne frühen Abbruch (Laufzeit verrät nicht, wie viele Zeichen stimmen)
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |x, (p, q)| x | (p ^ q)) == 0
}

fn connection(tcp: TcpStream, tx: Sender<Cmd>, ctx: &Ctx, id: u64) -> io::Result<()> {
    let _ = tcp.set_nodelay(true);
    tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut s: Box<dyn Stream> = match &ctx.tls {
        Some(cfg) => {
            // Klartext an den TLS-Port (http://…): auf https:// umleiten
            let mut b = [0u8; 1];
            if tcp.peek(&mut b)? == 1 && b[0] != 0x16 {
                return redirect(tcp);
            }
            let conn = rustls::ServerConnection::new(cfg.clone()).map_err(io::Error::other)?;
            Box::new(rustls::StreamOwned::new(conn, tcp))
        }
        None => Box::new(tcp),
    };
    let head = read_head(&mut *s)?;
    let text = String::from_utf8_lossy(&head).into_owned();
    let path = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_string();
    let upgrade = header(&text, "upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    if upgrade {
        if !path.starts_with(proto::WS_PATH) {
            return http_reply(&mut *s, "404 Not Found", "text/plain", b"unbekannter Pfad");
        }
        let ok = ctx.token.is_empty() || token_of(&path).is_some_and(|t| same(t, &ctx.token));
        let stream = Prefixed {
            head,
            pos: 0,
            inner: s,
        };
        websocket(stream, tx, id, ok)
    } else {
        http(&mut *s, &ctx.web, &path)
    }
}

/// http:// an den TLS-Port: Weiterleitung auf https://
fn redirect(mut tcp: TcpStream) -> io::Result<()> {
    let head = read_head(&mut tcp)?;
    let text = String::from_utf8_lossy(&head);
    let path = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/");
    let Some(host) = header(&text, "host") else {
        return http_reply(
            &mut tcp,
            "400 Bad Request",
            "text/plain",
            b"https verwenden",
        );
    };
    write!(
        tcp,
        "HTTP/1.1 301 Moved Permanently\r\nLocation: https://{host}{path}\r\nContent-Length: \
         0\r\nConnection: close\r\n\r\n"
    )?;
    tcp.flush()
}

fn websocket(stream: Prefixed, tx: Sender<Cmd>, id: u64, authorized: bool) -> io::Result<()> {
    use tungstenite::{Error, Message};
    let mut ws = tungstenite::accept(stream).map_err(|e| io::Error::other(e.to_string()))?;
    // kurze Lesezeit: dazwischen werden die ausgehenden Nachrichten verschickt
    ws.get_ref()
        .inner
        .tcp()
        .set_read_timeout(Some(Duration::from_millis(15)))?;
    let blocked = |e: &Error| matches!(e, Error::Io(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut));
    if !authorized {
        log::debug(&format!("Verbindung {id}: Token fehlt oder falsch"));
        let msg = ToClient::Denied {
            reason: "Anmeldung abgelehnt: Token fehlt oder ist falsch (steht beim Start des \
                     Servers in der Ausgabe)"
                .into(),
        };
        if let Ok(t) = serde_json::to_string(&msg) {
            let _ = ws.send(Message::Text(t));
        }
        let _ = ws.close(None);
        // Schliessen abwarten (höchstens 1 s)
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            match ws.read() {
                Err(e) if blocked(&e) => {}
                Err(_) => break,
                Ok(_) => {}
            }
        }
        ws.get_mut().inner.finish();
        return Ok(());
    }
    let (otx, orx) = mpsc::sync_channel::<Out>(QUEUE);
    let _ = tx.send(Cmd::Join(id, otx));
    let result = (|| -> io::Result<()> {
        loop {
            let mut wrote = false;
            loop {
                let m = match orx.try_recv() {
                    Ok(Out::Text(t)) => Message::Text(t),
                    Ok(Out::Bin(b)) => Message::Binary(b),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                };
                match ws.write(m) {
                    Ok(()) => {}
                    Err(e) if blocked(&e) => {}
                    Err(e) => return Err(io::Error::other(e.to_string())),
                }
                wrote = true;
            }
            if wrote {
                match ws.flush() {
                    Ok(()) => {}
                    Err(e) if blocked(&e) => {}
                    Err(e) => return Err(io::Error::other(e.to_string())),
                }
            }
            match ws.read() {
                Ok(Message::Text(t)) => match serde_json::from_str::<ToServer>(&t) {
                    Ok(cmd) => {
                        let _ = tx.send(Cmd::Msg(cmd));
                    }
                    Err(e) => log::debug(&format!("unbekannter Befehl {t}: {e}")),
                },
                Ok(Message::Close(_)) => return Ok(()),
                Ok(_) => {}
                Err(e) if blocked(&e) => {}
                Err(Error::ConnectionClosed | Error::AlreadyClosed) => return Ok(()),
                Err(e) => return Err(io::Error::other(e.to_string())),
            }
        }
    })();
    let _ = tx.send(Cmd::Leave(id));
    ws.get_mut().inner.finish();
    result
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript",
        "wasm" => "application/wasm",
        "css" => "text/css",
        "json" => "application/json",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

/// Datei der Web-Oberfläche ausliefern (Kopf ist schon gelesen; nur GET ohne Inhalt)
fn http(s: &mut dyn Stream, web: &Path, path: &str) -> io::Result<()> {
    let path = path.split(['?', '#']).next().unwrap_or("/");
    let rel = path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    // nur Dateien im Web-Verzeichnis bzw. darunter, ohne „..“ und versteckte Dateien
    if rel.split('/').any(|p| p == ".." || p.starts_with('.')) {
        return http_reply(s, "404 Not Found", "text/plain", b"nicht gefunden");
    }
    let file = web.join(rel);
    match std::fs::read(&file) {
        Ok(mut body) => {
            if rel == "index.html" {
                // Kennzeichen: Oberfläche verbindet sich mit diesem Server
                let html = String::from_utf8_lossy(&body).replacen(
                    "<head>",
                    "<head>\n  <meta name=\"wifidiver-server\" content=\"1\">",
                    1,
                );
                body = html.into_bytes();
            }
            http_reply(s, "200 OK", content_type(&file), &body)
        }
        Err(_) if rel == "index.html" => http_reply(
            s,
            "503 Service Unavailable",
            "text/plain; charset=utf-8",
            format!(
                "Web-Oberfläche fehlt in {}\nEinmalig: cd crates/wd-gui && trunk build --release\n",
                web.display()
            )
            .as_bytes(),
        ),
        Err(_) => http_reply(s, "404 Not Found", "text/plain", b"nicht gefunden"),
    }
}

fn http_reply(s: &mut dyn Stream, status: &str, ctype: &str, body: &[u8]) -> io::Result<()> {
    write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: \
         no-cache\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    s.write_all(body)?;
    s.flush()?;
    s.finish();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_token() {
        for (a, l) in [
            ("127.0.0.1", true),
            ("192.168.10.109", true),
            ("10.1.2.3", true),
            ("172.20.0.1", true),
            ("100.101.0.1", true),
            ("8.8.8.8", false),
            ("::1", true),
            ("fd00::1", true),
            ("fe80::1", true),
            ("2001:db8::1", false),
            ("::ffff:192.168.1.1", true),
        ] {
            assert_eq!(is_local(a.parse().unwrap()), l, "{a}");
        }
        assert_eq!(token_of("/ws?token=abc&x=1"), Some("abc"));
        assert_eq!(token_of("/ws?x=1&token=abc"), Some("abc"));
        assert_eq!(token_of("/ws"), None);
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "ab"));
        let h = "GET / HTTP/1.1\r\nHost: x:1\r\nUpgrade: websocket\r\n\r\n";
        assert_eq!(header(h, "upgrade"), Some("websocket"));
        assert_eq!(header(h, "HOST"), Some("x:1"));
    }
}
