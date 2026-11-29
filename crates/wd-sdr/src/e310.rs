//! AD9361-Gerät mit Pluto-Firmware (HamGeek E310, ANTSDR) über das Netz.
//!
//! Auf dem Gerät läuft `e310d` (helper/e310): Es sweept, rechnet die FFT und schickt pro Sweep
//! nur die Leistungswerte. Hier wird nur empfangen und umgerechnet.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wd_core::e310::{self, E310Settings, FrameParser, FrameType};

use crate::{SdrEvent, now_s};

pub const F_MIN_MHZ: f64 = 70.0;
pub const F_MAX_MHZ: f64 = 6000.0;

/// Eine laufende Verbindung; wird bei jedem Start neu angelegt. Ein alter Thread, der noch
/// verbindet, beendet sich selbst, sobald sein Kanal verworfen ist – kein Warten im GUI-Thread.
struct Session {
    stop: Arc<AtomicBool>,
    sock: Arc<Mutex<Option<TcpStream>>>,
    events: Receiver<SdrEvent>,
}

pub struct E310Source {
    pub settings: E310Settings,
    session: Option<Session>,
    range: (f64, f64),
    pub f_min_mhz: f64,
    pub f_max_mhz: f64,
}

impl E310Source {
    pub fn new(settings: E310Settings) -> Self {
        Self {
            settings,
            session: None,
            range: (0.0, 0.0),
            f_min_mhz: F_MIN_MHZ,
            f_max_mhz: F_MAX_MHZ,
        }
    }

    pub fn running(&self) -> bool {
        self.session.is_some()
    }

    /// Tatsächlich gesweepter Bereich (auf das Gerät begrenzt)
    pub fn range(&self) -> (f64, f64) {
        self.range
    }

    /// Sweep über `lo..hi` (MHz) starten; ein laufender Sweep wird beendet.
    /// Gibt den tatsächlichen Bereich zurück oder `None`, wenn das Gerät ihn nicht abdeckt.
    pub fn start(&mut self, lo: f64, hi: f64) -> Option<(f64, f64)> {
        self.stop();
        let (lo, hi) = (lo.max(self.f_min_mhz), hi.min(self.f_max_mhz));
        if hi - lo < 1.0 {
            return None;
        }
        self.range = (lo, hi);
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let sock = Arc::new(Mutex::new(None));
        let worker = Worker {
            settings: self.settings.clone(),
            lo,
            hi,
            tx,
            stop: stop.clone(),
            sock: sock.clone(),
        };
        std::thread::Builder::new()
            .name("sdr-e310".into())
            .spawn(move || worker.run())
            .expect("Thread für E310");
        self.session = Some(Session {
            stop,
            sock,
            events: rx,
        });
        Some((lo, hi))
    }

    pub fn stop(&mut self) {
        if let Some(s) = self.session.take() {
            s.stop.store(true, Ordering::Relaxed);
            if let Some(sock) = s.sock.lock().unwrap().as_ref() {
                let _ = (&*sock).write_all(b"stop\n");
                let _ = sock.shutdown(Shutdown::Both);
            }
        }
    }

    /// Live-Einstellung schicken, z.B. `gain=33`; ohne Verbindung wirkungslos
    /// (die Werte gehen beim nächsten Start mit `settings` mit).
    pub fn send_set(&self, kv: &str) {
        if let Some(s) = &self.session
            && let Some(sock) = s.sock.lock().unwrap().as_ref()
        {
            let _ = (&*sock).write_all(format!("set {kv}\n").as_bytes());
        }
    }

    /// Neue Einstellungen übernehmen; geänderte Geräteparameter gehen sofort an das Gerät.
    /// Adresse und Port wirken erst beim nächsten Start.
    pub fn apply(&mut self, new: E310Settings) {
        if let Some(cmd) = new.diff_command(&self.settings) {
            self.send_set(cmd.trim_start_matches("set "));
        }
        self.settings = new;
    }

    pub fn set_gain(&mut self, gain_db: f32) {
        self.settings.gain_db = gain_db;
        self.send_set(&format!("gain={gain_db:.0}"));
    }

    /// Alle angefallenen Ereignisse abholen. Nach `Stopped` ist die Quelle gestoppt.
    pub fn poll(&mut self) -> Vec<SdrEvent> {
        let Some(s) = &self.session else {
            return Vec::new();
        };
        let mut out: Vec<SdrEvent> = s.events.try_iter().collect();
        if out.iter().any(|e| matches!(e, SdrEvent::Stopped)) {
            self.session = None;
        }
        for e in &out {
            if let SdrEvent::Info(info) = e {
                if let Some(v) = info.get("fmin_mhz").and_then(|v| v.parse().ok()) {
                    self.f_min_mhz = v;
                }
                if let Some(v) = info.get("fmax_mhz").and_then(|v| v.parse().ok()) {
                    self.f_max_mhz = v;
                }
            }
        }
        out.shrink_to_fit();
        out
    }
}

