//! Dichte-Darstellung des Spektrums (ähnlich Ekahau/Chanalyzer): jeder Sweep zählt bei seinem
//! Pegel. Die Farbe eines Punkts zeigt, wie oft dieser Pegel bei dieser Frequenz in letzter Zeit
//! gemessen wurde – sehr oft = rot (z.B. der Rauschboden), oft = gelb, selten = grün.
//! Ältere Sweeps verblassen mit der Nachleuchtzeit.
//!
//! Gespeichert wird je Rasterpunkt ein Histogramm über den angezeigten Pegelbereich (H Stufen;
//! ändert sich der Bereich, beginnt es neu). Werte ausserhalb zählen nur zur Anzahl Sweeps.
//! Die Textur wird nur neu berechnet, wenn Daten dazugekommen sind.

use eframe::egui::{
    Color32, ColorImage, Context, Mesh, Painter, Pos2, Rect, TextureFilter, TextureHandle,
    TextureOptions, TextureWrapMode, pos2,
};
use wd_core::Grid;

use crate::view::FreqView;

/// Anzahl Pegelstufen über den angezeigten Bereich
const H: usize = 160;
/// Breite, über die ein Wert verteilt wird (= Quantisierung der Server-Zeilen)
const SPREAD_DB: f32 = crate::proto::ROW_STEP;
/// Auflösung der Farbtabelle (Anteil 0..1)
const LUT_N: usize = 2048;
/// Anteil der Sweeps je dB: darunter durchsichtig …
const P_MIN: f32 = 0.003;
/// … ab hier ganz rot (Rauschboden verteilt sich über einige dB)
const P_MAX: f32 = 0.25;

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
    /// Anzahl Sweeps je Rasterpunkt (auch ausserhalb des Bereichs), gleich gewichtet
    tot: Vec<f32>,
    /// Pegelbereich des Histogramms
    lo_db: f32,
    hi_db: f32,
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
            tot: Vec::new(),
            lo_db: -105.0,
            hi_db: -25.0,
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
        self.tot.clear();
        self.tot.resize(n, 0.0);
        self.tex = None;
        self.dirty = true;
        self.last_t = f64::NAN;
    }

    /// Einen Sweep-Wert am Rasterpunkt `i` eintragen (`NaN` = keine Daten).
    ///
    /// Der Wert zählt nicht in eine einzige Stufe, sondern verteilt über `db ± SPREAD_DB/2`:
    /// Vom Server kommen die Pegel in 0,5-dB-Schritten; sind die Stufen feiner, bekämen manche
    /// sonst nie einen Treffer (schwarze waagrechte Linien).
    #[inline]
    pub fn add(&mut self, i: usize, db: f32) {
        if db.is_nan() || i >= self.n {
            return;
        }
        self.tot[i] += 1.0;
        self.dirty = true;
        let per_db = H as f32 / (self.hi_db - self.lo_db);
        let a = (db - SPREAD_DB / 2.0 - self.lo_db) * per_db;
        let b = a + SPREAD_DB * per_db;
        if b <= 0.0 || a >= H as f32 {
            return;
        }
        let w = 1.0 / (b - a);
        let col = &mut self.hist[i * H..(i + 1) * H];
        let mut j = a.max(0.0) as usize;
        while j < H && (j as f32) < b {
            let overlap = b.min(j as f32 + 1.0) - a.max(j as f32);
            col[j] += overlap * w;
            j += 1;
        }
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
        let scale = (LUT_N - 1) as f32 / P_MAX;
        let step_db = (self.hi_db - self.lo_db) / H as f32;
        let cols = self.hist.as_chunks_mut::<H>().0.iter_mut();
        for (i, (col, tot)) in cols.zip(self.tot.iter_mut()).enumerate() {
            *tot *= k;
            if *tot < 1e-3 {
                *tot = 0.0;
                col.fill(0.0);
                continue;
            }
            for h in col.iter_mut() {
                *h *= k;
            }
            // Anteil je dB, damit die Farben nicht von der Stufenhöhe abhängen
            let inv = 1.0 / (*tot * step_db);
            for (b, &h) in col.iter().enumerate() {
                let p = h * inv;
                if p >= P_MIN {
                    let k = ((p * scale) as usize).min(LUT_N - 1);
                    self.pixels[(H - 1 - b) * n + i] = self.lut[k];
                }
            }
        }
        let img = ColorImage::new([n, H], std::mem::take(&mut self.pixels));
        match &mut self.tex {
            Some(t) => t.set(img, OPTIONS),
            None => self.tex = Some(ctx.load_texture("dichte", img, OPTIONS)),
        }
    }

    /// Zeichnen; `lo_db..hi_db` ist der Pegelbereich des Spektrums (geändert: Histogramm neu).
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
        if hi_db <= lo_db {
            return;
        }
        if (lo_db, hi_db) != (self.lo_db, self.hi_db) {
            (self.lo_db, self.hi_db) = (lo_db, hi_db);
            self.reset(self.n);
        }
        self.update(ctx, now);
        let Some(tex) = &self.tex else { return };
        let f_lo = view.lo.max(grid.lo_mhz);
        let f_hi = view.hi.min(grid.hi_mhz);
        if f_hi <= f_lo {
            return;
        }
        let gspan = grid.hi_mhz - grid.lo_mhz;
        let u0 = ((f_lo - grid.lo_mhz) / gspan) as f32;
        let u1 = ((f_hi - grid.lo_mhz) / gspan) as f32;
        let mut mesh = Mesh::with_texture(tex.id());
        mesh.add_rect_with_uv(
            Rect::from_min_max(
                pos2(view.x_of(f_lo, rect), rect.top()),
                pos2(view.x_of(f_hi, rect), rect.bottom()),
            ),
            Rect::from_min_max(Pos2::new(u0, 0.0), Pos2::new(u1, 1.0)),
            Color32::WHITE,
        );
        painter.with_clip_rect(rect).add(mesh);
    }
}

