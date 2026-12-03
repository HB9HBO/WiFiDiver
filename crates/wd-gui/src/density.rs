//! Dichte-Darstellung des Spektrums (ähnlich Ekahau): jeder Sweep füllt die Fläche vom Boden
//! bis zu seinem Wert. Die Farbe eines Punkts zeigt, welcher Anteil der letzten Sweeps
//! mindestens diesen Pegel erreicht hat – fast immer = rot (Rauschboden), oft = gelb,
//! selten = grün. Ältere Sweeps verblassen mit der Nachleuchtzeit.
//!
//! Gespeichert wird je Rasterpunkt ein Histogramm über feste dB-Stufen (unabhängig vom
//! angezeigten Pegelbereich); die Textur wird nur neu berechnet, wenn Daten dazugekommen sind.

use eframe::egui::{
    Color32, ColorImage, Context, Mesh, Painter, Pos2, Rect, TextureFilter, TextureHandle,
    TextureOptions, TextureWrapMode, pos2,
};
use wd_core::Grid;

use crate::view::FreqView;

/// oberste und unterste Stufe in dB (Werte ausserhalb landen in der Randstufe)
const DB_HI: f32 = 10.0;
const DB_LO: f32 = -140.0;
/// Anzahl Stufen à 1 dB
const H: usize = (DB_HI - DB_LO) as usize;
/// Auflösung der Farbtabelle (Anteil 0..1)
const LUT_N: usize = 2048;
/// Anteile unter diesem Wert bleiben durchsichtig
const P_MIN: f32 = 0.004;

const OPTIONS: TextureOptions = TextureOptions {
    magnification: TextureFilter::Linear,
    minification: TextureFilter::Linear,
    wrap_mode: TextureWrapMode::ClampToEdge,
    mipmap_mode: None,
};

pub struct Density {
    n: usize,
    /// Treffer je Rasterpunkt und Stufe, spaltenweise (`i * H + stufe`), mit Nachleuchten gewichtet
    hist: Vec<f32>,
    pixels: Vec<Color32>,
    tex: Option<TextureHandle>,
    lut: Vec<Color32>,
    dirty: bool,
    last_t: f64,
    /// Nachleuchtzeit in Sekunden (Zeitkonstante)
    pub persist_s: f32,
}

impl Default for Density {
    fn default() -> Self {
        Self {
            n: 0,
            hist: Vec::new(),
            pixels: Vec::new(),
            tex: None,
            lut: lut(),
            dirty: false,
            last_t: f64::NAN,
            persist_s: 5.0,
        }
    }
}

impl Density {
    /// Leeren (neues Raster, anderer Offset, …)
    pub fn reset(&mut self, n: usize) {
        self.n = n;
        self.hist.clear();
        self.hist.resize(n * H, 0.0);
        self.tex = None;
        self.dirty = true;
        self.last_t = f64::NAN;
    }

    /// Einen Sweep-Wert am Rasterpunkt `i` eintragen (`NaN` = keine Daten)
    #[inline]
    pub fn add(&mut self, i: usize, db: f32) {
        if db.is_nan() || i >= self.n {
            return;
        }
        let b = ((db - DB_LO) as usize).min(H - 1); // negative → 0 (as usize sättigt)
        self.hist[i * H + b] += 1.0;
        self.dirty = true;
    }

    /// Nachleuchten anwenden und Farben berechnen (nur wenn neue Daten da sind)
    fn update(&mut self, ctx: &Context, now: f64) {
        if !self.dirty || self.n == 0 {
            return;
        }
        self.dirty = false;
        let dt = if self.last_t.is_nan() {
            0.0
        } else {
            (now - self.last_t).max(0.0) as f32
        };
        self.last_t = now;
        let k = (-dt / self.persist_s.max(0.1)).exp();
        let n = self.n;
        self.pixels.clear();
        self.pixels.resize(n * H, Color32::TRANSPARENT);
        let scale = (LUT_N - 1) as f32;
        for (i, col) in self.hist.as_chunks_mut::<H>().0.iter_mut().enumerate() {
            let mut total = 0.0;
            for h in col.iter_mut() {
                *h *= k;
                if *h < 1e-3 {
                    *h = 0.0;
                }
                total += *h;
            }
            if total <= 0.0 {
                continue;
            }
            let inv = 1.0 / total;
            // von oben nach unten: Anteil der Sweeps, die mindestens diese Stufe erreicht haben
            let mut s = 0.0;
            for b in (0..H).rev() {
                s += col[b];
                if s > 0.0 {
                    let p = s * inv;
                    if p >= P_MIN {
                        self.pixels[(H - 1 - b) * n + i] = self.lut[(p * scale) as usize];
                    }
                }
            }
        }
        let img = ColorImage::new([n, H], std::mem::take(&mut self.pixels));
        match &mut self.tex {
            Some(t) => t.set(img, OPTIONS),
            None => self.tex = Some(ctx.load_texture("dichte", img, OPTIONS)),
        }
    }

