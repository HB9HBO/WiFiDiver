//! Simuliertes SDR: Rauschen, WLAN-Bursts einiger APs und typische Fremdsignale
//! (Bluetooth-Hopping, BLE-Advertising, Zigbee, Mikrowelle, FPV-Video, Radar-Pulse).
//! Entspricht der Demo der Python-Version.

use crate::{Sweep, rng::Rng};

/// Ein simulierter AP
#[derive(Clone, Debug)]
pub struct DemoAp {
    pub center_mhz: f64,
    pub width_mhz: f64,
    pub level_db: f32,
    /// Anteil der Sweeps, in denen der AP sendet
    pub duty: f32,
}

pub fn default_aps() -> Vec<DemoAp> {
    let ap = |c, w, l, d| DemoAp {
        center_mhz: c,
        width_mhz: w,
        level_db: l,
        duty: d,
    };
    vec![
        // 2.4 GHz: Kanal 1, 6, 11, dazu ein überlappender auf Kanal 3
        ap(2412.0, 20.0, -52.0, 0.45),
        ap(2437.0, 20.0, -61.0, 0.35),
        ap(2462.0, 20.0, -70.0, 0.30),
        ap(2422.0, 20.0, -80.0, 0.20),
        // 5 GHz: 80 MHz auf 36–48, 80 MHz auf 100–112, 20 MHz auf 140, 80 MHz auf 149–161
        ap(5210.0, 80.0, -58.0, 0.40),
        ap(5530.0, 80.0, -72.0, 0.25),
        ap(5700.0, 20.0, -78.0, 0.20),
        ap(5775.0, 80.0, -66.0, 0.30),
        // 6 GHz: 160 MHz und ein PSC-Kanal mit 20 MHz
        ap(6185.0, 160.0, -70.0, 0.30),
        ap(5975.0, 20.0, -76.0, 0.25),
    ]
}

pub struct DemoSdr {
    pub aps: Vec<DemoAp>,
    pub noise_db: f32,
    pub others: bool,
    rng: Rng,
    seq: u64,
}

impl Default for DemoSdr {
    fn default() -> Self {
        Self::new(0x5EED)
    }
}

impl DemoSdr {
    pub fn new(seed: u64) -> Self {
        Self {
            aps: default_aps(),
            noise_db: -95.0,
            others: true,
            rng: Rng::new(seed),
            seq: 0,
        }
    }

    /// Einen Sweep über `lo..hi` (MHz) zum Zeitpunkt `t` (s) erzeugen.
    pub fn sweep(&mut self, lo: f64, hi: f64, t: f64) -> Sweep {
        let n = ((hi - lo) * 10.0).clamp(500.0, 4000.0) as usize;
        let df = (hi - lo) / (n - 1) as f64;
        let rng = &mut self.rng;
        let mut p: Vec<f32> = (0..n).map(|_| self.noise_db + rng.gauss(1.5)).collect();
        let idx = |f: f64| ((f - lo) / df).round().clamp(0.0, (n - 1) as f64) as usize;

        for ap in &self.aps {
            if !rng.chance(ap.duty) {
                continue;
            }
            let (c, w) = (ap.center_mhz, ap.width_mhz);
            if c + w / 2.0 < lo || c - w / 2.0 > hi {
                continue;
            }
            let lvl = ap.level_db + rng.gauss(2.0);
            // Flanke 10 dB/MHz (OFDM), 60 dB tief
            let (a, b) = (idx(c - w / 2.0 - 6.0), idx(c + w / 2.0 + 6.0));
            for (k, pk) in p.iter_mut().enumerate().take(b + 1).skip(a) {
                let f = lo + df * k as f64;
                let edge = ((f - c).abs() - (w / 2.0 - 1.0)) as f32;
                let shape = if edge <= 0.0 {
                    0.0
                } else {
                    (-edge * 10.0).max(-60.0)
                };
                *pk = pk.max(lvl + shape + rng.gauss(1.0));
            }
        }
        if self.others {
            self.others(&mut p, lo, df, t);
        }
        self.seq += 1;
        Sweep {
            f0_mhz: lo,
            df_mhz: df,
            power_db: p,
            f_lo: lo,
            f_hi: hi,
            timestamp: t,
            duration: 0.0,
        }
    }

