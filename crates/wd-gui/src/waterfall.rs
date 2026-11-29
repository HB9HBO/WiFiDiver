//! Wasserfall als Ringpuffer-Textur: pro Zeile wird nur diese eine Zeile zur GPU geschickt,
//! verschoben wird über die Texturkoordinaten (Wrap-Modus „Repeat“), nicht durch Kopieren.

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

    /// Neues Raster (anderes Band oder anderer Sweep-Bereich): Inhalt verwerfen.
    pub fn reset(&mut self, grid: Grid) {
        self.grid = grid;
        self.tex = None;
        self.head = 0;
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
    pub fn push(&mut self, ctx: &Context, values: &[f32]) {
        debug_assert_eq!(values.len(), self.grid.n);
        let scale = 255.0 / (self.hi_db - self.lo_db).max(1.0);
        let lo = self.lo_db;
        let pixels: Vec<Color32> = values
            .iter()
            .map(|&v| {
                if v.is_nan() {
                    Color32::BLACK
                } else {
                    self.lut[((v - lo) * scale).clamp(0.0, 255.0) as usize]
                }
            })
            .collect();
        let row = self.head;
        let w = self.grid.n;
        self.texture(ctx)
            .set_partial([0, row], ColorImage::new([w, 1], pixels), OPTIONS);
        self.head = (self.head + self.rows - 1) % self.rows;
    }

    /// Zeichnen; der sichtbare Frequenzbereich kommt aus `view`.
    pub fn paint(&mut self, ctx: &Context, painter: &Painter, rect: Rect, view: &FreqView) {
        painter.rect_filled(rect, 0.0, Color32::BLACK);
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
