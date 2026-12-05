//! Schrittweises Sweepen mit einem SDR, das nur einen Teil des Bandes auf einmal sieht
//! (USRP/UHD; e310d macht dasselbe auf dem Gerät): Abstimmplan auf ein gleichmäßiges
//! Bin-Raster und Leistungsdichte nach Welch.

use std::sync::Arc;

pub use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

/// Ein Abstimmschritt
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    /// Abstimmfrequenz (Hz)
    pub fc_hz: f64,
    /// erster übernommener FFT-Bin (nach fftshift)
    pub j0: usize,
    /// Index im Gesamtraster
    pub g0: usize,
    /// Anzahl übernommener Bins
    pub count: usize,
}

/// Abstimmplan: Raster `f0_hz + g * bin_hz`, g = 0 … n-1
#[derive(Clone, Debug, PartialEq)]
pub struct StepPlan {
    pub f0_hz: f64,
    pub bin_hz: f64,
    pub n: usize,
    pub fft: usize,
    pub steps: Vec<Step>,
}

impl StepPlan {
    /// Plan für `lo..hi` (Hz). Pro Schritt wird der mittlere Anteil `usable` des Spektrums
    /// übernommen; die Schritte stoßen bin-genau aneinander. Liegt die Abstimmfrequenz außerhalb
    /// `lo_min..lo_max` (Bandenden), wird sie verschoben und der übernommene Bereich mitgeführt.
    pub fn new(
        lo_hz: f64,
        hi_hz: f64,
        rate_hz: f64,
        fft: usize,
        usable: f64,
        lo_min: f64,
        lo_max: f64,
    ) -> Self {
        let bin = rate_hz / fft as f64;
        let keep = ((usable.clamp(0.05, 1.0) * fft as f64).floor() as usize).clamp(1, fft);
        let n = (((hi_hz - lo_hz) / bin).ceil() as usize).max(1);
        let half = fft / 2;
        let mut steps = Vec::new();
        let mut g0 = 0;
        while g0 < n {
            let count = keep.min(n - g0);
            let mut j0 = half - keep / 2;
            let mut fc = lo_hz + (g0 + keep / 2) as f64 * bin;
            if fc > lo_max {
                let s = ((fc - lo_max) / bin).ceil() as usize;
                fc -= s as f64 * bin;
                j0 += s;
            } else if fc < lo_min {
                let s = ((lo_min - fc) / bin).ceil() as usize;
                fc += s as f64 * bin;
                j0 = j0.saturating_sub(s);
            }
            if j0 + count <= fft && (lo_min..=lo_max).contains(&fc) {
                steps.push(Step {
                    fc_hz: fc,
                    j0,
                    g0,
                    count,
                });
            }
            g0 += keep;
        }
        Self {
            f0_hz: lo_hz,
            bin_hz: bin,
            n,
            fft,
            steps,
        }
    }
}

/// Leistungsdichte nach Welch (ohne Überlappung, Blackman-Fenster) in dBFS, fftshifted;
/// die DC-Spitze der Bandmitte wird aus den Nachbarn interpoliert. Wahlweise als Mittel über die
/// Segmente oder als Spitze (Maximum je Bin: kurze Pakete bleiben in voller Stärke sichtbar).
pub struct Welch {
    fft: Arc<dyn Fft<f32>>,
    n: usize,
    window: Vec<f32>,
    norm: f32,
    buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
    acc: Vec<f32>,
}

impl Welch {
    pub fn new(n: usize) -> Self {
        let fft = FftPlanner::new().plan_fft_forward(n);
        let window: Vec<f32> = (0..n)
            .map(|i| {
                let x = 2.0 * std::f64::consts::PI * i as f64 / (n - 1).max(1) as f64;
                (0.42 - 0.5 * x.cos() + 0.08 * (2.0 * x).cos()) as f32
            })
            .collect();
        let s: f64 = window.iter().map(|&w| w as f64).sum();
        Self {
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
            n,
            window,
            norm: (s * s) as f32,
            buf: vec![Complex32::default(); n],
            acc: vec![0.0; n],
        }
    }

    pub fn size(&self) -> usize {
        self.n
    }

    /// `samples` (Vielfaches von n, Rest wird ignoriert) → `out_db` (Länge n), Mittel
    pub fn psd(&mut self, samples: &[Complex32], out_db: &mut [f32]) {
        self.psd_with(samples, out_db, false);
    }

