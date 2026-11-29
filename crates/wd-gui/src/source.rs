//! Datenquellen der Oberfläche: Demo (überall, auch im Browser), E310, HackRF und UHD (nativ).

use std::collections::VecDeque;

use wd_core::{Sweep, demo::DemoSdr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Demo,
    #[cfg(not(target_arch = "wasm32"))]
    E310,
    #[cfg(not(target_arch = "wasm32"))]
    HackRf,
    #[cfg(not(target_arch = "wasm32"))]
    Uhd,
}

impl SourceKind {
    pub fn all() -> &'static [SourceKind] {
        #[cfg(not(target_arch = "wasm32"))]
        return &[
            SourceKind::Demo,
            SourceKind::HackRf,
            SourceKind::Uhd,
            SourceKind::E310,
        ];
        #[cfg(target_arch = "wasm32")]
        return &[SourceKind::Demo];
    }

    /// Schlüssel für die gespeicherten Einstellungen und `--source`
    pub fn key(self) -> &'static str {
        match self {
            SourceKind::Demo => "demo",
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::E310 => "e310",
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::HackRf => "hackrf",
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::Uhd => "uhd",
        }
    }

    /// Unbekannt oder auf dieser Plattform nicht verfügbar → Demo
    pub fn from_key(key: &str) -> Self {
        let key = key.to_ascii_lowercase();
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
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::HackRf => "HackRF One",
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::Uhd => "USRP (UHD)",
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
    #[cfg(not(target_arch = "wasm32"))]
    pub hackrf: wd_sdr::hackrf::HackrfSource,
    #[cfg(not(target_arch = "wasm32"))]
    pub uhd: wd_sdr::uhd::UhdSource,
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
            #[cfg(not(target_arch = "wasm32"))]
            hackrf: wd_sdr::hackrf::HackrfSource::new(Default::default()),
            #[cfg(not(target_arch = "wasm32"))]
            uhd: wd_sdr::uhd::UhdSource::new(Default::default()),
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
        let started = match self.kind {
            SourceKind::Demo => {
                self.next_demo = now;
                Some((lo, hi))
            }
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::E310 => self.e310.start(lo, hi),
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::HackRf => self.hackrf.start(lo, hi),
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::Uhd => self.uhd.start(lo, hi),
        };
        match started {
            Some(r) => {
                self.range = r;
                self.running = true;
            }
            None => {
                let (a, b) = self.device_range();
                self.error = format!(
                    "{}: Bereich {lo:.0}–{hi:.0} MHz nicht abgedeckt (Gerät: {a:.0}–{b:.0} MHz)",
                    self.kind.label()
                );
            }
        }
    }

    /// Frequenzbereich des aktuellen Geräts (MHz)
    pub fn device_range(&self) -> (f64, f64) {
        match self.kind {
            SourceKind::Demo => (1.0, 7250.0),
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::E310 => (self.e310.f_min_mhz, self.e310.f_max_mhz),
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::HackRf => (wd_core::hackrf::F_MIN_MHZ, wd_core::hackrf::F_MAX_MHZ),
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::Uhd => (self.uhd.f_min_mhz, self.uhd.f_max_mhz),
        }
    }

    pub fn stop(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.e310.stop();
            self.hackrf.stop();
            self.uhd.stop();
        }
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
        #[cfg(not(target_arch = "wasm32"))]
        let events = match self.kind {
            SourceKind::Demo => Vec::new(),
            SourceKind::E310 => self.e310.poll(),
            SourceKind::HackRf => self.hackrf.poll(),
            SourceKind::Uhd => self.uhd.poll(),
        };
        if self.kind == SourceKind::Demo {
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
        for e in events {
            use wd_sdr::SdrEvent;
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
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::E310 => format!("E310 {}", self.e310.settings.host),
            k => k.label().to_string(),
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
