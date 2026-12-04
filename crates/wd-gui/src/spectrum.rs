//! Spektrum: Live (grün, gefüllt), Mittelwert und Peak-Hold, mit Raster und Achsen.
//!
//! Gezeichnet wird höchstens ein Punkt pro Bildschirmspalte (Maximum der Werte darin) – die
//! Last hängt damit von der Fensterbreite ab, nicht von der Anzahl Bins.

use eframe::egui::{Align2, Color32, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, pos2};
use wd_core::overlays::{Overlay, Style};
use wd_core::{Band, Grid, grid::nan_max};

use crate::view::{FreqView, channel_at};

pub const LIVE: Color32 = Color32::from_rgb(70, 220, 100);
pub const AVG: Color32 = Color32::from_rgb(90, 160, 255);
pub const PEAK: Color32 = Color32::from_rgb(240, 190, 60);
/// Kanalnummern auf der Frequenzachse
const CHANNEL: Color32 = Color32::from_rgb(240, 190, 60);
const GRID_LINE: Color32 = Color32::from_gray(48);
const LABEL: Color32 = Color32::from_gray(150);

pub struct Traces<'a> {
    pub live: &'a [f32],
    pub avg: Option<&'a [f32]>,
    pub peak: Option<&'a [f32]>,
}

pub struct Spectrum {
    pub lo_db: f32,
    pub hi_db: f32,
    pub fill: bool,
    pub fill_alpha: f32,
    pub show_live: bool,
    pub live_color: Color32,
    pub peak_color: Color32,
    pub avg_color: Color32,
    cols: Vec<f32>,
    pts: Vec<Pos2>,
}

impl Default for Spectrum {
    fn default() -> Self {
        Self {
            lo_db: -105.0,
            hi_db: -25.0,
            fill: true,
            fill_alpha: 0.30,
            show_live: true,
            live_color: LIVE,
            peak_color: PEAK,
            avg_color: AVG,
            cols: Vec::new(),
            pts: Vec::new(),
        }
    }
}

impl Spectrum {
    pub fn y_of(&self, db: f32, rect: Rect) -> f32 {
        let t = (db - self.lo_db) / (self.hi_db - self.lo_db);
        rect.bottom() - t.clamp(0.0, 1.0) * rect.height()
    }

    pub fn db_of(&self, y: f32, rect: Rect) -> f32 {
        self.lo_db + (rect.bottom() - y) / rect.height() * (self.hi_db - self.lo_db)
    }

    /// Werte des Rasters auf Bildschirmspalten reduzieren (Maximum je Spalte).
    fn columns(&mut self, values: &[f32], grid: &Grid, view: &FreqView, rect: Rect, ncols: usize) {
        self.cols.clear();
        self.cols.resize(ncols, f32::NAN);
        let step = grid.step();
        let col_w = rect.width() / ncols as f32;
        for (c, col) in self.cols.iter_mut().enumerate() {
            let fa = view.f_of(rect.left() + c as f32 * col_w, rect);
            let fb = view.f_of(rect.left() + (c + 1) as f32 * col_w, rect);
            let ia = ((fa - grid.lo_mhz) / step).floor();
            let ib = ((fb - grid.lo_mhz) / step).floor();
            if ib < 0.0 || ia >= grid.n as f64 {
                continue;
            }
            let ia = ia.max(0.0) as usize;
            let ib = (ib.max(0.0) as usize).min(grid.n - 1).max(ia);
            let mut m = f32::NAN;
            for &v in &values[ia..=ib] {
                m = nan_max(m, v);
            }
            *col = m;
        }
    }

    fn trace(&mut self, painter: &Painter, rect: Rect, ncols: usize, color: Color32, fill: bool) {
        let col_w = rect.width() / ncols as f32;
        let mut mesh = Mesh::default();
        let fill_col = color.gamma_multiply(self.fill_alpha);
        self.pts.clear();
        let flush = |pts: &mut Vec<Pos2>, mesh: &mut Mesh| {
            if pts.len() >= 2 {
                if fill {
                    let base = mesh.vertices.len() as u32;
                    for p in pts.iter() {
                        mesh.colored_vertex(*p, fill_col);
                        mesh.colored_vertex(pos2(p.x, rect.bottom()), fill_col);
                    }
                    for k in 0..(pts.len() as u32 - 1) {
                        let i = base + 2 * k;
                        mesh.add_triangle(i, i + 1, i + 2);
                        mesh.add_triangle(i + 1, i + 3, i + 2);
                    }
                }
                painter.add(Shape::line(std::mem::take(pts), Stroke::new(1.2, color)));
            }
            pts.clear();
        };
        let mut pts = std::mem::take(&mut self.pts);
        for c in 0..ncols {
            let v = self.cols[c];
            if v.is_nan() {
                flush(&mut pts, &mut mesh);
                continue;
            }
            pts.push(pos2(
                rect.left() + (c as f32 + 0.5) * col_w,
                self.y_of(v, rect),
            ));
        }
        flush(&mut pts, &mut mesh);
        if fill && !mesh.is_empty() {
            painter.add(mesh);
        }
        self.pts = pts;
    }