    /// Schmaler Burst mit Flanke 20 dB/MHz
    fn burst(rng: &mut Rng, p: &mut [f32], lo: f64, df: f64, fc: f64, half: f64, lvl: f32) {
        let n = p.len();
        let a = (((fc - half - 2.0) - lo) / df).floor().max(0.0) as usize;
        let b = ((((fc + half + 2.0) - lo) / df).ceil().max(0.0) as usize).min(n);
        for (k, pk) in p.iter_mut().enumerate().take(b).skip(a) {
            let f = lo + df * k as f64;
            let d = (f - fc).abs() - half;
            if d < 2.0 {
                let v = lvl - (d.max(0.0) * 20.0) as f32 + rng.gauss(1.0);
                *pk = pk.max(v);
            }
        }
    }

    fn others(&mut self, p: &mut [f32], lo: f64, df: f64, t: f64) {
        let hi = lo + df * (p.len() - 1) as f64;
        let r = &mut self.rng;
        if lo < 2481.0 && hi > 2401.0 {
            for _ in 0..3 {
                // Bluetooth: 1-MHz-Hops
                let fc = 2402.0 + r.below(79) as f64;
                let lvl = -70.0 + r.gauss(5.0);
                Self::burst(r, p, lo, df, fc, 0.4, lvl);
            }
            if r.chance(0.15) {
                // BLE-Advertising 37/38/39
                for fc in [2402.0, 2426.0, 2480.0] {
                    if r.chance(0.8) {
                        let lvl = -66.0 + r.gauss(3.0);
                        Self::burst(r, p, lo, df, fc, 0.8, lvl);
                    }
                }
            }
            for (fc, prob) in [(2450.0, 0.20), (2475.0, 0.12)] {
                // Zigbee Kanal 20 und 25
                if r.chance(prob) {
                    let lvl = -74.0 + r.gauss(2.0);
                    Self::burst(r, p, lo, df, fc, 1.0, lvl);
                }
            }
            if t % 40.0 < 12.0 && r.chance(0.6) {
                // Mikrowelle: 12 s von 40 s
                let fc = 2455.0 + r.gauss(4.0) as f64;
                let w = r.range(8.0, 30.0) as f64;
                let slope = r.range(1.0, 2.0);
                for (k, pk) in p.iter_mut().enumerate() {
                    let f = lo + df * k as f64;
                    if (f - fc).abs() < w / 2.0 {
                        *pk = pk.max(-55.0 - (f - fc).abs() as f32 * slope + r.gauss(2.0));
                    }
                }
            }
        }
        if lo < 5671.0 && hi > 5645.0 {
            // FPV-Sender auf R1 (5658 MHz)
            for (k, pk) in p.iter_mut().enumerate() {
                let f = lo + df * k as f64;
                if (f - 5658.0).abs() < 9.0 {
                    *pk = pk.max(-78.0 - (f - 5658.0).abs() as f32 * 0.6 + r.gauss(1.0));
                }
            }
        }
        if lo < 5625.0 && hi > 5615.0 && r.chance(0.12) {
            // Wetterradar-Pulse
            let lvl = -72.0 + r.gauss(3.0);
            Self::burst(r, p, lo, df, 5620.0, 0.5, lvl);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_shape() {
        let mut d = DemoSdr::new(1);
        let s = d.sweep(2400.0, 2500.0, 0.0);
        assert_eq!(s.len(), 1000);
        assert!((s.f_end() - 2500.0).abs() < 1e-9);
        // Rauschboden in der Nähe von -95 dB
        let mut v = s.power_db.clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = v[v.len() / 2];
        assert!((-100.0..-50.0).contains(&median), "{median}");
    }

    #[test]
    fn ap_appears_over_time() {
        let mut d = DemoSdr::new(2);
        d.others = false;
        let mut peak = f32::MIN;
        for i in 0..50 {
            let s = d.sweep(2400.0, 2500.0, i as f64 * 0.04);
            let k = ((2412.0 - 2400.0) / s.df_mhz) as usize;
            peak = peak.max(s.power_db[k]);
        }
        assert!(peak > -60.0, "{peak}");
    }
}
