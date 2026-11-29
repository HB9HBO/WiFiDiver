//! Datenquellen der Oberfläche: Demo (überall, auch im Browser) und E310 (nativ).

use std::collections::VecDeque;

use wd_core::{Sweep, demo::DemoSdr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Demo,
    #[cfg(not(target_arch = "wasm32"))]
    E310,
}

impl SourceKind {
    pub fn all() -> &'static [SourceKind] {
        #[cfg(not(target_arch = "wasm32"))]
        return &[SourceKind::Demo, SourceKind::E310];
        #[cfg(target_arch = "wasm32")]
        return &[SourceKind::Demo];
    }

    /// Schlüssel für die gespeicherten Einstellungen
    pub fn key(self) -> &'static str {
        match self {
            SourceKind::Demo => "demo",
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::E310 => "e310",
        }
    }

    /// Unbekannt oder auf dieser Plattform nicht verfügbar → Demo
    pub fn from_key(key: &str) -> Self {
        Self::all()
            .iter()
            .copied()
            .find(|k| k.key() == key)
            .unwrap_or(SourceKind::Demo)
    }

    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Demo => "Demo",
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::E310 => "E310 (Netz)",
        }
    }
}

pub struct Sources {
    pub kind: SourceKind,
    running: bool,
    range: (f64, f64),
    pub demo: DemoSdr,
    pub demo_rate: f32,
    next_demo: f64,
    #[cfg(not(target_arch = "wasm32"))]
    pub e310: wd_sdr::e310::E310Source,
    /// Zustand (Verbinden …) bzw. letzter Fehler
    pub state: String,
    pub error: String,
    sweep_times: VecDeque<f64>,
    pub last_bins: usize,
}

impl Sources {
    pub fn new(kind: SourceKind) -> Self {
        Self {
            kind,
            running: false,
            range: (0.0, 0.0),
            demo: DemoSdr::default(),
            demo_rate: 25.0,
            next_demo: 0.0,
            #[cfg(not(target_arch = "wasm32"))]
            e310: wd_sdr::e310::E310Source::new(Default::default()),
            state: String::new(),
            error: String::new(),
            sweep_times: VecDeque::new(),
            last_bins: 0,
        }
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn range(&self) -> (f64, f64) {
        self.range
    }

    /// Quelle für den Bereich `lo..hi` (MHz) starten bzw. neu starten.
    pub fn start(&mut self, lo: f64, hi: f64, now: f64) {
        self.stop();
        self.error.clear();
        self.state.clear();
        self.sweep_times.clear();
        match self.kind {
            SourceKind::Demo => {
                self.range = (lo, hi);
                self.next_demo = now;
                self.running = true;
            }
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::E310 => match self.e310.start(lo, hi) {
                Some(r) => {
                    self.range = r;
                    self.running = true;
                }
                None => {
                    self.error = format!(
                        "E310: Bereich {lo:.0}–{hi:.0} MHz nicht abgedeckt (Gerät: {:.0}–{:.0} MHz)",
                        self.e310.f_min_mhz, self.e310.f_max_mhz
                    );
                }
            },
        }
    }

    pub fn stop(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.e310.stop();
        self.running = false;
        self.state.clear();
    }

    pub fn set_kind(&mut self, kind: SourceKind) {
        if kind != self.kind {
            self.stop();
            self.error.clear();
            self.kind = kind;
        }
    }

    /// Neue Sweeps abholen (`now` = Zeit der Oberfläche in s).
    pub fn poll(&mut self, now: f64, out: &mut Vec<Sweep>) {
        out.clear();
        if !self.running {
            return;
        }
        match self.kind {
            SourceKind::Demo => {
                let dt = 1.0 / self.demo_rate.max(1.0) as f64;
                if now - self.next_demo > 1.0 {
                    self.next_demo = now; // nach einer Pause nicht nachholen
                }
                while self.next_demo <= now {
                    out.push(self.demo.sweep(self.range.0, self.range.1, self.next_demo));
                    self.next_demo += dt;
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::E310 => {
                use wd_sdr::SdrEvent;
                for e in self.e310.poll() {
                    match e {
                        SdrEvent::Sweep(s) => out.push(s),
                        SdrEvent::State(s) => self.state = s,
                        SdrEvent::Error(e) => self.error = e,
                        SdrEvent::Info(_) => {}
                        SdrEvent::Stopped => {
                            self.running = false;
                            self.state.clear();
                        }
                    }
                }
            }
        }
        for s in out.iter() {
            self.sweep_times.push_back(now);
            self.last_bins = s.len();
        }
        while self.sweep_times.front().is_some_and(|&t| t < now - 2.0) {
            self.sweep_times.pop_front();
        }
    }

    /// Sweeps pro Sekunde (Mittel über 2 s)
    pub fn rate(&self) -> f64 {
        self.sweep_times.len() as f64 / 2.0
    }

    /// Text für die Statuszeile
    pub fn status_text(&self) -> String {
        let name = match self.kind {
            SourceKind::Demo => "Demo".to_string(),
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::E310 => format!("E310 {}", self.e310.settings.host),
        };
        if !self.running {
            return format!("{name}: gestoppt");
        }
        if !self.state.is_empty() {
            return format!("{name}: {}", self.state);
        }
        format!(
            "{name}: {:.1} Sweeps/s, {} Werte, {:.0}–{:.0} MHz",
            self.rate(),
            self.last_bins,
            self.range.0,
            self.range.1
        )
    }
}
