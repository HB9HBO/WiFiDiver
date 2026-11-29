/// Ein Sweep: Leistung auf einem gleichmäßigen Frequenzraster.
///
/// Alle SDR-Backends liefern ein gleichmäßiges Raster (E310, HackRF, UHD); deshalb werden nur
/// Startfrequenz und Abstand gespeichert statt einer Frequenz pro Wert.
#[derive(Clone, Debug)]
pub struct Sweep {
    /// Mittenfrequenz des ersten Werts (MHz)
    pub f0_mhz: f64,
    /// Abstand der Werte (MHz)
    pub df_mhz: f64,
    /// Leistung in dB; `NaN` = keine Daten
    pub power_db: Vec<f32>,
    /// angeforderter Bereich (MHz)
    pub f_lo: f64,
    pub f_hi: f64,
    /// Zeitpunkt in Sekunden (gemeinsame Zeitbasis)
    pub timestamp: f64,
    /// Dauer des Sweeps in s
    pub duration: f32,
}

impl Sweep {
    pub fn len(&self) -> usize {
        self.power_db.len()
    }

    pub fn is_empty(&self) -> bool {
        self.power_db.is_empty()
    }

    pub fn freq(&self, i: usize) -> f64 {
        self.f0_mhz + self.df_mhz * i as f64
    }

    /// Letzte Frequenz (MHz)
    pub fn f_end(&self) -> f64 {
        self.freq(self.len().saturating_sub(1))
    }
}