    /// Hintergrund, dB-Raster und vertikale Frequenzlinien
    pub fn paint_grid(&self, painter: &Painter, rect: Rect, view: &FreqView) {
        painter.rect_filled(rect, 0.0, Color32::from_gray(16));
        let font = FontId::proportional(10.0);
        let mut db = (self.lo_db / 10.0).ceil() * 10.0;
        while db <= self.hi_db {
            let y = self.y_of(db, rect);
            painter.hline(rect.x_range(), y, Stroke::new(1.0, GRID_LINE));
            painter.text(
                pos2(rect.left() + 3.0, y - 1.0),
                Align2::LEFT_BOTTOM,
                format!("{db:.0}"),
                font.clone(),
                LABEL,
            );
            db += 10.0;
        }
        for f in freq_ticks(view, rect.width()) {
            painter.vline(
                view.x_of(f, rect),
                rect.y_range(),
                Stroke::new(1.0, GRID_LINE),
            );
        }
    }

    pub fn paint(
        &mut self,
        painter: &Painter,
        rect: Rect,
        view: &FreqView,
        grid: &Grid,
        t: Traces,
    ) {
        let ncols = (rect.width().round() as usize).max(2);
        let clip = painter.with_clip_rect(rect);
        if let Some(avg) = t.avg {
            self.columns(avg, grid, view, rect, ncols);
            self.trace(&clip, rect, ncols, self.avg_color, false);
        }
        if let Some(peak) = t.peak {
            self.columns(peak, grid, view, rect, ncols);
            self.trace(&clip, rect, ncols, self.peak_color, false);
        }
        if self.show_live {
            self.columns(t.live, grid, view, rect, ncols);
            self.trace(&clip, rect, ncols, self.live_color, self.fill);
        }
    }
}

