//! Server ohne Bildschirm (`wifidiver --server`): betreibt die SDR-Quelle und liefert auf demselben
//! Port die Web-Oberfläche (HTTP) und die Daten (WebSocket, siehe [`crate::proto`]).
//!
//! Aufbau: ein Kern-Thread besitzt die Quelle, rastert die Sweeps und verteilt 25 Zeilen/s an alle
//! verbundenen Oberflächen; pro Verbindung ein Thread. Ohne verbundene Oberfläche wird nicht
//! gerastert (nur die Quelle läuft weiter).

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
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

pub struct ServerOptions {
    /// Adresse:Port zum Lauschen
    pub listen: String,
    /// Verzeichnis der Web-Oberfläche (`trunk build` → `dist`)
    pub web: PathBuf,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            listen: format!("0.0.0.0:{}", proto::DEFAULT_PORT),
            web: Path::new(env!("CARGO_MANIFEST_DIR")).join("dist"),
        }
    }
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
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("wifidiver").join("server.json"))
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

/// Server starten; kehrt nur bei einem Fehler zurück
pub fn run(opts: ServerOptions) -> io::Result<()> {
    let listener = TcpListener::bind(&opts.listen)?;
    let port = listener.local_addr()?.port();
    eprintln!("WifiDiver-Server lauscht auf {}", opts.listen);
    eprintln!("  im Browser: http://<Adresse dieses Rechners>:{port}/");
    if !opts.web.join("index.html").is_file() {
        eprintln!(
            "  Hinweis: Web-Oberfläche fehlt in {} – einmalig: cd crates/wd-gui && trunk build \
             --release (oder --web DIR)",
            opts.web.display()
        );
    }
    eprintln!("  ACHTUNG: noch ohne Anmeldung – nur in vertrauenswürdigen Netzen betreiben");
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("wd-kern".into())
        .spawn(move || core(rx))?;
    let mut next_id = 0u64;
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        next_id += 1;
        let (tx, web, id) = (tx.clone(), opts.web.clone(), next_id);
        let _ = std::thread::Builder::new()
            .name(format!("wd-verbindung-{id}"))
            .spawn(move || {
                if let Err(e) = connection(stream, tx, &web, id) {
                    log::debug(&format!("Verbindung {id}: {e}"));
                }
            });
    }
    Ok(())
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
                for b in [&w.last_status, &w.last_aps, &w.last_link]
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
        }
    }
}

// ---------------------------------------------------------------- Verbindungen

/// Kopf der HTTP-Anfrage lesen, ohne ihn zu verbrauchen (für den WebSocket-Handshake)
fn peek_head(stream: &TcpStream) -> io::Result<String> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buf = vec![0u8; 8192];
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let n = stream.peek(&mut buf)?;
        let head = &buf[..n];
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "leer"));
        }
        if head.windows(4).any(|w| w == b"\r\n\r\n") || n == buf.len() || Instant::now() > until {
            return Ok(String::from_utf8_lossy(head).into_owned());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn connection(stream: TcpStream, tx: Sender<Cmd>, web: &Path, id: u64) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let head = peek_head(&stream)?;
    let lower = head.to_ascii_lowercase();
    let path = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_string();
    if lower.contains("upgrade: websocket") {
        if !path.starts_with(proto::WS_PATH) {
            return http_reply(stream, "404 Not Found", "text/plain", b"unbekannter Pfad");
        }
        websocket(stream, tx, id)
    } else {
        http(stream, web, &path)
    }
}

fn websocket(stream: TcpStream, tx: Sender<Cmd>, id: u64) -> io::Result<()> {
    use tungstenite::{Error, Message};
    stream.set_read_timeout(None)?;
    let mut ws = tungstenite::accept(stream).map_err(|e| io::Error::other(e.to_string()))?;
    // kurze Lesezeit: dazwischen werden die ausgehenden Nachrichten verschickt
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(15)))?;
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
                ws.write(m).map_err(|e| io::Error::other(e.to_string()))?;
                wrote = true;
            }
            if wrote {
                ws.flush().map_err(|e| io::Error::other(e.to_string()))?;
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
                Err(Error::Io(e))
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(Error::ConnectionClosed | Error::AlreadyClosed) => return Ok(()),
                Err(e) => return Err(io::Error::other(e.to_string())),
            }
        }
    })();
    let _ = tx.send(Cmd::Leave(id));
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

fn http(mut stream: TcpStream, web: &Path, path: &str) -> io::Result<()> {
    // Anfrage verbrauchen (nur GET ohne Inhalt)
    let mut buf = [0u8; 8192];
    let mut head = Vec::new();
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 65536 {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    let path = path.split(['?', '#']).next().unwrap_or("/");
    let rel = path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    // nur Dateien direkt im Web-Verzeichnis bzw. darunter, ohne „..“
    if rel.split('/').any(|p| p == ".." || p.starts_with('.')) {
        return http_reply(stream, "404 Not Found", "text/plain", b"nicht gefunden");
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
            http_reply(stream, "200 OK", content_type(&file), &body)
        }
        Err(_) if rel == "index.html" => http_reply(
            stream,
            "503 Service Unavailable",
            "text/plain; charset=utf-8",
            format!(
                "Web-Oberfläche fehlt in {}\nEinmalig: cd crates/wd-gui && trunk build --release\n",
                web.display()
            )
            .as_bytes(),
        ),
        Err(_) => http_reply(stream, "404 Not Found", "text/plain", b"nicht gefunden"),
    }
}

fn http_reply(mut stream: TcpStream, status: &str, ctype: &str, body: &[u8]) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: \
         no-cache\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}