/// Farbe je Anteil (logarithmisch): unter 1 % blau, dann grün → gelb → orange → rot (sehr oft)
fn lut() -> Vec<Color32> {
    // t = 0.27 entspricht 1 % je dB
    const STOPS: [(f32, [f32; 3]); 7] = [
        (0.00, [0.0, 50.0, 170.0]),
        (0.25, [40.0, 110.0, 255.0]),
        (0.29, [20.0, 220.0, 0.0]),
        (0.55, [190.0, 235.0, 0.0]),
        (0.72, [255.0, 215.0, 0.0]),
        (0.87, [255.0, 140.0, 0.0]),
        (1.00, [225.0, 30.0, 0.0]),
    ];
    (0..LUT_N)
        .map(|k| {
            let p = (k as f32 / (LUT_N - 1) as f32 * P_MAX).max(1e-6);
            // P_MIN … P_MAX → 0 … 1 (logarithmisch)
            let t = ((p / P_MIN).log10() / (P_MAX / P_MIN).log10()).clamp(0.0, 1.0);
            let j = STOPS
                .iter()
                .position(|s| s.0 >= t)
                .unwrap_or(STOPS.len() - 1)
                .max(1);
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
        // Bereich -105…-25 dB, 0.5 dB je Stufe; ein Wert verteilt sich über ±0.25 dB
        let share = |db: f32| {
            let b = ((db + 105.0) * 2.0) as usize;
            d.hist[b - 1..=b].iter().sum::<f32>() / d.tot[0]
        };
        assert!((share(-95.0) - 0.95).abs() < 1e-5);
        assert!((share(-50.0) - 0.05).abs() < 1e-5);
        assert_eq!(share(-100.0), 0.0); // unter dem Boden: nichts
        // ausserhalb des Bereichs: nur gezählt
        d.add(0, -150.0);
        assert_eq!(d.tot[0], 101.0);
        assert!((d.hist.iter().sum::<f32>() - 100.0).abs() < 1e-3);
        // quantisierte Werte (0,5-dB-Schritte) bei feineren Stufen: keine leeren Stufen
        let mut q = Density::default();
        q.reset(1);
        q.lo_db = -90.0;
        q.hi_db = -30.0; // 0,375 dB je Stufe
        for k in 0..80 {
            q.add(0, -60.0 + (k % 20) as f32 * 0.5); // 10 dB in 0,5-dB-Schritten, mehrfach
        }
        let lo = ((-60.0 + 90.0) / 0.375) as usize + 1;
        let hi = ((-50.5 + 90.0) / 0.375) as usize;
        assert!(
            q.hist[lo..hi].iter().all(|&h| h > 0.0),
            "{:?}",
            &q.hist[lo..hi]
        );
        let at = |p: f32| d.lut[(p / P_MAX * (LUT_N - 1) as f32) as usize];
        let rare = at(0.012);
        assert!(
            rare.g() > rare.r() && rare.g() > rare.b(),
            "ab 1 % grün: {rare:?}"
        );
        let very_rare = at(0.005);
        assert!(
            very_rare.b() > very_rare.g(),
            "unter 1 % blau: {very_rare:?}"
        );
    }
}
