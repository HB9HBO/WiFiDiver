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
    cmap: String,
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
            lut: colormap("classic"),
            cmap: "classic".into(),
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

    /// Relative Höhe (0 = oben = neueste) der Zeile mit dem Zeitpunkt `t`; `None`, wenn sie nicht
    /// (mehr) angezeigt wird. Die Zeiten fallen von oben nach unten, daher binäre Suche.
    pub fn frac_of_time(&self, t: f64) -> Option<f32> {
        let time = |k: usize| self.times[(self.head + 1 + k) % self.rows];
        let (mut lo, mut hi) = (0usize, self.rows);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let tm = time(mid);
            if tm.is_nan() || tm <= t {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        if lo >= self.rows || time(lo).is_nan() || t - time(lo) > 0.2 {
            return None;
        }
        Some((lo as f32 + 0.5) / self.rows as f32)
    }

    /// Neues Raster (anderes Band oder anderer Sweep-Bereich): Inhalt verwerfen.
    /// Farbskala wechseln (Schlüssel aus [`COLORMAPS`])
    pub fn set_colormap(&mut self, key: &str) {
        if key != self.cmap {
            self.cmap = key.to_string();
            self.lut = colormap(key);
            self.colored = (f32::NAN, f32::NAN); // neu färben
        }
    }

    /// Alle gespeicherten Pegel um `db` verschieben (Pegel-Offset geändert)
    pub fn shift(&mut self, db: f32) {
        for v in &mut self.values {
            *v += db;
        }
        self.colored = (f32::NAN, f32::NAN);
    }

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
/// Wählbare Farbskalen: (Schlüssel, Anzeigename)
pub const COLORMAPS: [(&str, &str); 7] = [
    ("classic", "Klassisch"),
    ("inferno", "Inferno"),
    ("viridis", "Viridis"),
    ("magma", "Magma"),
    ("plasma", "Plasma"),
    ("turbo", "Turbo"),
    ("gray", "Graustufen"),
];

/// Polynom-Näherungen (Grad 6) der matplotlib-Farbskalen, Koeffizienten c0..c6 je RGB
const VIRIDIS: [[f32; 3]; 7] = [
    [0.277_727_33, 0.005_407_344_5, 0.334_099_8],
    [0.105_093_04, 1.404_613_5, 1.384_590_2],
    [-0.330_861_83, 0.214_847_56, 0.095_095_16],
    [-4.634_230_5, -5.799_101, -19.332_441],
    [6.228_27, 14.179_933, 56.690_55],
    [4.776_385, -13.745_145, -65.353_03],
    [-5.435_456, 4.645_852_6, 26.312_435],
];
const INFERNO: [[f32; 3]; 7] = [
    [0.000_218_940_37, 0.001_651_004_6, -0.019_480_899],
    [0.106_513_42, 0.563_956_44, 3.932_712_3],
    [11.602_493, -3.972_854, -15.942_394],
    [-41.703_995, 17.436_4, 44.354_145],
    [77.162_94, -33.402_36, -81.807_31],
    [-71.319_43, 32.626_064, 73.209_52],
    [25.131_126, -12.242_669, -23.070_325],
];
const MAGMA: [[f32; 3]; 7] = [
    [-0.002_136_485, -0.000_749_655_05, -0.005_386_127_7],
    [0.251_660_54, 0.677_523_2, 2.494_026_6],
    [8.353_717, -3.577_719_5, 0.314_467_9],
    [-27.668_733, 14.264_731, -13.649_213],
    [52.176_14, -27.943_606, 12.944_169],
    [-50.768_524, 29.046_583, 4.234_153],
    [18.655_705, -11.489_774, -5.601_961_7],
];
const PLASMA: [[f32; 3]; 7] = [
    [0.058_732_344, 0.023_336_709, 0.543_340_2],
    [2.176_514_6, 0.238_383_42, 0.753_960_44],
    [-2.689_460_5, -7.455_851, 3.110_8],
    [6.130_348, 42.346_19, -28.518_854],
    [-11.107_436, -82.666_31, 60.139_847],
    [10.023_066, 71.413_62, -54.072_186],
    [-3.658_713_8, -22.931_535, 18.191_908],
];
/// Turbo (Google), Polynom Grad 5
const TURBO: [[f32; 3]; 6] = [
    [0.135_721_38, 0.091_402_61, 0.106_673_3],
    [4.615_392_6, 2.194_188_4, 12.641_946],
    [-42.660_324, 4.842_966_6, -60.582_05],
    [132.131_08, -14.185_033, 110.362_77],
    [-152.942_4, 4.277_299, -89.903_11],
    [59.286_38, 2.829_566, 27.348_25],
];

fn poly(c: &[[f32; 3]], t: f32) -> [f32; 3] {
    let mut out = [0.0; 3];
    for (j, o) in out.iter_mut().enumerate() {
        *o = c.iter().rev().fold(0.0, |acc, k| acc * t + k[j]);
    }
    out
}

/// Farbtabelle (256 Einträge) zu einem Schlüssel aus [`COLORMAPS`]; unbekannt = klassisch
pub fn colormap(key: &str) -> [Color32; 256] {
    let f: fn(f32) -> [f32; 3] = match key {
        "inferno" => |t| poly(&INFERNO, t),
        "viridis" => |t| poly(&VIRIDIS, t),
        "magma" => |t| poly(&MAGMA, t),
        "plasma" => |t| poly(&PLASMA, t),
        "turbo" => |t| poly(&TURBO, t),
        "gray" => |t| [t; 3],
        _ => classic,
    };
    let mut lut = [Color32::BLACK; 256];
    for (i, c) in lut.iter_mut().enumerate() {
        let v = f(i as f32 / 255.0);
        let ch = |j: usize| (v[j].clamp(0.0, 1.0) * 255.0).round() as u8;
        *c = Color32::from_rgb(ch(0), ch(1), ch(2));
    }
    lut
}

fn classic(t: f32) -> [f32; 3] {
    const STOPS: [(f32, [f32; 3]); 6] = [
        (0.00, [0.0, 0.0, 0.0]),
        (0.20, [0.0, 0.05, 0.45]),
        (0.45, [0.0, 0.60, 0.75]),
        (0.70, [0.95, 0.90, 0.10]),
        (0.88, [0.95, 0.15, 0.05]),
        (1.00, [1.0, 1.0, 1.0]),
    ];
    let k = STOPS
        .windows(2)
        .position(|w| t <= w[1].0)
        .unwrap_or(STOPS.len() - 2);
    let (t0, a) = STOPS[k];
    let (t1, b) = STOPS[k + 1];
    let f = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
    [0, 1, 2].map(|j| a[j] + (b[j] - a[j]) * f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(c: Color32, rgb: [u8; 3]) -> bool {
        [c.r(), c.g(), c.b()]
            .iter()
            .zip(rgb)
            .all(|(&a, b)| (a as i32 - b as i32).abs() <= 8)
    }

    #[test]
    fn colormap_ends() {
        // Referenzwerte aus matplotlib
        let v = colormap("viridis");
        assert!(
            near(v[0], [68, 1, 84]) && near(v[255], [253, 231, 37]),
            "{:?} {:?}",
            v[0],
            v[255]
        );
        let i = colormap("inferno");
        assert!(
            near(i[0], [0, 0, 4]) && near(i[255], [252, 255, 164]),
            "{:?} {:?}",
            i[0],
            i[255]
        );
        let m = colormap("magma");
        assert!(
            near(m[0], [0, 0, 4]) && near(m[255], [252, 253, 191]),
            "{:?} {:?}",
            m[0],
            m[255]
        );
        let p = colormap("plasma");
        assert!(
            near(p[0], [13, 8, 135]) && near(p[255], [240, 249, 33]),
            "{:?} {:?}",
            p[0],
            p[255]
        );
        let t = colormap("turbo");
        // Googles Polynom-Näherung weicht an den Enden ab: nur dunkel → rot prüfen
        assert!(t[0].r() < 60 && t[0].g() < 40 && t[255].r() > 110 && t[255].g() < 30);
        assert_eq!(colormap("gray")[255], Color32::WHITE);
    }
}
