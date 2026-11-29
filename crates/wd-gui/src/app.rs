//! M1: Spektrum und Wasserfall mit Demo-Daten oder dem E310 über das Netz.

use eframe::egui::{self, Align2, Color32, FontId, RichText, Sense, vec2};
use wd_core::{Band, Grid, Sweep, grid::nan_max};
use web_time::Instant;

use crate::{
    source::{SourceKind, Sources},
    spectrum::{self, Spectrum, Traces},
    view::FreqView,
    waterfall::Waterfall,
};

/// Wasserfall: alle Sweeps eines 40-ms-Takts ergeben eine Zeile (höchstens 25 Zeilen/s)
const ROW_INTERVAL: f64 = 0.040;
const WATERFALL_ROWS: usize = 512;
/// Auto-Pegel nach so vielen Sweeps nach dem Start
const AUTO_LEVEL_SWEEPS: usize = 40;

#[derive(Clone, Debug)]
pub struct AppOptions {
    pub fps: u32,
    pub band: Band,
    pub sweep_rate: f32,
    pub source: SourceKind,
    /// Adresse des E310 (leer = Standard)
    pub host: String,
    /// Messlauf: nach so vielen Sekunden Statistik ausgeben und beenden (nur nativ)
    pub bench_seconds: Option<f64>,
    /// Beim Ende des Messlaufs ein Bildschirmfoto als PPM speichern (nur nativ)
    pub screenshot: Option<String>,
    pub renderer: String,
}

impl Default for AppOptions {
    fn default() -> Self {
        Self {
            fps: 25,
            band: Band::B2g4,
            sweep_rate: 25.0,
            source: SourceKind::Demo,
            host: String::new(),
            bench_seconds: None,
            screenshot: None,
            renderer: String::new(),
        }
    }
}

#[derive(Default)]
struct Stats {
    frames: u64,
    ui_s: f64,
    gen_s: f64,
    // Fenster für die Anzeige
    win_start: f64,
    win_frames: u64,
    win_ui: f64,
    shown_fps: f64,
    shown_ui_ms: f64,
    shown_cpu: Option<f64>,
    win_cpu: Option<f64>,
}

pub struct WdApp {
    opts: AppOptions,
    band: Band,
    view: FreqView,
    grid: Grid,
    src: Sources,
    sweeps: Vec<Sweep>,
    live: Vec<f32>,
    avg: Vec<f32>,
    peak: Vec<f32>,
    tick_max: Vec<f32>,
    tick_has_data: bool,
    tmp: Vec<f32>,
    spectrum: Spectrum,
    waterfall: Waterfall,
    show_waterfall: bool,
    show_avg: bool,
    show_peak: bool,
    /// Sweeps bis zum automatischen Pegel (None = erledigt)
    auto_level_in: Option<usize>,
    t0: Instant,
    next_row: f64,
    stats: Stats,
}

