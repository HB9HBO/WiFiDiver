//! HackRF One über `hackrf_sweep` (Paket „hackrf“, unter macOS z.B. über Homebrew).
//!
//! `hackrf_sweep` beendet sich bei USB-Übertragungsfehlern („streaming stopped (-1003)“) mit
//! Exit-Code 0, z.B. wenn ein anderes Gerät am selben USB-Hub (WLAN-Stick beim Scannen) stört.
//! Manchmal läuft es auch weiter, ohne Daten zu liefern. Beides wird erkannt und das Programm
//! neu gestartet.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wd_core::hackrf::{F_MAX_MHZ, F_MIN_MHZ, HackrfSettings, SweepParser};

use crate::{SdrEvent, now_s};

const PROGRAM: &str = "hackrf_sweep";

/// `hackrf_sweep` im Suchpfad, sonst an den üblichen Orten von Homebrew/MacPorts (eine App aus
/// dem Finder hat diese nicht im Suchpfad)
fn program() -> std::path::PathBuf {
    let in_path = std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(PROGRAM).is_file()));
    if !in_path {
        for d in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"] {
            let p = std::path::Path::new(d).join(PROGRAM);
            if p.is_file() {
                return p;
            }
        }
    }
    PROGRAM.into()
}
/// so lange ohne Daten → neu starten
const STALL: Duration = Duration::from_secs(3);
/// Anlaufzeit des Geräts
const GRACE: Duration = Duration::from_secs(3);
const MAX_FAILS: u32 = 5;

struct Session {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    events: Receiver<SdrEvent>,
}

pub struct HackrfSource {
    pub settings: HackrfSettings,
    session: Option<Session>,
    range: (f64, f64),
}

impl HackrfSource {
    pub fn new(settings: HackrfSettings) -> Self {
        Self {
            settings,
            session: None,
            range: (0.0, 0.0),
        }
    }

    pub fn running(&self) -> bool {
        self.session.is_some()
    }

    pub fn range(&self) -> (f64, f64) {
        self.range
    }

    /// Sweep starten; gibt den tatsächlichen Bereich zurück oder `None`, wenn er außerhalb liegt.
    /// Änderungen an `settings` wirken erst beim nächsten Start (hackrf_sweep hat keine Live-Steuerung).
    pub fn start(&mut self, lo: f64, hi: f64) -> Option<(f64, f64)> {
        self.stop();
        let (lo, hi) = (lo.max(F_MIN_MHZ), hi.min(F_MAX_MHZ));
        if hi - lo < 1.0 {
            return None;
        }
        self.range = (lo, hi);
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(None));
        let w = Worker {
            args: self.settings.args(lo, hi),
            range: (lo, hi),
            tx,
            stop: stop.clone(),
            child: child.clone(),
        };
        std::thread::Builder::new()
            .name("sdr-hackrf".into())
            .spawn(move || w.run())
            .expect("Thread für HackRF");
        self.session = Some(Session {
            stop,
            child,
            events: rx,
        });
        Some((lo, hi))
    }

    pub fn stop(&mut self) {
        if let Some(s) = self.session.take() {
            s.stop.store(true, Ordering::Relaxed);
            if let Some(c) = s.child.lock().unwrap().as_mut() {
                let _ = c.kill();
            }
        }
    }

    pub fn poll(&mut self) -> Vec<SdrEvent> {
        let Some(s) = &self.session else {
            return Vec::new();
        };
        let out: Vec<SdrEvent> = s.events.try_iter().collect();
        if out.iter().any(|e| matches!(e, SdrEvent::Stopped)) {
            self.session = None;
        }
        out
    }
}