    /// Zeichnen; `lo_db..hi_db` ist der Pegelbereich des Spektrums.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        ctx: &Context,
        painter: &Painter,
        rect: Rect,
        view: &FreqView,
        grid: &Grid,
        (lo_db, hi_db): (f32, f32),
        now: f64,
    ) {
        self.update(ctx, now);
        let Some(tex) = &self.tex else { return };
        let f_lo = view.lo.max(grid.lo_mhz);
        let f_hi = view.hi.min(grid.hi_mhz);
        if f_hi <= f_lo || hi_db <= lo_db {
            return;
        }
        let gspan = grid.hi_mhz - grid.lo_mhz;
        let u0 = ((f_lo - grid.lo_mhz) / gspan) as f32;
        let u1 = ((f_hi - grid.lo_mhz) / gspan) as f32;
        let v = |db: f32| (DB_HI - db) / (DB_HI - DB_LO);
        let mut mesh = Mesh::with_texture(tex.id());
        mesh.add_rect_with_uv(
            Rect::from_min_max(
                pos2(view.x_of(f_lo, rect), rect.top()),
                pos2(view.x_of(f_hi, rect), rect.bottom()),
            ),
            Rect::from_min_max(Pos2::new(u0, v(hi_db)), Pos2::new(u1, v(lo_db))),
            Color32::WHITE,
        );
        painter.with_clip_rect(rect).add(mesh);
    }
}

/// Farbe je Anteil (logarithmisch): selten dunkelgrün → grün → gelb → orange → rot (immer)
fn lut() -> Vec<Color32> {
    const STOPS: [(f32, [f32; 3]); 6] = [
        (0.00, [0.0, 110.0, 0.0]),
        (0.30, [20.0, 220.0, 0.0]),
        (0.55, [190.0, 235.0, 0.0]),
        (0.72, [255.0, 215.0, 0.0]),
        (0.87, [255.0, 140.0, 0.0]),
        (1.00, [225.0, 30.0, 0.0]),
    ];
    (0..LUT_N)
        .map(|k| {
            let p = (k as f32 / (LUT_N - 1) as f32).max(1e-6);
            // P_MIN … 1 → 0 … 1
            let t = (1.0 - p.log10() / P_MIN.log10()).clamp(0.0, 1.0);
            let j = STOPS.iter().position(|s| s.0 >= t).unwrap_or(5).max(1);
            let (t0, c0) = STOPS[j - 1];
            let (t1, c1) = STOPS[j];
            let f = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
            let c = |m: usize| (c0[m] + f * (c1[m] - c0[m])) as u8;
            // ganz seltene Werte sanft einblenden
            let a = ((t * 5.0).min(1.0) * 255.0) as u8;
            Color32::from_rgba_unmultiplied(c(0), c(1), c(2), a)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floor_red_rare_green() {
        let mut d = Density::default();
        d.reset(1);
        // 100 Sweeps Rauschen bei -95 dB, 5 davon mit Signal bei -50 dB
        for k in 0..100 {
            d.add(0, if k % 20 == 0 { -50.0 } else { -95.0 });
        }
        let px = |db: f32| {
            let b = (db - DB_LO) as usize;
            let col = &d.hist[0..H];
            let total: f32 = col.iter().sum();
            let s: f32 = col[b..].iter().sum();
            s / total
        };
        assert!((px(-100.0) - 1.0).abs() < 1e-6); // unter dem Boden: alle
        assert!((px(-60.0) - 0.05).abs() < 1e-6); // nur die Signal-Sweeps
        assert_eq!(px(-40.0), 0.0);
        let red = d.lut[LUT_N - 1];
        assert!(red.r() > 200 && red.g() < 60);
        let rare = d.lut[(0.05 * (LUT_N - 1) as f32) as usize];
        assert!(rare.g() > rare.r(), "seltene Werte grünlich: {rare:?}");
    }
}
