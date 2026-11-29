/// Schmalster Sweep-Bereich (MHz)
pub const MIN_SPAN_MHZ: f64 = 5.0;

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

    /// Sweep-Bereich auf das Band begrenzen; schmaler als [`MIN_SPAN_MHZ`] → um die Mitte aufweiten,
    /// ungültig → ganzes Band.
    pub fn clamp_range(self, lo: f64, hi: f64) -> (f64, f64) {
        let (f0, f1) = self.range_mhz();
        if !(lo.is_finite() && hi.is_finite()) || hi <= lo {
            return (f0, f1);
        }
        let (lo, hi) = (lo.max(f0), hi.min(f1));
        if hi - lo >= MIN_SPAN_MHZ {
            return (lo, hi);
        }
        let h = MIN_SPAN_MHZ / 2.0;
        let c = ((lo + hi) / 2.0).clamp(f0 + h, f1 - h);
        (c - h, c + h)
    }

    /// Untere (`upper = false`) bzw. obere Ränder der 20-MHz-Kanäle im Band, aufsteigend, ganze MHz
    pub fn channel_edges(self, upper: bool) -> Vec<f64> {
        let (f0, f1) = self.range_mhz();
        let off = if upper { 10.0 } else { -10.0 };
        let mut v: Vec<f64> = self
            .channels()
            .into_iter()
            .map(|ch| (self.channel_freq(ch) + off).round())
            .filter(|f| (f0..=f1).contains(f))
            .collect();
        v.sort_by(f64::total_cmp);
        v.dedup();
        v
    }

    /// Nächster Kanalrand ab `cur` in Richtung `dir` (> 0 aufwärts); an den Enden das Bandende.
    pub fn step_edge(self, upper: bool, cur: f64, dir: i32) -> Option<f64> {
        let (f0, f1) = self.range_mhz();
        let e = self.channel_edges(upper);
        let next = if dir > 0 {
            e.into_iter()
                .find(|&f| f > cur + 1e-6)
                .or((upper && cur < f1).then_some(f1))
        } else {
            e.into_iter()
                .rev()
                .find(|&f| f < cur - 1e-6)
                .or((!upper && cur > f0).then_some(f0))
        };
        next.filter(|&f| f != cur)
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

    #[test]
    fn clamp_range() {
        let b = Band::B2g4;
        assert_eq!(b.clamp_range(2300.0, 2450.0), (2400.0, 2450.0));
        assert_eq!(b.clamp_range(2450.0, 2451.0), (2448.0, 2453.0));
        assert_eq!(b.clamp_range(2499.0, 2500.0), (2495.0, 2500.0));
        assert_eq!(b.clamp_range(f64::NAN, 1.0), (2400.0, 2500.0));
        assert_eq!(b.clamp_range(2460.0, 2450.0), (2400.0, 2500.0));
    }

    #[test]
    fn step_edges() {
        let b = Band::B2g4;
        // untere Ränder: Kanal 1 = 2402, Kanal 2 = 2407 …
        assert_eq!(b.step_edge(false, 2400.0, 1), Some(2402.0));
        assert_eq!(b.step_edge(false, 2402.0, 1), Some(2407.0));
        assert_eq!(b.step_edge(false, 2402.0, -1), Some(2400.0));
        assert_eq!(b.step_edge(false, 2400.0, -1), None);
        // obere Ränder: Kanal 13 = 2482, Kanal 14 = 2494, dann Bandende
        assert_eq!(b.step_edge(true, 2482.0, 1), Some(2494.0));
        assert_eq!(b.step_edge(true, 2494.0, 1), Some(2500.0));
        assert_eq!(b.step_edge(true, 2500.0, 1), None);
        assert_eq!(b.step_edge(true, 2500.0, -1), Some(2494.0));
    }
}
