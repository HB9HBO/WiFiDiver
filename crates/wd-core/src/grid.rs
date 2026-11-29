use crate::Sweep;

/// Gleichmäßiges Anzeigeraster (z.B. 1500 Punkte über den Sweep-Bereich).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub lo_mhz: f64,
    pub hi_mhz: f64,
    pub n: usize,
}

impl Grid {
    pub const DEFAULT_BINS: usize = 1500;

    pub fn new(lo_mhz: f64, hi_mhz: f64, n: usize) -> Self {
        Self { lo_mhz, hi_mhz, n }
    }

    /// Anzeigeraster mit [`Self::DEFAULT_BINS`] Punkten über `(lo, hi)` (MHz)
    pub fn from_range((lo, hi): (f64, f64)) -> Self {
        Self::new(lo, hi, Self::DEFAULT_BINS)
    }

    pub fn step(&self) -> f64 {
        (self.hi_mhz - self.lo_mhz) / self.n as f64
    }

    /// Mittenfrequenz des Rasterpunkts `i`
    pub fn freq(&self, i: usize) -> f64 {
        self.lo_mhz + (i as f64 + 0.5) * self.step()
    }

    /// Sweep auf das Raster bringen: Maximum aller Werte je Rasterzelle; Zellen ohne Wert werden
    /// aus dem nächsten Wert genommen (Sweep gröber als das Raster). `NaN` bleibt `NaN`.
    pub fn resample_max(&self, s: &Sweep, out: &mut [f32]) {
        assert_eq!(out.len(), self.n);
        out.fill(f32::NAN);
        if s.is_empty() {
            return;
        }
        let step = self.step();
        let coarse = s.df_mhz >= step;
        if coarse {
            // Sweep gröber als Raster: nächster Wert pro Rasterpunkt
            for (i, o) in out.iter_mut().enumerate() {
                let k = ((self.freq(i) - s.f0_mhz) / s.df_mhz).round();
                if k >= 0.0 && (k as usize) < s.len() {
                    *o = s.power_db[k as usize];
                }
            }
        } else {
            for (k, &p) in s.power_db.iter().enumerate() {
                if p.is_nan() {
                    continue;
                }
                let i = ((s.freq(k) - self.lo_mhz) / step).floor();
                if i < 0.0 || i as usize >= self.n {
                    continue;
                }
                let o = &mut out[i as usize];
                if o.is_nan() || p > *o {
                    *o = p;
                }
            }
        }
    }
}

/// Maximum zweier Werte, wobei `NaN` als „kein Wert“ gilt.
#[inline]
pub fn nan_max(a: f32, b: f32) -> f32 {
    if a.is_nan() || b > a { b } else { a }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sweep(f0: f64, df: f64, p: Vec<f32>) -> Sweep {
        Sweep {
            f0_mhz: f0,
            df_mhz: df,
            power_db: p,
            f_lo: 0.0,
            f_hi: 0.0,
            timestamp: 0.0,
            duration: 0.0,
        }
    }

    #[test]
    fn fine_sweep_max_pools() {
        let g = Grid::new(0.0, 4.0, 2);
        let s = sweep(
            0.25,
            0.5,
            vec![-10.0, -5.0, -20.0, f32::NAN, -1.0, -3.0, -2.0, -9.0],
        );
        let mut out = vec![0.0; 2];
        g.resample_max(&s, &mut out);
        assert_eq!(out, vec![-5.0, -1.0]);
    }

    #[test]
    fn coarse_sweep_nearest() {
        let g = Grid::new(0.0, 4.0, 8);
        let s = sweep(0.5, 1.0, vec![-1.0, -2.0, -3.0, -4.0]);
        let mut out = vec![0.0; 8];
        g.resample_max(&s, &mut out);
        assert_eq!(out[0], -1.0);
        assert_eq!(out[7], -4.0);
    }

    #[test]
    fn nan_max_semantics() {
        assert_eq!(nan_max(f32::NAN, 1.0), 1.0);
        assert_eq!(nan_max(2.0, f32::NAN), 2.0);
        assert!(nan_max(f32::NAN, f32::NAN).is_nan());
    }
}
