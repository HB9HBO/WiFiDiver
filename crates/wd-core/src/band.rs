/// WLAN-Band mit Anzeigebereich und Kanalraster.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Band {
    B2g4,
    B5g,
    B6g,
}

impl Band {
    pub const ALL: [Band; 3] = [Band::B2g4, Band::B5g, Band::B6g];

    pub fn label(self) -> &'static str {
        match self {
            Band::B2g4 => "2.4 GHz",
            Band::B5g => "5 GHz",
            Band::B6g => "6 GHz",
        }
    }

    /// Anzeigebereich in MHz
    pub fn range_mhz(self) -> (f64, f64) {
        match self {
            Band::B2g4 => (2400.0, 2500.0),
            Band::B5g => (5150.0, 5895.0),
            Band::B6g => (5925.0, 7125.0),
        }
    }

    /// Mittenfrequenz eines 20-MHz-Kanals (MHz)
    pub fn channel_freq(self, ch: u32) -> f64 {
        match self {
            Band::B2g4 if ch == 14 => 2484.0,
            Band::B2g4 => 2407.0 + 5.0 * ch as f64,
            Band::B5g => 5000.0 + 5.0 * ch as f64,
            Band::B6g => 5950.0 + 5.0 * ch as f64,
        }
    }

    /// Die üblichen 20-MHz-Kanäle des Bandes
    pub fn channels(self) -> Vec<u32> {
        match self {
            Band::B2g4 => (1..=14).collect(),
            Band::B5g => (32..=177).step_by(4).collect(),
            Band::B6g => (1..=233).step_by(4).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_freqs() {
        assert_eq!(Band::B2g4.channel_freq(1), 2412.0);
        assert_eq!(Band::B2g4.channel_freq(14), 2484.0);
        assert_eq!(Band::B5g.channel_freq(36), 5180.0);
        assert_eq!(Band::B6g.channel_freq(5), 5975.0);
    }
}