    /// Wie [`Welch::psd`], mit `peak` das Maximum je Bin statt des Mittels
    pub fn psd_with(&mut self, samples: &[Complex32], out_db: &mut [f32], peak: bool) {
        let n = self.n;
        let segs = samples.len() / n;
        if segs == 0 {
            out_db.fill(-150.0);
            return;
        }
        self.acc.fill(0.0);
        for seg in samples.chunks_exact(n) {
            for ((b, &x), &w) in self.buf.iter_mut().zip(seg).zip(&self.window) {
                *b = x * w;
            }
            self.fft
                .process_with_scratch(&mut self.buf, &mut self.scratch);
            if peak {
                for (a, b) in self.acc.iter_mut().zip(&self.buf) {
                    *a = a.max(b.norm_sqr());
                }
            } else {
                for (a, b) in self.acc.iter_mut().zip(&self.buf) {
                    *a += b.norm_sqr();
                }
            }
        }
        let scale = 1.0 / (self.norm * if peak { 1.0 } else { segs as f32 });
        let half = n / 2;
        for (i, o) in out_db.iter_mut().enumerate().take(n) {
            let p = self.acc[(i + half) % n] * scale; // fftshift
            *o = 10.0 * (p + 1e-20).log10();
        }
        // DC-Spitze (Abstimmfrequenz) durch Interpolation der Nachbarn ersetzen
        let dc = (n / 512).max(1);
        if half > dc && half + dc + 1 < n {
            let (a, b) = (out_db[half - dc - 1], out_db[half + dc + 1]);
            let span = (2 * dc + 2) as f32;
            for k in 0..=2 * dc {
                let t = (k + 1) as f32 / span;
                out_db[half - dc + k] = a + (b - a) * t;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_tiles_grid_exactly() {
        let p = StepPlan::new(2400e6, 2500e6, 56e6, 1024, 0.75, 70e6, 6000e6);
        let bin: f64 = 56e6 / 1024.0;
        assert_eq!(p.n, (100e6_f64 / bin).ceil() as usize);
        // Schritte decken das Raster lückenlos und ohne Überlappung ab
        let mut g = 0;
        for s in &p.steps {
            assert_eq!(s.g0, g);
            // Frequenz des ersten übernommenen Bins = Rasterfrequenz
            let f_bin = s.fc_hz + (s.j0 as f64 - 512.0) * bin;
            let f_grid = p.f0_hz + s.g0 as f64 * bin;
            assert!((f_bin - f_grid).abs() < 1e-3, "{f_bin} {f_grid}");
            g += s.count;
        }
        assert_eq!(g, p.n);
        assert_eq!(p.steps.len(), 3);
    }

    #[test]
    fn plan_shifts_lo_at_band_edge() {
        let p = StepPlan::new(5925e6, 6000e6, 56e6, 1024, 0.75, 70e6, 6000e6);
        let bin = 56e6 / 1024.0;
        assert!(p.steps.iter().all(|s| s.fc_hz <= 6000e6));
        let covered: usize = p.steps.iter().map(|s| s.count).sum();
        assert_eq!(covered, p.n);
        for s in &p.steps {
            let f_bin = s.fc_hz + (s.j0 as f64 - 512.0) * bin;
            assert!((f_bin - (p.f0_hz + s.g0 as f64 * bin)).abs() < 1e-3);
        }
    }

    #[test]
    fn welch_tone_and_level() {
        let n = 256;
        let mut w = Welch::new(n);
        // Ton bei Bin +32 (nach fftshift Index 128+32), Amplitude 1 → ~0 dBFS
        let x: Vec<Complex32> = (0..n * 8)
            .map(|i| {
                let ph = 2.0 * std::f32::consts::PI * 32.0 * i as f32 / n as f32;
                Complex32::new(ph.cos(), ph.sin())
            })
            .collect();
        let mut out = vec![0.0; n];
        w.psd(&x, &mut out);
        let (imax, vmax) = out
            .iter()
            .enumerate()
            .fold((0, f32::MIN), |a, (i, &v)| if v > a.1 { (i, v) } else { a });
        assert_eq!(imax, 128 + 32);
        assert!(vmax.abs() < 0.5, "{vmax}");
        assert!(out[20] < -60.0);
    }

    #[test]
    fn welch_peak_keeps_short_burst() {
        let n = 256;
        let segs = 16;
        let mut w = Welch::new(n);
        // Ton nur im dritten Segment (kurzes Paket), sonst Stille
        let x: Vec<Complex32> = (0..n * segs)
            .map(|i| {
                if i / n == 2 {
                    let ph = 2.0 * std::f32::consts::PI * 32.0 * i as f32 / n as f32;
                    Complex32::new(ph.cos(), ph.sin())
                } else {
                    Complex32::default()
                }
            })
            .collect();
        let (mut mean, mut peak) = (vec![0.0; n], vec![0.0; n]);
        w.psd_with(&x, &mut mean, false);
        w.psd_with(&x, &mut peak, true);
        let k = 128 + 32;
        assert!(peak[k].abs() < 0.5, "{}", peak[k]); // volle Stärke
        let diff = peak[k] - mean[k];
        assert!((diff - 10.0 * (segs as f32).log10()).abs() < 0.5, "{diff}");
    }

    #[test]
    fn welch_dc_interpolated() {
        let n = 1024;
        let mut w = Welch::new(n);
        let x = vec![Complex32::new(0.5, 0.0); n * 2]; // reiner Gleichanteil
        let mut out = vec![0.0; n];
        w.psd(&x, &mut out);
        assert!(out[512] < -60.0, "DC nicht entfernt: {}", out[512]);
    }
}