impl Drop for HackrfSource {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Worker {
    args: Vec<String>,
    range: (f64, f64),
    tx: Sender<SdrEvent>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

/// Ergebnis eines Laufs von hackrf_sweep
struct RunResult {
    sweeps: u64,
    stalled: bool,
    stderr: Vec<String>,
    exit: String,
}

impl Worker {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn run(self) {
        self.tx
            .send(SdrEvent::State("Starte hackrf_sweep …".into()))
            .ok();
        let mut restarts = 0u32;
        let mut fails = 0u32;
        while !self.stopped() {
            let r = match self.run_once() {
                Ok(r) => r,
                Err(msg) => {
                    self.tx.send(SdrEvent::Error(format!("HackRF: {msg}"))).ok();
                    break;
                }
            };
            if self.stopped() {
                break;
            }
            let err = r
                .stderr
                .iter()
                .rev()
                .find(|l| l.contains("-100") || l.contains("rror") || l.contains("not found"));
            let reason = if r.stalled {
                "keine Daten".to_string()
            } else if err.is_some_and(|l| l.contains("streaming stopped")) {
                "USB-Übertragung abgebrochen".to_string()
            } else {
                err.cloned().unwrap_or(r.exit)
            };
            fails = if r.sweeps > 0 { 0 } else { fails + 1 };
            if fails >= MAX_FAILS {
                self.tx
                    .send(SdrEvent::Error(format!(
                        "HackRF: hackrf_sweep liefert keine Daten: {reason}"
                    )))
                    .ok();
                break;
            }
            restarts += 1;
            let msg = format!("hackrf_sweep neu gestartet ({restarts}×, zuletzt: {reason})");
            if self.tx.send(SdrEvent::State(msg)).is_err() {
                break;
            }
            let until = Instant::now() + Duration::from_millis(500 * (1 + fails as u64));
            while Instant::now() < until && !self.stopped() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        self.tx.send(SdrEvent::Stopped).ok();
    }

    fn run_once(&self) -> Result<RunResult, String> {
        let mut child = Command::new(program())
            .args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    format!(
                        "{PROGRAM} nicht gefunden (Paket „hackrf“ installieren, macOS: brew install hackrf)"
                    )
                }
                _ => format!("{PROGRAM} lässt sich nicht starten ({e})"),
            })?;
        let mut stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");
        *self.child.lock().unwrap() = Some(child);

        // stderr mitlesen (letzte Zeilen für Fehlermeldungen)
        let tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
        let t2 = tail.clone();
        let err_thread = std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let mut t = t2.lock().unwrap();
                if t.len() >= 20 {
                    t.pop_front();
                }
                t.push_back(line.trim().to_string());
            }
        });

        // Wächter: beendet hackrf_sweep bei Stopp oder wenn keine Daten mehr kommen
        let t0 = Instant::now();
        let last_ms = Arc::new(AtomicU64::new(GRACE.as_millis() as u64));
        let stalled = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let watchdog = {
            let (last_ms, stalled, done, stop, child) = (
                last_ms.clone(),
                stalled.clone(),
                done.clone(),
                self.stop.clone(),
                self.child.clone(),
            );
            std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100));
                    let quiet = t0.elapsed().as_millis() as u64
                        > last_ms.load(Ordering::Relaxed) + STALL.as_millis() as u64;
                    if stop.load(Ordering::Relaxed) || quiet {
                        if quiet && !stop.load(Ordering::Relaxed) {
                            stalled.store(true, Ordering::Relaxed);
                        }
                        if let Some(c) = child.lock().unwrap().as_mut() {
                            let _ = c.kill();
                        }
                        return;
                    }
                }
            })
        };

        let mut parser = SweepParser::default();
        let mut buf = vec![0u8; 1 << 18];
        let mut sweeps = 0u64;
        let mut last_sweep = Instant::now();
        let mut format_error = None;
        loop {
            let n = match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            last_ms.store(t0.elapsed().as_millis() as u64, Ordering::Relaxed);
            match parser.feed(&buf[..n], self.range, now_s()) {
                Ok(list) => {
                    for mut s in list {
                        s.duration = last_sweep.elapsed().as_secs_f32();
                        last_sweep = Instant::now();
                        if sweeps == 0 {
                            self.tx.send(SdrEvent::State(String::new())).ok();
                        }
                        sweeps += 1;
                        if self.tx.send(SdrEvent::Sweep(s)).is_err() {
                            self.stop.store(true, Ordering::Relaxed); // Empfänger verworfen
                        }
                    }
                }
                Err(e) => {
                    format_error = Some(e.to_string());
                    break;
                }
            }
            if self.stopped() {
                break;
            }
        }

        done.store(true, Ordering::Relaxed);
        let exit = {
            let mut slot = self.child.lock().unwrap();
            let mut exit = String::from("beendet");
            if let Some(mut c) = slot.take() {
                let _ = c.kill();
                if let Ok(st) = c.wait() {
                    exit = format!("beendet ({st})");
                }
            }
            exit
        };
        let _ = watchdog.join();
        let _ = err_thread.join();
        let mut stderr: Vec<String> = tail.lock().unwrap().iter().cloned().collect();
        if let Some(e) = format_error {
            stderr.push(e);
        }
        Ok(RunResult {
            sweeps,
            stalled: stalled.load(Ordering::Relaxed),
            stderr,
            exit,
        })
    }
}
