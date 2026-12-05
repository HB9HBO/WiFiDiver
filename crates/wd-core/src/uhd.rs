//! Einstellungen für USRP-Geräte über UHD (B2xx, N2xx, X3xx …).

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct UhdSettings {
    /// Geräte-Argumente, z.B. `type=b200` oder `serial=…` (leer = erstes Gerät)
    pub args: String,
    /// Abtastrate in MS/s (B210: bis 61.44, über USB 2 höchstens ~40)
    pub rate_msps: f32,
    pub gain_db: f32,
    /// `RX2` oder `TX/RX`
    pub antenna: String,
    pub fft_size: u32,
    pub averages: u32,
    /// Detektor je Schritt: Spitze (Maximum über die Segmente) statt Mittel – kurze Pakete
    /// (BLE, einzelne WLAN-Frames) werden nicht heruntergemittelt; das Rauschen liegt ~5 dB höher
    pub peak: bool,
    /// genutzter Anteil der Bandbreite pro Schritt
    pub usable: f32,
    /// Einschwingzeit nach dem Umstimmen in ms (Samples werden verworfen)
    pub settle_ms: f32,
    /// höchstens so viele Sweeps/s (0 = frei)
    pub max_rate: u32,
}

impl Default for UhdSettings {
    fn default() -> Self {
        Self {
            args: String::new(),
            rate_msps: 56.0,
            gain_db: 50.0,
            antenna: "RX2".into(),
            fft_size: 1024,
            averages: 16,
            peak: false,
            usable: 0.75,
            settle_ms: 0.5,
            // 25 = Standard-Bildrate: schnellere Sweeps werden ohnehin zu einer Wasserfallzeile
            // zusammengefasst; ungebremst kostet das USRP ein Vielfaches an CPU (USB, UHD)
            max_rate: 25,
        }
    }
}

/// Höchste Abtastrate der B2xx (MS/s); mehr lehnt UHD ab („exceeds maximum tick rate“)
pub const RATE_MAX_MSPS: f32 = 61.44;

impl UhdSettings {
    /// Werte, die ein erneutes Öffnen bzw. einen neuen Abstimmplan brauchen
    pub fn needs_reconfigure(&self, old: &UhdSettings) -> bool {
        self.args != old.args
            || self.rate_msps != old.rate_msps
            || self.fft_size != old.fft_size
            || self.usable != old.usable
    }
}