/// Frequenzachse mit MHz-Werten und Kanalnummern
pub fn paint_freq_axis(painter: &Painter, rect: Rect, view: &FreqView, band: Band) {
    painter.rect_filled(rect, 0.0, Color32::from_gray(24));
    let font = FontId::proportional(10.0);
    for f in freq_ticks(view, rect.width()) {
        let x = view.x_of(f, rect);
        painter.vline(x, rect.top()..=rect.top() + 4.0, Stroke::new(1.0, LABEL));
        // am Rand nicht abschneiden
        let align = if x - rect.left() < 20.0 {
            Align2::LEFT_TOP
        } else if rect.right() - x < 20.0 {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        painter.text(
            pos2(x, rect.top() + 4.0),
            align,
            format!("{f:.0}"),
            font.clone(),
            LABEL,
        );
    }
    // Kanalnummern, sofern genug Platz
    let chans = band.channels();
    let px_per_ch = 20.0 / view.span() as f32 * rect.width(); // Abstand 4 Kanäle bzw. 20 MHz
    let every = if px_per_ch > 60.0 {
        1
    } else if px_per_ch > 25.0 {
        2
    } else {
        4
    };
    let y = rect.bottom() - 2.0;
    for (k, ch) in chans.iter().enumerate() {
        if band == Band::B2g4 || k % every == 0 {
            let f = band.channel_freq(*ch);
            if f < view.lo || f > view.hi {
                continue;
            }
            painter.text(
                pos2(view.x_of(f, rect), y),
                Align2::CENTER_BOTTOM,
                ch.to_string(),
                font.clone(),
                CHANNEL.gamma_multiply(0.8),
            );
        }
    }
}

/// Mauszeiger-Text: Frequenz, Kanal, Pegel
pub fn hover_text(band: Band, f: f64, db: Option<f32>) -> String {
    let ch = channel_at(band, f)
        .map(|c| format!("  Kanal {c}"))
        .unwrap_or_default();
    match db {
        Some(db) => format!("{f:.2} MHz{ch}  {db:.1} dB"),
        None => format!("{f:.2} MHz{ch}"),
    }
}

/// „Runde“ Frequenzen für das Raster, Abstand mindestens ~80 Pixel
fn freq_ticks(view: &FreqView, width: f32) -> Vec<f64> {
    const STEPS: [f64; 11] = [
        0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 25.0, 50.0, 100.0, 200.0, 500.0,
    ];
    let per_px = view.span() / width.max(1.0) as f64;
    let step = STEPS
        .iter()
        .copied()
        .find(|s| s / per_px >= 80.0)
        .unwrap_or(1000.0);
    let mut f = (view.lo / step).ceil() * step;
    let mut out = Vec::new();
    while f <= view.hi {
        out.push(f);
        f += step;
    }
    out
}

/// Bereiche der eingeschalteten Funkdienste (hinter den Kurven)
pub fn paint_overlay_regions(
    painter: &Painter,
    rect: Rect,
    view: &FreqView,
    ovls: &[Overlay],
    on: impl Fn(&str) -> bool,
) {
    let clip = painter.with_clip_rect(rect);
    for o in ovls
        .iter()
        .filter(|o| o.style == Style::Region && on(o.key))
    {
        let [r, g, b] = o.color;
        let fill = Color32::from_rgba_unmultiplied(r, g, b, 26);
        let edge = Stroke::new(1.0, Color32::from_rgba_unmultiplied(r, g, b, 120));
        for c in o
            .channels
            .iter()
            .filter(|c| view.lo <= c.center && c.center <= view.hi)
        {
            let x0 = view.x_of(c.center - c.width / 2.0, rect);
            let x1 = view.x_of(c.center + c.width / 2.0, rect);
            clip.rect_filled(Rect::from_x_y_ranges(x0..=x1, rect.y_range()), 0.0, fill);
            clip.vline(x0, rect.y_range(), edge);
            clip.vline(x1, rect.y_range(), edge);
        }
    }
}

/// Beschriftungen (oben) und Strichleisten (unten) der eingeschalteten Funkdienste
pub fn paint_overlay_labels(
    painter: &Painter,
    rect: Rect,
    view: &FreqView,
    ovls: &[Overlay],
    on: impl Fn(&str) -> bool,
) {
    let clip = painter.with_clip_rect(rect);
    let font = FontId::proportional(11.0);
    let (mut label_row, mut raster_row) = (0, 0);
    for o in ovls.iter().filter(|o| on(o.key)) {
        let [r, g, b] = o.color;
        match o.style {
            Style::Raster => {
                let y1 = rect.bottom() - 2.0 - raster_row as f32 * 4.0;
                let col = Color32::from_rgba_unmultiplied(r, g, b, 190);
                for c in &o.channels {
                    let w = c.width * 0.35;
                    let x0 = view.x_of(c.center - w, rect);
                    let x1 = view.x_of(c.center + w, rect).max(x0 + 1.0);
                    clip.rect_filled(
                        Rect::from_min_max(pos2(x0, y1 - 3.0), pos2(x1, y1)),
                        0.0,
                        col,
                    );
                }
                raster_row += 1;
            }
            Style::Region => {
                let chans: Vec<_> = o
                    .channels
                    .iter()
                    .filter(|c| view.lo <= c.center && c.center <= view.hi)
                    .collect();
                if chans.is_empty() {
                    continue;
                }
                let y = rect.top() + 18.0 + label_row as f32 * 13.0;
                let col = Color32::from_rgb(r, g, b);
                if !o.group_label.is_empty() {
                    let lo = chans
                        .iter()
                        .map(|c| c.center - c.width / 2.0)
                        .fold(f64::INFINITY, f64::min)
                        .max(view.lo);
                    let hi = chans
                        .iter()
                        .map(|c| c.center + c.width / 2.0)
                        .fold(f64::NEG_INFINITY, f64::max)
                        .min(view.hi);
                    let x = view.x_of((lo + hi) / 2.0, rect);
                    clip.text(
                        pos2(x, y),
                        Align2::CENTER_TOP,
                        o.group_label,
                        font.clone(),
                        col,
                    );
                } else {
                    // Beschriftungen, die sich überlappen würden, auslassen
                    let mut right = f32::NEG_INFINITY;
                    for c in chans.iter().filter(|c| !c.label.is_empty()) {
                        let text = format!("{}{}", o.tag, c.label);
                        let galley = painter.layout_no_wrap(text, font.clone(), col);
                        let x = view.x_of(c.center, rect);
                        let half = galley.size().x / 2.0;
                        if x - half < right + 4.0 {
                            continue;
                        }
                        right = x + half;
                        clip.galley(pos2(x - half, y), galley, col);
                    }
                }
                label_row += 1;
            }
        }
    }
}
