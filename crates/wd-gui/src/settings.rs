//! Gespeicherte Einstellungen (nativ: `~/.local/share/wifidiver/app.ron`, Browser: localStorage).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use wd_core::{Band, e310::E310Settings, hackrf::HackrfSettings, uhd::UhdSettings};

use crate::wifi::WifiSettings;

/// Abfall der Live-Kurve: ab diesem Wert (dB/s) sofort, d.h. ohne Nachleuchten
pub const DECAY_INSTANT: f32 = 100.0;
/// langsamster einstellbarer Abfall in dB/s
pub const DECAY_MIN: f32 = 1.0;

/// Pegelbereiche einer Darstellung (je Band gespeichert)
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Levels {
    pub wf_lo: f32,
    pub wf_hi: f32,
    pub sp_lo: f32,
    pub sp_hi: f32,
}

impl Default for Levels {
    fn default() -> Self {
        Self {
            wf_lo: -100.0,
            wf_hi: -40.0,
            sp_lo: -105.0,
            sp_hi: -25.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// "demo", "hackrf", "uhd" oder "e310"
    pub source: String,
    /// Quelle lief beim Beenden → beim nächsten Start wieder starten
    pub running: bool,
    pub band: Band,
    pub fps: u32,
    pub show_waterfall: bool,
    pub show_avg: bool,
    pub show_peak: bool,
    pub fill: bool,
    pub fill_alpha: f32,
    /// Pegel nach jedem Start automatisch setzen
    pub auto_levels: bool,
    /// je Band (Schlüssel: Band-Bezeichnung)
    pub levels: BTreeMap<String, Levels>,
    /// Sweep-Bereich je Band in MHz (fehlt = ganzes Band)
    pub ranges: BTreeMap<String, (f64, f64)>,
    pub side_panel: bool,
    pub show_live: bool,
    /// Abfall der Live-Kurve in dB/s (≥ `DECAY_INSTANT` = sofort)
    pub live_decay: f32,
    /// Spektrum als Dichte (Häufigkeit der Pegel, ähnlich Ekahau) statt als Kurve
    pub density: bool,
    /// Nachleuchtzeit der Dichte in Sekunden
    pub density_persist: f32,
    /// Kurvenfarben (RGB)
    pub color_live: [u8; 3],
    pub color_peak: [u8; 3],
    pub color_avg: [u8; 3],
    /// Farbskala des Wasserfalls (Schlüssel aus `waterfall::COLORMAPS`)
    pub colormap: String,
    /// Pegel-Offset je Quelle in dB (grobe Kalibrierung auf dBm)
    pub offsets: BTreeMap<String, f32>,
    /// Anteil des Spektrums an der Höhe von Spektrum + Wasserfall
    pub spec_frac: f32,
    /// Zeilen im Wasserfall (Verlauf: Zeilen × 40 ms)
    pub wf_rows: usize,
    pub demo_rate: f32,
    pub e310: E310Settings,
    pub hackrf: HackrfSettings,
    pub uhd: UhdSettings,
    pub wifi: WifiSettings,
    /// Skalierung der Oberfläche (1.0 = 100 %)
    pub ui_scale: f32,
    /// Höhe der AP-Tabelle (Pixel)
    pub table_height: f32,
    /// automatische Signalerkennung
    pub detect: bool,
    /// Schwelle über dem Rauschboden (dB)
    pub detect_thr: f32,
    /// erkannte Bursts im Wasserfall markieren
    pub detect_marks: bool,
    /// auch WLAN markieren
    pub detect_marks_wlan: bool,
    /// eingeblendete Funkdienste (Schlüssel aus `wd_core::overlays`)
    pub overlays: std::collections::BTreeSet<String>,
    /// Adresse des WifiDiver-Servers (Quelle „Server“), z.B. 192.168.1.5:8090
    pub server_addr: String,
    /// Zugangs-Token des Servers
    pub server_token: String,
    /// nativ: SHA-256 des Server-Zertifikats (beim ersten Verbinden gemerkt)
    pub server_pin: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            source: "demo".into(),
            running: true,
            band: Band::B2g4,
            fps: 25,
            show_waterfall: true,
            show_avg: true,
            show_peak: true,
            fill: true,
            fill_alpha: 0.30,
            auto_levels: true,
            levels: BTreeMap::new(),
            ranges: BTreeMap::new(),
            side_panel: true,
            show_live: true,
            live_decay: DECAY_INSTANT,
            density: false,
            density_persist: 5.0,
            color_live: rgb(crate::spectrum::LIVE),
            color_peak: rgb(crate::spectrum::PEAK),
            color_avg: rgb(crate::spectrum::AVG),
            wf_rows: 512,
            colormap: "classic".into(),
            offsets: BTreeMap::new(),
            spec_frac: 0.42,
            demo_rate: 25.0,
            e310: E310Settings::default(),
            hackrf: HackrfSettings::default(),
            uhd: UhdSettings::default(),
            wifi: WifiSettings::default(),
            table_height: 230.0,
            ui_scale: 1.0,
            detect: true,
            detect_thr: 10.0,
            detect_marks: true,
            detect_marks_wlan: false,
            server_addr: String::new(),
            server_token: String::new(),
            server_pin: String::new(),
            overlays: wd_core::overlays::DEFAULT_ON
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

pub fn rgb(c: eframe::egui::Color32) -> [u8; 3] {
    [c.r(), c.g(), c.b()]
}

impl Settings {
    /// Pegel-Offset einer Quelle; ohne Eintrag ein grober Standardwert (wie in der Python-Version)
    pub fn offset_for(&self, source: &str) -> f32 {
        self.offsets.get(source).copied().unwrap_or(match source {
            "hackrf" => -30.0,
            "uhd" => -20.0,
            _ => 0.0,
        })
    }

    pub fn levels_for(&self, band: Band) -> Levels {
        self.levels.get(band.label()).copied().unwrap_or_default()
    }

    pub fn range_for(&self, band: Band) -> (f64, f64) {
        match self.ranges.get(band.label()) {
            Some(&(lo, hi)) => band.clamp_range(lo, hi),
            None => band.range_mhz(),
        }
    }

    pub fn set_range(&mut self, band: Band, r: (f64, f64)) {
        if r == band.range_mhz() {
            self.ranges.remove(band.label());
        } else {
            self.ranges.insert(band.label().to_string(), r);
        }
    }

    pub fn set_levels(&mut self, band: Band, l: Levels) {
        self.levels.insert(band.label().to_string(), l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Alte oder unvollständige Dateien müssen sich laden lassen (fehlende Felder = Standard).
    #[test]
    fn partial_ron_loads() {
        let s: Settings = ron::from_str("(fps: 10, e310: (host: \"10.0.0.2\"))").unwrap();
        assert_eq!(s.fps, 10);
        assert_eq!(s.e310.host, "10.0.0.2");
        assert_eq!(s.e310.gain_db, 50.0);
        assert!(s.show_waterfall);
    }

    #[test]
    fn roundtrip() {
        let mut s = Settings::default();
        s.set_levels(
            Band::B5g,
            Levels {
                wf_lo: -80.0,
                ..Default::default()
            },
        );
        let txt = ron::to_string(&s).unwrap();
        let back: Settings = ron::from_str(&txt).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.levels_for(Band::B5g).wf_lo, -80.0);
        assert_eq!(back.levels_for(Band::B6g), Levels::default());
    }
}
