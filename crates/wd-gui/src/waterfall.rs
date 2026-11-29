//! Wasserfall als Ringpuffer-Textur: pro Zeile wird nur diese eine Zeile zur GPU geschickt,
//! verschoben wird über die Texturkoordinaten (Wrap-Modus „Repeat“), nicht durch Kopieren.
//! Die Pegelwerte werden zusätzlich behalten, damit eine neue Farbskala (Auto-Pegel, min/max)
//! auch für die schon gezeichneten Zeilen gilt.

use eframe::egui::{
    Color32, ColorImage, Context, Mesh, Painter, Pos2, Rect, TextureFilter, TextureHandle,
    TextureOptions, TextureWrapMode, pos2,
};
use wd_core::Grid;

use crate::view::FreqView;

const OPTIONS: TextureOptions = TextureOptions {
    magnification: TextureFilter::Nearest,
    minification: TextureFilter::Linear,
    wrap_mode: TextureWrapMode::Repeat,
    mipmap_mode: None,
};

pub struct Waterfall {
    tex: Option<TextureHandle>,
    grid: Grid,
    rows: usize,
    /// Zeile, in die als Nächstes geschrieben wird (neueste liegt bei head + 1)
    head: usize,
    /// Zeitpunkt jeder Zeile (NaN = leer)
    times: Vec<f64>,
    /// Pegel aller Zeilen (rows × n), für das Umfärben
    values: Vec<f32>,
    /// Pegelbereich, mit dem die Textur gefärbt ist
    colored: (f32, f32),
    lut: [Color32; 256],
    pub lo_db: f32,
    pub hi_db: f32,
}

impl Waterfall {
    pub fn new(grid: Grid, rows: usize) -> Self {
        Self {
            tex: None,
            grid,
            rows,
            head: 0,
            times: vec![f64::NAN; rows],
            values: vec![f32::NAN; rows * grid.n],
            colored: (-100.0, -40.0),
            lut: colormap(),
            lo_db: -100.0,
            hi_db: -40.0,
        }
    }