impl Drop for E310Source {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Worker {
    settings: E310Settings,
    lo: f64,
    hi: f64,
    tx: Sender<SdrEvent>,
    stop: Arc<AtomicBool>,
    sock: Arc<Mutex<Option<TcpStream>>>,
}

impl Worker {
    fn send(&self, e: SdrEvent) -> bool {
        self.tx.send(e).is_ok()
    }

    fn run(self) {
        if let Err(msg) = self.session()
            && !self.stop.load(Ordering::Relaxed)
        {
            self.send(SdrEvent::Error(format!("E310: {msg}")));
        }
        if let Some(s) = self.sock.lock().unwrap().take() {
            let _ = (&s).write_all(b"stop\n");
            let _ = s.shutdown(Shutdown::Both);
        }
        self.send(SdrEvent::Stopped);
    }

    fn session(&self) -> Result<(), String> {
        let host = self.settings.host.trim();
        let port = self.settings.port;
        if host.is_empty() {
            return Err("keine Adresse eingestellt".into());
        }
        self.send(SdrEvent::State(format!("Verbinde mit {host}:{port} …")));
        let unreachable = |e: &dyn std::fmt::Display| {
            format!(
                "{host}:{port} nicht erreichbar ({e}) – läuft e310d auf dem Gerät? (helper/e310: make install)"
            )
        };
        let addr = (host, port)
            .to_socket_addrs()
            .map_err(|e| unreachable(&e))?
            .next()
            .ok_or_else(|| unreachable(&"Adresse unbekannt"))?;
        let mut sock = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
            .map_err(|e| unreachable(&e))?;
        if self.stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        sock.set_nodelay(true).ok();
        sock.set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|e| e.to_string())?;
        *self.sock.lock().unwrap() = Some(sock.try_clone().map_err(|e| e.to_string())?);

        let cmds = format!(
            "{}\n{}\n",
            self.settings.set_command(),
            e310::start_command(self.lo, self.hi)
        );
        sock.write_all(cmds.as_bytes())
            .map_err(|e| format!("Senden fehlgeschlagen ({e})"))?;

        let mut parser = FrameParser::default();
        let mut buf = vec![0u8; 1 << 16];
        let mut last_data = Instant::now();
        let mut waiting = true; // bis der erste passende Sweep kommt
        let mut stalled = false;
        while !self.stop.load(Ordering::Relaxed) {
            let n = match sock.read(&mut buf) {
                Ok(0) => {
                    if self.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    return Err("das Gerät hat die Verbindung beendet".into());
                }
                Ok(n) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    if !stalled && last_data.elapsed() > Duration::from_secs(5) {
                        stalled = true;
                        self.send(SdrEvent::State("Keine Daten vom E310 seit über 5 s".into()));
                    }
                    continue;
                }
                Err(e) => {
                    if self.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    return Err(format!("Verbindung unterbrochen ({e})"));
                }
            };
            last_data = Instant::now();
            for (typ, payload) in parser.feed(&buf[..n]).map_err(|e| e.to_string())? {
                let ok = match typ {
                    FrameType::Sweep => {
                        let Some((_, s)) = e310::decode_sweep(&payload, self.lo, self.hi, now_s())
                        else {
                            continue;
                        };
                        // Sweep eines früheren Bereichs verwerfen
                        if s.is_empty() || s.f0_mhz < self.lo - 1.0 || s.f_end() > self.hi + 1.0 {
                            continue;
                        }
                        if waiting || stalled {
                            waiting = false;
                            stalled = false;
                            self.send(SdrEvent::State(String::new()));
                        }
                        self.send(SdrEvent::Sweep(s))
                    }
                    FrameType::Info => self.send(SdrEvent::Info(e310::parse_info(&payload))),
                    FrameType::State => self.send(SdrEvent::State(
                        String::from_utf8_lossy(&payload).into_owned(),
                    )),
                    FrameType::Error => self.send(SdrEvent::Error(format!(
                        "E310: {}",
                        String::from_utf8_lossy(&payload)
                    ))),
                    FrameType::Unknown(_) => true,
                };
                if !ok {
                    return Ok(()); // Empfänger verworfen (neuer Start)
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::net::TcpListener;
    use wd_core::e310::{encode_sweep, frame};

    /// Nimmt eine Verbindung an, protokolliert die Befehlszeilen und schickt Sweeps.
    fn fake_server() -> (u16, std::thread::JoinHandle<Vec<String>>) {
        let ls = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = ls.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (mut c, _) = ls.accept().unwrap();
            c.write_all(&frame(FrameType::Info, b"fmin_mhz=70\nfmax_mhz=6000\n"))
                .unwrap();
            let mut r = std::io::BufReader::new(c.try_clone().unwrap());
            let mut lines = Vec::new();
            let mut line = String::new();
            while r.read_line(&mut line).unwrap_or(0) > 0 {
                let l = line.trim_end().to_string();
                line.clear();
                if l.starts_with("start") {
                    // Sweep eines anderen Bereichs (darf nicht ankommen), dann zwei passende
                    c.write_all(&frame(
                        FrameType::Sweep,
                        &encode_sweep(0, 5150e6, 1e6, &[-50.0; 10], 0.0, 50.0),
                    ))
                    .unwrap();
                    for k in 0..2 {
                        let v = vec![-80.0 + k as f32; 100];
                        c.write_all(&frame(
                            FrameType::Sweep,
                            &encode_sweep(k, 2400.5e6, 1e6, &v, 0.03, 50.0),
                        ))
                        .unwrap();
                    }
                    c.write_all(&frame(FrameType::Error, b"Testfehler"))
                        .unwrap();
                }
                let stop = l == "stop";
                lines.push(l);
                if stop {
                    break;
                }
            }
            lines
        });
        (port, h)
    }