impl WdApp {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: AppOptions) -> Self {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let band = opts.band;
        let grid = grid_for(band);
        let mut src = Sources::new(opts.source);
        src.demo_rate = opts.sweep_rate;
        #[cfg(not(target_arch = "wasm32"))]
        if !opts.host.trim().is_empty() {
            src.e310.settings.host = opts.host.trim().to_string();
        }
        let mut app = Self {
            band,
            view: FreqView::for_band(band),
            grid,
            src,
            sweeps: Vec::new(),
            live: Vec::new(),
            avg: Vec::new(),
            peak: Vec::new(),
            tick_max: Vec::new(),
            tick_has_data: false,
            tmp: Vec::new(),
            spectrum: Spectrum::default(),
            waterfall: Waterfall::new(grid, WATERFALL_ROWS),
            show_waterfall: true,
            show_avg: true,
            show_peak: true,
            auto_level_in: None,
            t0: Instant::now(),
            next_row: 0.0,
            stats: Stats::default(),
            opts,
        };
        app.set_band(band);
        app.start_source();
        app
    }

    fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    fn clear_traces(&mut self) {
        let n = self.grid.n;
        for v in [
            &mut self.live,
            &mut self.avg,
            &mut self.peak,
            &mut self.tick_max,
            &mut self.tmp,
        ] {
            v.clear();
            v.resize(n, f32::NAN);
        }
        self.tick_has_data = false;
    }

    fn set_band(&mut self, band: Band) {
        self.band = band;
        self.view = FreqView::for_band(band);
        self.grid = grid_for(band);
        self.clear_traces();
        self.waterfall.reset(self.grid);
        if self.src.running() {
            self.start_source();
        }
    }

    fn start_source(&mut self) {
        let (lo, hi) = self.band.range_mhz();
        let now = self.now();
        self.src.start(lo, hi, now);
        self.clear_traces();
        self.auto_level_in = Some(AUTO_LEVEL_SWEEPS);
    }

    /// Neue Sweeps übernehmen und fällige Wasserfallzeilen schreiben.
    fn advance(&mut self, ctx: &egui::Context, now: f64) {
        let g0 = Instant::now();
        let mut sweeps = std::mem::take(&mut self.sweeps);
        self.src.poll(now, &mut sweeps);
        for s in &sweeps {
            self.grid.resample_max(s, &mut self.tmp);
            for i in 0..self.grid.n {
                let v = self.tmp[i];
                self.live[i] = v;
                self.tick_max[i] = nan_max(self.tick_max[i], v);
                self.peak[i] = nan_max(self.peak[i], v);
                let a = self.avg[i];
                self.avg[i] = if a.is_nan() { v } else { a + 0.1 * (v - a) };
            }
            self.tick_has_data = true;
        }
        if let Some(n) = self.auto_level_in {
            let n = n.saturating_sub(sweeps.len());
            self.auto_level_in = if n == 0 {
                self.auto_levels();
                None
            } else {
                Some(n)
            };
        }
        self.sweeps = sweeps;

        if now - self.next_row > 1.0 {
            self.next_row = now;
        }
        while self.next_row <= now {
            // nur Takte mit Daten ergeben eine Zeile (langsame Sweeps: keine leeren Zeilen)
            if self.tick_has_data && self.show_waterfall {
                self.waterfall.push(ctx, &self.tick_max, self.next_row);
            }
            self.tick_max.fill(f32::NAN);
            self.tick_has_data = false;
            self.next_row += ROW_INTERVAL;
        }
        self.stats.gen_s += g0.elapsed().as_secs_f64();
    }

    /// Pegel aus dem Mittelwert: Wasserfall vom Rauschboden bis knapp über die stärksten Signale.
    fn auto_levels(&mut self) {
        let mut v: Vec<f32> = self.avg.iter().copied().filter(|x| !x.is_nan()).collect();
        if v.len() < 10 {
            return;
        }
        v.sort_by(|a, b| a.total_cmp(b));
        let q = |p: f32| v[((v.len() - 1) as f32 * p) as usize];
        let floor = q(0.10);
        let top = self
            .peak
            .iter()
            .copied()
            .filter(|x| !x.is_nan())
            .fold(q(0.999), f32::max);
        self.waterfall.lo_db = (floor - 3.0).round();
        self.waterfall.hi_db = (top + 2.0).max(floor + 20.0).round();
        self.spectrum.lo_db = ((floor - 10.0) / 10.0).floor() * 10.0;
        self.spectrum.hi_db = ((top + 10.0) / 10.0).ceil() * 10.0;
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.strong("WifiDiver");
            ui.separator();
            let mut band = self.band;
            for b in Band::ALL {
                ui.selectable_value(&mut band, b, b.label());
            }
            if band != self.band {
                self.set_band(band);
            }
            ui.separator();
            self.source_controls(ui);
            ui.separator();
            ui.checkbox(&mut self.show_waterfall, "Wasserfall");
            ui.checkbox(&mut self.show_avg, "Mittelwert");
            ui.checkbox(&mut self.show_peak, "Peak-Hold");
            if ui.button("Peak löschen").clicked() {
                self.peak.fill(f32::NAN);
            }
            if ui.button("Auto-Pegel").clicked() {
                self.auto_levels();
            }
            ui.label("Wasserfall");
            ui.add(
                egui::DragValue::new(&mut self.waterfall.lo_db)
                    .range(-160.0..=0.0)
                    .suffix(" dB"),
            );
            ui.label("…");
            ui.add(
                egui::DragValue::new(&mut self.waterfall.hi_db)
                    .range(-150.0..=20.0)
                    .suffix(" dB"),
            );
            ui.separator();
            ui.label("Bilder/s");
            egui::ComboBox::from_id_salt("fps")
                .selected_text(self.opts.fps.to_string())
                .width(50.0)
                .show_ui(ui, |ui| {
                    for f in [25, 15, 10, 5] {
                        ui.selectable_value(&mut self.opts.fps, f, f.to_string());
                    }
                });
        });
    }

    fn source_controls(&mut self, ui: &mut egui::Ui) {
        let mut kind = self.src.kind;
        egui::ComboBox::from_id_salt("quelle")
            .selected_text(kind.label())
            .show_ui(ui, |ui| {
                for &k in SourceKind::all() {
                    ui.selectable_value(&mut kind, k, k.label());
                }
            });
        if kind != self.src.kind {
            self.src.set_kind(kind);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.src.kind == SourceKind::E310 {
            let running = self.src.running();
            let s = &mut self.src.e310.settings;
            ui.add_enabled(
                !running,
                egui::TextEdit::singleline(&mut s.host)
                    .desired_width(110.0)
                    .hint_text("Adresse"),
            );
            ui.label("Gain");
            let mut gain = s.gain_db;
            if ui
                .add(
                    egui::DragValue::new(&mut gain)
                        .range(-3.0..=71.0)
                        .speed(0.5)
                        .suffix(" dB"),
                )
                .changed()
            {
                self.src.e310.set_gain(gain.round());
            }
        }
        let label = if self.src.running() { "Stopp" } else { "Start" };
        if ui.button(label).clicked() {
            if self.src.running() {
                self.src.stop();
            } else {
                self.start_source();
            }
        }
    }

    fn status(&mut self, ui: &mut egui::Ui) {
        let s = &self.stats;
        ui.horizontal(|ui| {
            ui.label(format!("{:.1} Bilder/s", s.shown_fps));
            ui.separator();
            ui.label(format!("Oberfläche {:.2} ms/Bild", s.shown_ui_ms));
            if let Some(cpu) = s.shown_cpu {
                ui.separator();
                ui.label(format!("Prozess-CPU {cpu:.1} %"));
            }
            ui.separator();
            ui.label(self.src.status_text());
            if !self.src.error.is_empty() {
                ui.separator();
                ui.label(RichText::new(&self.src.error).color(Color32::from_rgb(240, 110, 90)));
            }
            if !self.opts.renderer.is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(&self.opts.renderer);
                });
            }
        });
    }

    fn plots(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let avail = ui.available_size();
        let axis_h = 30.0;
        let spec_h = if self.show_waterfall {
            (avail.y - axis_h) * 0.42
        } else {
            avail.y - axis_h
        };

        // Spektrum
        let (resp, painter) = ui.allocate_painter(vec2(avail.x, spec_h), Sense::click_and_drag());
        let rect = resp.rect;
        self.view.interact(ui, &resp, rect);
        self.spectrum.paint_grid(&painter, rect, &self.view);
        let traces = Traces {
            live: &self.live,
            avg: self.show_avg.then_some(&self.avg[..]),
            peak: self.show_peak.then_some(&self.peak[..]),
        };
        self.spectrum
            .paint(&painter, rect, &self.view, &self.grid, traces);
        if let Some(pos) = resp.hover_pos() {
            let f = self.view.f_of(pos.x, rect);
            let txt = spectrum::hover_text(self.band, f, Some(self.spectrum.db_of(pos.y, rect)));
            painter.vline(
                pos.x,
                rect.y_range(),
                egui::Stroke::new(1.0, Color32::from_gray(110)),
            );
            painter.text(
                rect.right_top() + vec2(-6.0, 4.0),
                Align2::RIGHT_TOP,
                txt,
                FontId::proportional(12.0),
                Color32::WHITE,
            );
        }

        // Frequenzachse (gehört zu beiden Darstellungen)
        let (resp_ax, painter_ax) =
            ui.allocate_painter(vec2(avail.x, axis_h), Sense::click_and_drag());
        self.view.interact(ui, &resp_ax, resp_ax.rect);
        spectrum::paint_freq_axis(&painter_ax, resp_ax.rect, &self.view, self.band);

        // Wasserfall
        if self.show_waterfall {
            let h = ui.available_height().max(10.0);
            let (resp_w, painter_w) =
                ui.allocate_painter(vec2(avail.x, h), Sense::click_and_drag());
            let rect = resp_w.rect;
            self.view.interact(ui, &resp_w, rect);
            self.waterfall.paint(&ctx, &painter_w, rect, &self.view);
            if let Some(pos) = resp_w.hover_pos() {
                let f = self.view.f_of(pos.x, rect);
                let mut txt = spectrum::hover_text(self.band, f, None);
                if let Some(t) = self
                    .waterfall
                    .row_time((pos.y - rect.top()) / rect.height())
                {
                    txt += &format!("  vor {:.1} s", self.now() - t);
                }
                painter_w.text(
                    rect.right_top() + vec2(-6.0, 4.0),
                    Align2::RIGHT_TOP,
                    txt,
                    FontId::proportional(12.0),
                    Color32::WHITE,
                );
            }
        }
    }

    fn update_stats(&mut self, ctx: &egui::Context, now: f64, ui_s: f64) {
        let s = &mut self.stats;
        s.frames += 1;
        s.ui_s += ui_s;
        s.win_frames += 1;
        s.win_ui += ui_s;
        if s.win_cpu.is_none() {
            s.win_cpu = cpu_seconds();
        }
        let span = now - s.win_start;
        if span >= 1.0 {
            s.shown_fps = s.win_frames as f64 / span;
            s.shown_ui_ms = s.win_ui / s.win_frames as f64 * 1000.0;
            let cpu = cpu_seconds();
            s.shown_cpu = match (cpu, s.win_cpu) {
                (Some(a), Some(b)) => Some((a - b) / span * 100.0),
                _ => None,
            };
            s.win_cpu = cpu;
            s.win_start = now;
            s.win_frames = 0;
            s.win_ui = 0.0;
        }
        if let Some(limit) = self.opts.bench_seconds
            && now >= limit
        {
            let cpu = cpu_seconds()
                .map(|c| format!("{:.1} %", c / now * 100.0))
                .unwrap_or("–".into());
            println!(
                "Messung {:.0} s, {}, Band {}, Wasserfall {}: {:.1} Bilder/s, Oberfläche {:.2} ms/Bild, \
                 Daten {:.2} ms/Bild, Prozess-CPU {cpu} (Mittel inkl. Start); {}{}",
                now,
                self.opts.renderer,
                self.band.label(),
                if self.show_waterfall { "an" } else { "aus" },
                s.frames as f64 / now,
                s.ui_s / s.frames as f64 * 1000.0,
                s.gen_s / s.frames as f64 * 1000.0,
                self.src.status_text(),
                if self.src.error.is_empty() {
                    String::new()
                } else {
                    format!("; {}", self.src.error)
                },
            );
            self.opts.bench_seconds = None;
            if let Some(path) = self.opts.screenshot.take() {
                let c = ctx.clone();
                let cb = egui::ScreenshotCallback::new(move |img| {
                    let [w, h] = img.size;
                    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
                    for p in &img.pixels {
                        out.extend_from_slice(&[p.r(), p.g(), p.b()]);
                    }
                    match std::fs::write(&path, out) {
                        Ok(()) => println!("Bildschirmfoto: {path}"),
                        Err(e) => eprintln!("Bildschirmfoto {path}: {e}"),
                    }
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                    c.request_repaint();
                });
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

impl eframe::App for WdApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let t_start = Instant::now();
        let ctx = ui.ctx().clone();
        let now = self.now();
        self.advance(&ctx, now);

        egui::Panel::top("werkzeuge").show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status(ui));
        egui::CentralPanel::default().show(ui, |ui| self.plots(ui));

        self.update_stats(&ctx, now, t_start.elapsed().as_secs_f64());
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(
            1.0 / self.opts.fps.max(1) as f64,
        ));
    }

    #[cfg(target_arch = "wasm32")]
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(&mut *self)
    }
}

fn grid_for(band: Band) -> Grid {
    let (lo, hi) = band.range_mhz();
    Grid::new(lo, hi, Grid::DEFAULT_BINS)
}

/// Verbrauchte CPU-Zeit des Prozesses (alle Threads) in s
#[cfg(unix)]
fn cpu_seconds() -> Option<f64> {
    // SAFETY: getrusage schreibt nur in die übergebene Struktur.
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) } != 0 {
        return None;
    }
    let tv = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 * 1e-6;
    Some(tv(ru.ru_utime) + tv(ru.ru_stime))
}

#[cfg(not(unix))]
fn cpu_seconds() -> Option<f64> {
    None
}