    pub fn grid(&self) -> Grid {
        self.grid
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Zeitpunkt der Zeile an der relativen Höhe `frac` (0 = oben = neueste)
    pub fn row_time(&self, frac: f32) -> Option<f64> {
        let k = (frac.clamp(0.0, 0.9999) * self.rows as f32) as usize;
        let t = self.times[(self.head + 1 + k) % self.rows];
        (!t.is_nan()).then_some(t)
    }

    /// Neues Raster (anderes Band oder anderer Sweep-Bereich): Inhalt verwerfen.
    /// Anzahl Zeilen ändern (Verlauf wird geleert)
    pub fn set_rows(&mut self, rows: usize) {
        if rows != self.rows {
            self.rows = rows.max(2);
            self.times = vec![f64::NAN; self.rows];
            self.reset(self.grid);
        }
    }

    pub fn reset(&mut self, grid: Grid) {
        self.grid = grid;
        self.tex = None;
        self.head = 0;
        self.times.fill(f64::NAN);
        self.values.clear();
        self.values.resize(self.rows * grid.n, f32::NAN);
    }

    fn color_row(&self, values: &[f32], out: &mut Vec<Color32>) {
        let scale = 255.0 / (self.hi_db - self.lo_db).max(1.0);
        let lo = self.lo_db;
        out.extend(values.iter().map(|&v| {
            if v.is_nan() {
                Color32::BLACK
            } else {
                self.lut[((v - lo) * scale).clamp(0.0, 255.0) as usize]
            }
        }));
    }

    /// Ganze Textur mit dem aktuellen Pegelbereich neu färben
    fn recolor(&mut self, ctx: &Context) {
        let (w, h) = (self.grid.n, self.rows);
        let mut pixels = Vec::with_capacity(w * h);
        for r in 0..h {
            self.color_row(&self.values[r * w..(r + 1) * w], &mut pixels);
        }
        self.colored = (self.lo_db, self.hi_db);
        self.texture(ctx)
            .set(ColorImage::new([w, h], pixels), OPTIONS);
    }

    fn texture(&mut self, ctx: &Context) -> &mut TextureHandle {
        let (w, h) = (self.grid.n, self.rows);
        self.tex.get_or_insert_with(|| {
            ctx.load_texture(
                "wasserfall",
                ColorImage::filled([w, h], Color32::BLACK),
                OPTIONS,
            )
        })
    }

    /// Eine Zeile (Werte auf dem Raster, `NaN` = keine Daten) oben anfügen.
    pub fn push(&mut self, ctx: &Context, values: &[f32], time: f64) {
        debug_assert_eq!(values.len(), self.grid.n);
        let w = self.grid.n;
        let row = self.head;
        self.times[row] = time;
        self.values[row * w..(row + 1) * w].copy_from_slice(values);
        if self.colored != (self.lo_db, self.hi_db) {
            self.recolor(ctx); // enthält die neue Zeile schon
            self.head = (self.head + self.rows - 1) % self.rows;
            return;
        }
        let mut pixels = Vec::with_capacity(w);
        self.color_row(values, &mut pixels);
        self.texture(ctx)
            .set_partial([0, row], ColorImage::new([w, 1], pixels), OPTIONS);
        self.head = (self.head + self.rows - 1) % self.rows;
    }

    /// Zeichnen; der sichtbare Frequenzbereich kommt aus `view`.
    pub fn paint(&mut self, ctx: &Context, painter: &Painter, rect: Rect, view: &FreqView) {
        painter.rect_filled(rect, 0.0, Color32::BLACK);
        if self.colored != (self.lo_db, self.hi_db) {
            self.recolor(ctx);
        }
        let g = self.grid;
        // Überlappung von Raster und Ansicht
        let f_lo = view.lo.max(g.lo_mhz);
        let f_hi = view.hi.min(g.hi_mhz);
        if f_hi <= f_lo {
            return;
        }
        let x0 = view.x_of(f_lo, rect);
        let x1 = view.x_of(f_hi, rect);
        let gspan = g.hi_mhz - g.lo_mhz;
        let u0 = ((f_lo - g.lo_mhz) / gspan) as f32;
        let u1 = ((f_hi - g.lo_mhz) / gspan) as f32;
        let v0 = (self.head + 1) as f32 / self.rows as f32;
        let id = self.texture(ctx).id();
        let mut mesh = Mesh::with_texture(id);
        mesh.add_rect_with_uv(
            Rect::from_min_max(pos2(x0, rect.top()), pos2(x1, rect.bottom())),
            Rect::from_min_max(Pos2::new(u0, v0), Pos2::new(u1, v0 + 1.0)),
            Color32::WHITE,
        );
        painter.add(mesh);
    }
}

/// Farbskala schwarz → blau → türkis → gelb → rot → weiß
fn colormap() -> [Color32; 256] {
    const STOPS: [(f32, [f32; 3]); 6] = [
        (0.00, [0.0, 0.0, 0.0]),
        (0.20, [0.0, 0.05, 0.45]),
        (0.45, [0.0, 0.60, 0.75]),
        (0.70, [0.95, 0.90, 0.10]),
        (0.88, [0.95, 0.15, 0.05]),
        (1.00, [1.0, 1.0, 1.0]),
    ];
    let mut lut = [Color32::BLACK; 256];
    for (i, c) in lut.iter_mut().enumerate() {
        let t = i as f32 / 255.0;
        let k = STOPS
            .windows(2)
            .position(|w| t <= w[1].0)
            .unwrap_or(STOPS.len() - 2);
        let (t0, a) = STOPS[k];
        let (t1, b) = STOPS[k + 1];
        let f = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
        let ch = |j: usize| ((a[j] + (b[j] - a[j]) * f) * 255.0).round() as u8;
        *c = Color32::from_rgb(ch(0), ch(1), ch(2));
    }
    lut
}