    fn collect(src: &mut E310Source, want_sweeps: usize, secs: f64) -> Vec<SdrEvent> {
        let t = Instant::now();
        let mut ev = Vec::new();
        while t.elapsed().as_secs_f64() < secs {
            ev.extend(src.poll());
            if ev
                .iter()
                .filter(|e| matches!(e, SdrEvent::Sweep(_)))
                .count()
                >= want_sweeps
                || ev.iter().any(|e| matches!(e, SdrEvent::Stopped))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        ev
    }

    #[test]
    fn roundtrip_with_fake_server() {
        let (port, srv) = fake_server();
        let mut src = E310Source::new(E310Settings {
            host: "127.0.0.1".into(),
            port,
            ..Default::default()
        });
        assert_eq!(src.start(2400.0, 2500.0), Some((2400.0, 2500.0)));
        let mut ev = collect(&mut src, 2, 3.0);
        src.set_gain(33.0);
        std::thread::sleep(Duration::from_millis(200));
        ev.extend(src.poll());
        src.stop();
        let lines = srv.join().unwrap();

        let sweeps: Vec<_> = ev
            .iter()
            .filter_map(|e| {
                if let SdrEvent::Sweep(s) = e {
                    Some(s)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(sweeps.len(), 2, "5-GHz-Sweep muss verworfen werden");
        assert_eq!(sweeps[0].len(), 100);
        assert!((sweeps[0].f0_mhz - 2400.5).abs() < 1e-9);
        assert!((sweeps[1].power_db[0] + 79.0).abs() < 1e-4);
        assert!(
            ev.iter()
                .any(|e| matches!(e, SdrEvent::Error(m) if m == "E310: Testfehler"))
        );
        assert!(
            ev.iter()
                .any(|e| matches!(e, SdrEvent::Info(i) if i["fmax_mhz"] == "6000"))
        );

        let set = lines.iter().find(|l| l.starts_with("set ")).unwrap();
        for kv in [
            "rate=30.72",
            "fft=1024",
            "avg=16",
            "gain=50",
            "settle=100",
            "max_bins=4096",
        ] {
            assert!(set.split(' ').any(|w| w == kv), "{kv} fehlt in {set}");
        }
        assert!(lines.contains(&"start 2400.000000 2500.000000".to_string()));
        assert!(lines.contains(&"set gain=33".to_string()));
        assert_eq!(lines.last().unwrap(), "stop");
    }

    #[test]
    fn unreachable() {
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        }; // Port sicher geschlossen
        let mut src = E310Source::new(E310Settings {
            host: "127.0.0.1".into(),
            port,
            ..Default::default()
        });
        src.start(2400.0, 2500.0);
        let ev = collect(&mut src, 1, 5.0);
        assert!(
            ev.iter()
                .any(|e| matches!(e, SdrEvent::Error(m) if m.contains("nicht erreichbar"))),
            "{ev:?}"
        );
        assert!(ev.iter().any(|e| matches!(e, SdrEvent::Stopped)));
        assert!(!src.running());
    }

    #[test]
    fn range_clamped_to_device() {
        let mut src = E310Source::new(E310Settings {
            host: "127.0.0.1".into(),
            port: 1,
            ..Default::default()
        });
        assert_eq!(src.start(5925.0, 7125.0), Some((5925.0, 6000.0)));
        src.stop();
        assert_eq!(src.start(6100.0, 7125.0), None);
    }
}
