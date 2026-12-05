//! M1: Spektrum und Wasserfall mit Demo-Daten oder dem E310 über das Netz,
//! Einstellungen in einer Seitenleiste, gespeichert beim Beenden.

use eframe::egui::{self, Align2, Color32, FontId, RichText, Sense, vec2};
use wd_core::classify::{self, Burst, Class, Classifier, Finding};
use wd_core::e310::E310Settings;
use wd_core::hackrf::HackrfSettings;
use wd_core::overlays::{self, Overlay};
use wd_core::uhd::UhdSettings;
use wd_core::{Band, Grid, Sweep, band::MIN_SPAN_MHZ, grid::nan_max};
use web_time::Instant;

use crate::{
    settings::{Levels, Settings},
    source::{SourceKind, Sources},
    spectrum::{self, Spectrum, Traces},
    view::FreqView,
    waterfall::Waterfall,
    wifi::{ApAction, Wifi},
};

/// Wasserfall: alle Sweeps eines 40-ms-Takts ergeben eine Zeile (höchstens 25 Zeilen/s)
const ROW_INTERVAL: f64 = 0.040;
/// Grenzen für den Höhenanteil des Spektrums
const SPLIT_MIN: f32 = 0.12;
const SPLIT_MAX: f32 = 0.88;
const WF_ROWS_MIN: usize = 50;
const WF_ROWS_MAX: usize = 2000;
/// Auto-Pegel nach so vielen Sweeps nach dem Start
const AUTO_LEVEL_SWEEPS: usize = 40;
use crate::density::Density;
use crate::settings::{DECAY_INSTANT, DECAY_MIN};

/// Startoptionen (Kommandozeile); gesetzte Werte haben Vorrang vor den gespeicherten.
#[derive(Clone, Debug, Default)]
pub struct AppOptions {
    pub fps: Option<u32>,
    pub band: Option<Band>,
    pub sweep_rate: Option<f32>,
    pub source: Option<SourceKind>,
    pub host: Option<String>,
    /// Skalierung der Oberfläche (1.0 = 100 %)
    pub scale: Option<f32>,
    /// AP auswählen und Details zeigen (für Bildschirmfotos)
    pub details: Option<String>,
    /// Reiter im unteren Bereich beim Start: netze, verlauf, details
    pub tab: Option<String>,
    /// Monitormodus auf diesem Interface gleich starten
    pub monitor: Option<String>,
    /// Zusatzempfänger (ESP32) beim Start einschalten: Anschluss oder "auto"
    pub aux: Option<String>,
    /// WLAN-Quelle: "demo" oder "system"
    pub wifi: Option<String>,
    /// Zugangs-Token des Servers (Quelle „Server“)
    pub token: Option<String>,
    /// Sweep-Bereich (MHz) für das Startband
    pub range: Option<(f64, f64)>,
    /// gespeicherte Einstellungen ignorieren
    pub reset: bool,
    /// beim Beenden nicht speichern (Messläufe, --reset)
    pub no_save: bool,
    /// Messlauf: nach so vielen Sekunden Statistik ausgeben und beenden (nur nativ)
    pub bench_seconds: Option<f64>,
    /// Beim Ende des Messlaufs ein Bildschirmfoto als PPM speichern (nur nativ)
    pub screenshot: Option<String>,
    pub renderer: String,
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
    cfg: Settings,
    band: Band,
    view: FreqView,
    grid: Grid,
    src: Sources,
    /// Pegel-Offset, mit dem Kurven und Wasserfall gerechnet sind
    offset: f32,
    wifi: Wifi,
    sweeps: Vec<Sweep>,
    live: Vec<f32>,
    /// zuletzt gemessener Wert je Punkt (Ziel der abfallenden Live-Kurve)
    target: Vec<f32>,
    /// Maximum der Sweeps im aktuellen Bild
    frame_max: Vec<f32>,
    /// Zeitpunkt des letzten Abfall-Schritts
    decay_t: f64,
    avg: Vec<f32>,
    peak: Vec<f32>,
    tick_max: Vec<f32>,
    tick_has_data: bool,
    tmp: Vec<f32>,
    spectrum: Spectrum,
    density: Density,
    waterfall: Waterfall,
    /// Sweeps bis zum automatischen Pegel (None = erledigt)
    auto_level_in: Option<usize>,
    t0: Instant,
    next_row: f64,
    /// Neustart der Quelle nach geänderten Einstellungen (verzögert, damit Schieberegler nicht
    /// bei jedem Schritt neu starten)
    restart_at: Option<f64>,
    stats: Stats,
    /// Signalerkennung
    clf: Classifier,
    /// zuletzt gesehene Verbindungszahl des Servers (WLAN-Befehle danach erneut senden)
    remote_opened: u64,
    findings: Vec<Finding>,
    next_findings: f64,
    /// Wasserfallzeile ohne Offset (Eingang der Erkennung)
    raw_row: Vec<f32>,
    /// Funkdienste des aktuellen Bandes
    ovls: (Band, Vec<Overlay>),
}

impl WdApp {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: AppOptions) -> Self {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let mut cfg: Settings = if opts.reset {
            Settings::default()
        } else {
            cc.storage
                .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
                .unwrap_or_default()
        };
        // Kommandozeile hat Vorrang
        if let Some(b) = opts.band {
            cfg.band = b;
        }
        if let Some(z) = opts.scale {
            cfg.ui_scale = z;
        }
        cc.egui_ctx.set_zoom_factor(cfg.ui_scale.clamp(0.5, 3.0));
        if let Some(w) = &opts.wifi {
            cfg.wifi.source = w.clone();
        }
        if let Some((lo, hi)) = opts.range {
            let b = cfg.band;
            cfg.set_range(b, b.clamp_range(lo, hi));
        }
        if let Some(f) = opts.fps {
            cfg.fps = f;
        }
        if let Some(r) = opts.sweep_rate {
            cfg.demo_rate = r;
        }
        if let Some(h) = opts.host.as_ref().filter(|h| !h.trim().is_empty()) {
            if opts.source == Some(SourceKind::Server) {
                cfg.server_addr = h.trim().to_string();
            } else {
                cfg.e310.host = h.trim().to_string();
            }
        }
        if let Some(t) = &opts.token {
            cfg.server_token = t.trim().to_string();
        }
        // früher Häkchen „Füllung“: aus = 0 % (der Schieber beginnt jetzt bei 0)
        if !cfg.fill {
            cfg.fill_alpha = 0.0;
        }
        // im Browser vom WifiDiver-Server geladen: mit ihm verbinden
        #[cfg(target_arch = "wasm32")]
        if let Some((addr, token)) = served_by_server() {
            cfg.source = SourceKind::Server.key().into();
            cfg.server_addr = addr;
            if let Some(t) = token {
                cfg.server_token = t;
            }
            cfg.running = true;
            cfg.wifi.source = "server".into();
        }
        if let Some(k) = opts.source {
            cfg.source = k.key().into();
            cfg.running = true;
        }

        let band = cfg.band;
        let grid = Grid::from_range(cfg.range_for(band));
        let mut src = Sources::new(SourceKind::from_key(&cfg.source));
        src.demo_rate = cfg.demo_rate;
        src.remote.addr = cfg.server_addr.clone();
        src.remote.token = cfg.server_token.clone();
        src.remote.pin = cfg.server_pin.clone();
        #[cfg(not(target_arch = "wasm32"))]
        {
            src.e310.settings = cfg.e310.clone();
            src.hackrf.settings = cfg.hackrf.clone();
            src.uhd.settings = cfg.uhd.clone();
        }
        let mut spectrum = Spectrum::default();
        spectrum.fill = cfg.fill;
        spectrum.fill_alpha = cfg.fill_alpha;
        let running = cfg.running;
        let mut app = Self {
            band,
            view: FreqView::for_band(band),
            grid,
            src,
            offset: 0.0,
            wifi: Wifi::new(cfg.wifi.clone()),
            sweeps: Vec::new(),
            live: Vec::new(),
            target: Vec::new(),
            frame_max: Vec::new(),
            decay_t: 0.0,
            avg: Vec::new(),
            peak: Vec::new(),
            tick_max: Vec::new(),
            tick_has_data: false,
            tmp: Vec::new(),
            spectrum,
            density: Density::default(),
            waterfall: Waterfall::new(grid, cfg.wf_rows.clamp(WF_ROWS_MIN, WF_ROWS_MAX)),
            auto_level_in: None,
            t0: Instant::now(),
            next_row: 0.0,
            restart_at: None,
            stats: Stats::default(),
            clf: Classifier::new(band, cfg.detect_thr),
            remote_opened: 0,
            findings: Vec::new(),
            next_findings: 0.0,
            raw_row: Vec::new(),
            ovls: (band, overlays::for_band(band)),
            cfg,
            opts,
        };
        if let Some(m) = app
            .opts
            .details
            .as_deref()
            .and_then(wd_core::wifi::Mac::parse)
        {
            app.wifi.selected = Some(m);
            app.wifi.tab = crate::wifi::Tab::Details;
        }
        match app.opts.tab.as_deref() {
            Some("netze") => app.wifi.tab = crate::wifi::Tab::Networks,
            Some("verlauf") => app.wifi.tab = crate::wifi::Tab::History,
            Some("details") => app.wifi.tab = crate::wifi::Tab::Details,
            Some("verbindung") => app.wifi.tab = crate::wifi::Tab::Connection,
            Some("monitor") => app.wifi.tab = crate::wifi::Tab::Monitor,
            Some("funk") => app.wifi.tab = crate::wifi::Tab::Devices,
            _ => {}
        }
        if let Some(i) = app.opts.monitor.clone() {
            app.wifi.cfg.monitor.iface = i;
            app.wifi.tab = crate::wifi::Tab::Monitor;
            let cfg = app.wifi.cfg.monitor.clone();
            app.wifi.mon.start(&cfg);
        }
        if let Some(p) = app.opts.aux.clone() {
            app.wifi.cfg.aux.enabled = true;
            app.wifi.cfg.aux.port = if p == "auto" { String::new() } else { p };
            app.wifi.tab = crate::wifi::Tab::Devices;
        }
        app.apply_display();
        app.apply_levels(app.cfg.levels_for(band));
        app.set_band(band);
        if running {
            app.start_source();
        }
        app
    }

    fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    fn clear_traces(&mut self) {
        let n = self.grid.n;
        for v in [
            &mut self.live,
            &mut self.target,
            &mut self.frame_max,
            &mut self.avg,
            &mut self.peak,
            &mut self.tick_max,
            &mut self.tmp,
        ] {
            v.clear();
            v.resize(n, f32::NAN);
        }
        self.density.reset(n);
        self.tick_has_data = false;
    }

    fn levels(&self) -> Levels {
        Levels {
            wf_lo: self.waterfall.lo_db,
            wf_hi: self.waterfall.hi_db,
            sp_lo: self.spectrum.lo_db,
            sp_hi: self.spectrum.hi_db,
        }
    }

    fn apply_levels(&mut self, l: Levels) {
        self.waterfall.lo_db = l.wf_lo;
        self.waterfall.hi_db = l.wf_hi;
        self.spectrum.lo_db = l.sp_lo;
        self.spectrum.hi_db = l.sp_hi;
    }

    fn set_band(&mut self, band: Band) {
        // Pegel je Band merken
        let current = self.levels();
        self.cfg.set_levels(self.band, current);
        self.band = band;
        self.cfg.band = band;
        self.apply_levels(self.cfg.levels_for(band));
        self.view = FreqView::for_band(band);
        let r = self.cfg.range_for(band);
        self.apply_range(r);
        self.zoom_to_range();
        if self.src.running() {
            self.start_source();
        }
    }

    /// Raster und Wasserfall auf den Sweep-Bereich legen (Auflösung folgt dem Bereich)
    fn apply_range(&mut self, r: (f64, f64)) {
        self.grid = Grid::from_range(r);
        self.clear_traces();
        self.waterfall.reset(self.grid);
    }

    /// Sweep-Bereich ändern; mit `delay` erst nach einer kurzen Pause neu starten (Schieberegler).
    fn set_sweep_range(&mut self, lo: f64, hi: f64, delay: bool) {
        let r = self.band.clamp_range(lo, hi);
        if r == self.cfg.range_for(self.band) {
            self.zoom_to_range(); // Ansicht wieder auf den (unveränderten) Bereich
            return;
        }
        self.cfg.set_range(self.band, r);
        self.apply_range(r);
        self.zoom_to_range();
        if delay {
            self.restart_at = Some(self.now() + 0.4);
        } else if self.src.running() {
            self.start_source();
        }
    }

    /// Ansicht auf den Sweep-Bereich (mit etwas Rand) bzw. das ganze Band
    fn zoom_to_range(&mut self) {
        // Ansicht = Sweep-Bereich (keine schwarzen Ränder, kein Verschieben)
        let (lo, hi) = self.cfg.range_for(self.band);
        self.view.lo = lo;
        self.view.hi = hi;
    }

    fn start_source(&mut self) {
        let (lo, hi) = self.cfg.range_for(self.band);
        let now = self.now();
        self.restart_at = None;
        self.src.start(lo, hi, now);
        self.clear_traces();
        self.auto_level_in = self.cfg.auto_levels.then_some(AUTO_LEVEL_SWEEPS);
    }

    /// Neue Sweeps übernehmen und fällige Wasserfallzeilen schreiben.
    fn advance(&mut self, ctx: &egui::Context, now: f64) {
        let g0 = Instant::now();
        let mut sweeps = std::mem::take(&mut self.sweeps);
        self.src.poll(now, &mut sweeps);
        let off = self.offset;
        let density = self.cfg.density;
        for s in &sweeps {
            self.grid.resample_max(s, &mut self.tmp);
            for i in 0..self.grid.n {
                let v = self.tmp[i] + off;
                if density {
                    self.density.add(i, v);
                }
                self.frame_max[i] = nan_max(self.frame_max[i], v);
                self.tick_max[i] = nan_max(self.tick_max[i], v);
                self.peak[i] = nan_max(self.peak[i], v);
                let a = self.avg[i];
                self.avg[i] = if a.is_nan() { v } else { a + 0.1 * (v - a) };
            }
            self.tick_has_data = true;
        }
        self.decay_live(now, !sweeps.is_empty());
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
            if self.tick_has_data && self.cfg.show_waterfall {
                self.waterfall.push(ctx, &self.tick_max, self.next_row);
            }
            if self.tick_has_data && self.cfg.detect {
                // Erkennung auf Rohwerten (ohne Offset), Zeit wie die Wasserfallzeile
                self.raw_row.clear();
                self.raw_row.extend(self.tick_max.iter().map(|v| v - off));
                self.clf
                    .feed(self.band, self.grid, &self.raw_row, self.next_row);
            }
            self.tick_max.fill(f32::NAN);
            self.tick_has_data = false;
            self.next_row += ROW_INTERVAL;
        }
        self.stats.gen_s += g0.elapsed().as_secs_f64();
    }

    /// Live-Kurve: steigt sofort auf neue Werte, fällt höchstens mit `live_decay` dB/s
    /// zum zuletzt gemessenen Wert zurück (zeitbasiert, unabhängig von der Sweep-Rate).
    fn decay_live(&mut self, now: f64, fresh: bool) {
        let rate = self.cfg.live_decay;
        let dt = (now - self.decay_t).max(0.0) as f32;
        self.decay_t = now;
        if fresh {
            for (t, m) in self.target.iter_mut().zip(self.frame_max.iter_mut()) {
                if !m.is_nan() {
                    *t = *m;
                }
                *m = f32::NAN;
            }
        }
        // sofort: nur bei neuen Daten etwas zu tun
        if rate >= DECAY_INSTANT && !fresh {
            return;
        }
        let drop = if rate >= DECAY_INSTANT {
            f32::INFINITY
        } else {
            rate * dt
        };
        decay_step(&mut self.live, &self.target, drop);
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
        // knapp unter dem Rauschband: tiefster Wert des aktuellen Sweeps (das Rauschen streut je
        // nach Gerät und Mittelung unterschiedlich weit unter den Mittelwert; die Dichte sammelt
        // über Sekunden noch etwas tiefere) minus 2 dB, mindestens 5 dB unter dem Rauschboden
        let low = self
            .live
            .iter()
            .copied()
            .filter(|x| !x.is_nan())
            .fold(floor - 3.0, f32::min);
        self.spectrum.lo_db = (low - 2.0).min(floor - 5.0).floor();
        self.spectrum.hi_db = ((top + 10.0) / 10.0).ceil() * 10.0;
    }

    // ------------------------------------------------------------------ Oberfläche

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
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
            if ui.button("Peak löschen").clicked() {
                self.peak.fill(f32::NAN);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.toggle_value(&mut self.cfg.side_panel, "Einstellungen");
            });
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        // Inhalt in einem festen Rechteck: die Breite der Seitenleiste folgt nur dem Ziehen an der
        // Kante, nicht dem Inhalt (Quelle wechseln, Bereiche auf- und zuklappen)
        let rect = ui.available_rect_before_wrap();
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                egui::CollapsingHeader::new("Quelle")
                    .default_open(true)
                    .show(ui, |ui| self.source_section(ui));
                egui::CollapsingHeader::new("Sweep-Bereich")
                    .default_open(true)
                    .show(ui, |ui| self.range_section(ui));
                egui::CollapsingHeader::new("Spektrum")
                    .default_open(true)
                    .show(ui, |ui| self.spectrum_section(ui));
                egui::CollapsingHeader::new("Wasserfall")
                    .default_open(true)
                    .show(ui, |ui| self.waterfall_section(ui));
                egui::CollapsingHeader::new("WLAN")
                    .default_open(true)
                    .show(ui, |ui| self.wifi_section(ui));
                egui::CollapsingHeader::new("Signalerkennung")
                    .default_open(true)
                    .show(ui, |ui| self.detect_section(ui));
                egui::CollapsingHeader::new(format!("Andere Funkdienste ({})", self.band.label()))
                    .id_salt("funkdienste")
                    .default_open(true)
                    .show(ui, |ui| self.overlay_section(ui));
                egui::CollapsingHeader::new("Fenster")
                    .default_open(true)
                    .show(ui, |ui| self.window_section(ui));
            });
        ui.advance_cursor_after_rect(rect);
    }

    fn detect_section(&mut self, ui: &mut egui::Ui) {
        let before = (self.cfg.detect, self.cfg.detect_thr);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.cfg.detect, "automatisch erkennen");
            if ui
                .button("Leeren")
                .on_hover_text("Erkannte Signale und Markierungen verwerfen")
                .clicked()
            {
                self.clf.reset();
                self.findings.clear();
            }
        });
        ui.horizontal(|ui| {
            ui.label("Schwelle über Rauschen");
            value_field(
                ui,
                egui::DragValue::new(&mut self.cfg.detect_thr)
                    .range(4.0..=30.0)
                    .speed(0.2)
                    .fixed_decimals(0)
                    .suffix(" dB"),
            )
            .on_hover_text("Ein Burst muss so weit über dem gleitenden Rauschboden liegen");
        });
        if (self.cfg.detect, self.cfg.detect_thr) != before {
            self.clf.threshold = self.cfg.detect_thr;
            self.clf.reset();
            self.findings.clear();
        }
        ui.checkbox(&mut self.cfg.detect_marks, "im Wasserfall markieren")
            .on_hover_text(
                "Punkt = schmaler Burst, Quadrat = breiter Burst; Mauszeiger darauf zeigt Details",
            );
        ui.checkbox(&mut self.cfg.detect_marks_wlan, "auch WLAN markieren");
        ui.add_space(4.0);
        let now = self.now();
        // feste Höhe: die Seitenleiste springt sonst je nach Zahl der erkannten Signale
        let list_h = 190.0;
        let w = ui.available_width();
        ui.allocate_ui(vec2(w, list_h), |ui| {
            ui.set_min_size(vec2(w, list_h));
            egui::ScrollArea::vertical()
                .id_salt("erkannt")
                .auto_shrink([false, false])
                .max_height(list_h)
                .show(ui, |ui| self.findings_list(ui, now));
        });
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Einordnung über Frequenzraster, Breite, Dauer und Wiederholung der letzten \
                     5 s – keine Dekodierung. Kurze Bursts werden nur erfasst, wenn der Sweep \
                     gerade auf ihrer Frequenz steht.",
                )
                .small()
                .color(Color32::from_gray(140)),
            )
            .wrap(),
        );
    }

    fn findings_list(&self, ui: &mut egui::Ui, now: f64) {
        if self.findings.is_empty() {
            ui.weak(if self.cfg.detect {
                "(nichts erkannt)"
            } else {
                "(aus)"
            });
        }
        for f in &self.findings {
            let [r, g, b] = f.cls.color();
            let mut col = Color32::from_rgb(r, g, b);
            if now - f.last_seen > 2.5 && !f.active {
                col = col.gamma_multiply(0.6); // zuletzt vor einer Weile gesehen
            }
            let rate = if f.active && f.count <= 2 {
                "läuft".to_string()
            } else if f.rate < 10.0 {
                format!("{:.1}/s", f.rate)
            } else {
                format!("{:.0}/s", f.rate)
            };
            let tip = format!(
                "{}\n\n{}\n{} Bursts in den letzten 5 s, zuletzt vor {:.1} s, Spitzenpegel \
                 {:.0} dB",
                f.cls.hint(),
                f.place,
                f.count,
                (now - f.last_seen).max(0.0),
                f.level + self.offset
            );
            ui.horizontal(|ui| {
                ui.label(RichText::new(f.cls.name()).strong().color(col))
                    .on_hover_text(&tip);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_sized(
                        vec2(52.0, 14.0),
                        egui::Label::new(format!("{:.0} dB", f.level + self.offset)),
                    );
                    ui.label(rate);
                });
            });
            ui.add(
                egui::Label::new(
                    RichText::new(&f.place)
                        .small()
                        .color(Color32::from_gray(140)),
                )
                .wrap(),
            )
            .on_hover_text(&tip);
            ui.add_space(2.0);
        }
    }

    fn overlay_section(&mut self, ui: &mut egui::Ui) {
        self.refresh_overlays();
        if self.ovls.1.is_empty() {
            ui.weak("keine für dieses Band");
        }
        for o in &self.ovls.1 {
            let mut on = self.cfg.overlays.contains(o.key);
            let [r, g, b] = o.color;
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter()
                    .rect_filled(rect, 2.0, Color32::from_rgb(r, g, b));
                if ui.checkbox(&mut on, o.name).on_hover_text(o.hint).changed() {
                    if on {
                        self.cfg.overlays.insert(o.key.to_string());
                    } else {
                        self.cfg.overlays.remove(o.key);
                    }
                }
            });
        }
    }

    fn refresh_overlays(&mut self) {
        if self.ovls.0 != self.band {
            self.ovls = (self.band, overlays::for_band(self.band));
        }
    }

    /// Markierungen der Erkennung im Wasserfall; gibt den Burst unter dem Mauszeiger zurück
    fn paint_marks(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        hover: Option<egui::Pos2>,
    ) -> Option<&Burst> {
        if !(self.cfg.detect && self.cfg.detect_marks) {
            return None;
        }
        let row_h = (rect.height() / self.waterfall.rows() as f32).max(1.0);
        let tol_f = (0.006 * (self.view.hi - self.view.lo)).max(0.5);
        let mut best: Option<(f32, &Burst)> = None;
        for b in &self.clf.marks {
            if b.cls == Class::Wlan && !self.cfg.detect_marks_wlan {
                continue;
            }
            if b.center < self.view.lo || b.center > self.view.hi {
                continue;
            }
            let Some(fr) = self.waterfall.frac_of_time(b.t1) else {
                continue;
            };
            let p = egui::pos2(
                self.view.x_of(b.center, rect),
                rect.top() + fr * rect.height(),
            );
            let [r, g, bl] = b.cls.color();
            let fill = Color32::from_rgba_unmultiplied(r, g, bl, 210);
            let stroke = egui::Stroke::new(1.0, Color32::from_black_alpha(160));
            if b.width <= 4.5 {
                painter.circle(p, 3.5, fill, stroke);
            } else {
                painter.rect(
                    egui::Rect::from_center_size(p, vec2(7.0, 7.0)),
                    0.0,
                    fill,
                    stroke,
                    egui::StrokeKind::Middle,
                );
            }
            if let Some(h) = hover {
                let f = self.view.f_of(h.x, rect);
                let dy = (h.y - p.y).abs();
                if dy <= (2.0 * row_h).max(4.0) && b.lo - tol_f <= f && f <= b.hi + tol_f {
                    let d = (f - b.center).abs() as f32 + dy / row_h;
                    if best.is_none_or(|x| d < x.0) {
                        best = Some((d, b));
                    }
                }
            }
        }
        best.map(|x| x.1)
    }

    fn source_section(&mut self, ui: &mut egui::Ui) {
        // rechter Rand der breitesten Einstellung im letzten Bild: so breit werden die Textfelder
        let wid = ui.make_persistent_id("quelle_breite");
        let mut w = ColW {
            field: ui.data(|d| d.get_temp(wid)).unwrap_or(0.0),
            ..Default::default()
        };
        let mut kind = self.src.kind;
        let mut toggle = false;
        let running = self.src.running();
        let mut server_change = None;
        grid(ui, "quelle", |ui| {
            // Auswahl in der Beschriftungsspalte, Start/Pause bündig mit den Einstellungen darunter
            egui::ComboBox::from_id_salt("quelle")
                .selected_text(kind.label())
                .show_ui(ui, |ui| {
                    for &k in SourceKind::all() {
                        ui.selectable_value(&mut kind, k, k.label());
                    }
                });
            let label = if running { "Pause" } else { "Start" };
            toggle = ui
                .add(egui::Button::new(RichText::new(label).strong()).selected(running))
                .on_hover_text(if running {
                    "Quelle anhalten"
                } else {
                    "Quelle starten"
                })
                .clicked();
            ui.end_row();
            match self.src.kind {
                SourceKind::Demo => {
                    ui.label("Sweeps/s");
                    w.slider(
                        ui,
                        egui::Slider::new(&mut self.src.demo_rate, 1.0..=100.0).integer(),
                    );
                    ui.end_row();
                }
                #[cfg(not(target_arch = "wasm32"))]
                SourceKind::E310 => {
                    let mut s = self.src.e310.settings.clone();
                    e310_rows(ui, &mut s, running, &mut w);
                    if s != self.src.e310.settings {
                        self.src.e310.apply(s); // geänderte Werte gehen sofort an das Gerät
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                SourceKind::HackRf => {
                    let mut s = self.src.hackrf.settings.clone();
                    hackrf_rows(ui, &mut s, &mut w);
                    self.hackrf_apply(s);
                }
                #[cfg(not(target_arch = "wasm32"))]
                SourceKind::Uhd => {
                    let mut s = self.src.uhd.settings.clone();
                    uhd_rows(ui, &mut s, running, &mut w);
                    if s != self.src.uhd.settings {
                        self.src.uhd.apply(s); // Gain usw. sofort, Rate/FFT mit neuem Abstimmplan
                    }
                }
                SourceKind::Server => server_change = self.server_rows(ui, &mut w),
            }
        });
        ui.data_mut(|d| d.insert_temp(wid, w.right));
        // Standardwerte (Adresse, Seriennummer usw. bleiben)
        match self.src.kind {
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::E310 => {
                if defaults_button(ui) {
                    let s = &self.src.e310.settings;
                    let d = E310Settings {
                        host: s.host.clone(),
                        port: s.port,
                        ..Default::default()
                    };
                    self.src.e310.apply(d);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::HackRf => {
                if defaults_button(ui) {
                    let d = HackrfSettings {
                        serial: self.src.hackrf.settings.serial.clone(),
                        ..Default::default()
                    };
                    self.hackrf_apply(d);
                }
                ui.weak("Änderungen starten hackrf_sweep neu.");
            }
            #[cfg(not(target_arch = "wasm32"))]
            SourceKind::Uhd => {
                if defaults_button(ui) {
                    let d = UhdSettings {
                        args: self.src.uhd.settings.args.clone(),
                        ..Default::default()
                    };
                    self.src.uhd.apply(d);
                }
            }
            SourceKind::Server => {
                if let Some(st) = self
                    .src
                    .remote
                    .status
                    .clone()
                    .filter(|_| self.src.remote.connected)
                {
                    use crate::proto::ToServer;
                    match st.kind.as_str() {
                        "e310" if defaults_button(ui) => {
                            server_change = Some(ToServer::E310 {
                                s: E310Settings {
                                    host: st.e310.host.clone(),
                                    port: st.e310.port,
                                    ..Default::default()
                                },
                            });
                        }
                        "hackrf" if defaults_button(ui) => {
                            server_change = Some(ToServer::Hackrf {
                                s: HackrfSettings {
                                    serial: st.hackrf.serial.clone(),
                                    ..Default::default()
                                },
                            });
                        }
                        "uhd" if defaults_button(ui) => {
                            server_change = Some(ToServer::Uhd {
                                s: UhdSettings {
                                    args: st.uhd.args.clone(),
                                    ..Default::default()
                                },
                            });
                        }
                        _ => {}
                    }
                    ui.weak(format!("{} Oberfläche(n) verbunden", st.clients));
                }
            }
            SourceKind::Demo => {}
        }
        if let Some(c) = server_change {
            self.server_send(c);
        }
        if toggle {
            if running {
                self.src.stop();
            } else {
                self.start_source();
            }
        }
        if kind != self.src.kind {
            let was_running = self.src.running();
            self.src.set_kind(kind);
            self.cfg.source = kind.key().into();
            if was_running {
                self.start_source();
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn hackrf_apply(&mut self, s: HackrfSettings) {
        if s != self.src.hackrf.settings {
            self.src.hackrf.settings = s;
            // hackrf_sweep hat keine Live-Steuerung → kurz warten, dann neu starten
            self.restart_at = Some(self.now() + 0.6);
        }
    }

    /// Zeilen der Quelle „Server“ im Quellen-Raster; gibt eine Änderung für den Server zurück
    fn server_rows(&mut self, ui: &mut egui::Ui, w: &mut ColW) -> Option<crate::proto::ToServer> {
        use crate::proto::ToServer;
        let running = self.src.running();
        let r = &mut self.src.remote;
        server_conn_rows(ui, r, running, w);
        let st = r.status.clone().filter(|_| r.connected)?;
        let mut kind = st.kind.clone();
        let label = |k: &str| {
            st.kinds
                .iter()
                .find(|x| x.0 == k)
                .map_or(k.to_string(), |x| x.1.clone())
        };
        ui.label("Quelle am Server");
        w.track(
            egui::ComboBox::from_id_salt("server_quelle")
                .selected_text(label(&kind))
                .show_ui(ui, |ui| {
                    for (k, l) in &st.kinds {
                        ui.selectable_value(&mut kind, k.clone(), l);
                    }
                })
                .response,
        );
        ui.end_row();
        if kind != st.kind {
            r.send(&ToServer::Kind { kind });
            return None;
        }
        match st.kind.as_str() {
            "demo" => {
                let mut rate = st.demo_rate;
                ui.label("Sweeps/s");
                w.slider(ui, egui::Slider::new(&mut rate, 1.0..=100.0).integer());
                ui.end_row();
                (rate != st.demo_rate).then_some(ToServer::DemoRate { rate })
            }
            "e310" => {
                let mut s = st.e310.clone();
                e310_rows(ui, &mut s, st.running, w);
                (s != st.e310).then_some(ToServer::E310 { s })
            }
            "hackrf" => {
                let mut s = st.hackrf.clone();
                hackrf_rows(ui, &mut s, w);
                (s != st.hackrf).then_some(ToServer::Hackrf { s })
            }
            "uhd" => {
                let mut s = st.uhd.clone();
                uhd_rows(ui, &mut s, st.running, w);
                (s != st.uhd).then_some(ToServer::Uhd { s })
            }
            _ => None,
        }
    }

    /// Geänderte Einstellung an den Server schicken und sofort auch lokal übernehmen, damit
    /// Schieberegler nicht zurückspringen
    fn server_send(&mut self, c: crate::proto::ToServer) {
        use crate::proto::ToServer;
        let now = self.now();
        let r = &mut self.src.remote;
        if let Some(local) = r.status.as_mut() {
            match &c {
                ToServer::DemoRate { rate } => local.demo_rate = *rate,
                ToServer::E310 { s } => local.e310 = s.clone(),
                ToServer::Hackrf { s } => local.hackrf = s.clone(),
                ToServer::Uhd { s } => local.uhd = s.clone(),
                _ => {}
            }
        }
        r.last_edit = now;
        r.send(&c);
    }

    fn range_section(&mut self, ui: &mut egui::Ui) {
        let band = self.band;
        let (f0, f1) = band.range_mhz();
        let (mut lo, mut hi) = self.cfg.range_for(band);
        let (lo0, hi0) = (lo, hi);
        let mut step: Option<(bool, i32)> = None;
        let mut preset = false;
        grid(ui, "bereich", |ui| {
            for (upper, name) in [(false, "Min"), (true, "Max")] {
                ui.label(name);
                ui.horizontal(|ui| {
                    let v = if upper { &mut hi } else { &mut lo };
                    let rail = rail_w(ui);
                    value_slider(
                        ui,
                        egui::Slider::new(v, f0..=f1)
                            .step_by(1.0)
                            .fixed_decimals(0)
                            .suffix(" MHz"),
                        rail,
                    );
                    let tip = if upper { "oberer Rand" } else { "unterer Rand" };
                    if ui
                        .small_button("<")
                        .on_hover_text(format!("vorheriger Kanal ({tip})"))
                        .clicked()
                    {
                        step = Some((upper, -1));
                    }
                    if ui
                        .small_button(">")
                        .on_hover_text(format!("nächster Kanal ({tip})"))
                        .clicked()
                    {
                        step = Some((upper, 1));
                    }
                });
                ui.end_row();
            }
        });
        if let Some((upper, dir)) = step {
            let cur = if upper { hi } else { lo };
            if let Some(f) = band.step_edge(upper, cur, dir) {
                // über den anderen Rand hinaus → diesen auf denselben Kanal mitnehmen
                if upper {
                    hi = f;
                    if hi - lo < MIN_SPAN_MHZ {
                        lo = (hi - 20.0).max(f0);
                    }
                } else {
                    lo = f;
                    if hi - lo < MIN_SPAN_MHZ {
                        hi = (lo + 20.0).min(f1);
                    }
                }
            }
        } else if lo != lo0 && hi - lo < MIN_SPAN_MHZ {
            hi = (lo + MIN_SPAN_MHZ).min(f1); // Schieberegler schiebt den anderen Rand mit
        } else if hi != hi0 && hi - lo < MIN_SPAN_MHZ {
            lo = (hi - MIN_SPAN_MHZ).max(f0);
        }
        let chans: Vec<u32> = band
            .channels()
            .into_iter()
            .filter(|&c| {
                let f = band.channel_freq(c);
                f - 10.0 >= lo - 0.5 && f + 10.0 <= hi + 0.5
            })
            .collect();
        let kanal = match (chans.first(), chans.last()) {
            (Some(a), Some(b)) if a == b => format!(", Kanal {a}"),
            (Some(a), Some(b)) => format!(", Kanäle {a}–{b}"),
            _ => String::new(),
        };
        ui.weak(format!("Breite {:.0} MHz{kanal}", hi - lo));
        ui.horizontal(|ui| {
            if ui.button("Ganzes Band").clicked() {
                (lo, hi) = (f0, f1);
                preset = true;
            }
            let sel = self
                .wifi
                .selected
                .and_then(|m| self.wifi.find(m))
                .filter(|a| a.band() == Some(band))
                .map(|a| ap_range(a.center, a.width));
            if ui
                .add_enabled(sel.is_some(), egui::Button::new("Ausgew. AP"))
                .on_hover_text("Kanal des ausgewählten AP (mit etwas Rand)")
                .on_disabled_hover_text("Keinen AP in diesem Band ausgewählt")
                .clicked()
                && let Some(r) = sel
            {
                (lo, hi) = r;
                preset = true;
            }
        });
        if (lo, hi) != (lo0, hi0) {
            // Schieberegler: verzögert neu starten; Knöpfe sofort
            self.set_sweep_range(lo, hi, step.is_none() && !preset);
        }
    }

    fn wifi_section(&mut self, ui: &mut egui::Ui) {
        let w = &mut self.wifi;
        let mut restart = false;
        grid(ui, "wlan", |ui| {
            ui.label("Quelle");
            let mut src = w.cfg.source.clone();
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("wlan_quelle")
                    .selected_text(if w.is_demo() {
                        "Demo"
                    } else if w.is_server() {
                        "Server (Netz)"
                    } else if w.is_monitor() {
                        "Monitormodus"
                    } else {
                        "System-Scan"
                    })
                    .show_ui(ui, |ui| {
                        #[cfg(not(target_arch = "wasm32"))]
                        ui.selectable_value(&mut src, "system".to_string(), "System-Scan");
                        #[cfg(target_os = "linux")]
                        ui.selectable_value(&mut src, "monitor".to_string(), "Monitormodus")
                            .on_hover_text("Netze aus dem Monitormodus (Reiter Monitor starten)");
                        ui.selectable_value(&mut src, "server".to_string(), "Server (Netz)")
                            .on_hover_text(
                                "Scan, Verbindung und Monitormodus am WifiDiver-Server \
                                 (Adresse wie bei der SDR-Quelle „Server“)",
                            );
                        ui.selectable_value(&mut src, "demo".to_string(), "Demo");
                    });
                // Scan anhalten/fortsetzen; die Netze bleiben sichtbar
                let on = !w.cfg.paused;
                let held = w.scan_held_by_monitor();
                let b = ui
                    .add(
                        egui::Button::new(
                            RichText::new(if on { "Pause" } else { "Start" }).strong(),
                        )
                        .selected(on && !held),
                    )
                    .on_hover_text(if held {
                        "Scan angehalten, solange der Monitormodus läuft"
                    } else if on {
                        "Scan anhalten, die Netze bleiben sichtbar"
                    } else {
                        "Scan fortsetzen"
                    });
                if b.clicked() {
                    w.set_paused(on);
                }
            });
            if src != w.cfg.source {
                w.cfg.source = src;
                restart = true;
            }
            ui.end_row();
            if w.scan_held_by_monitor() {
                ui.label("");
                ui.weak("angehalten: Monitormodus läuft");
                ui.end_row();
            }
            if w.is_server() && self.src.kind != SourceKind::Server {
                server_conn_rows(ui, &mut self.src.remote, true, &ColW::default());
            }
            if !w.is_demo()
                && !w.is_monitor()
                && (w.is_server() || cfg!(not(target_arch = "wasm32")))
            {
                ui.label("Interface");
                let mut iface = w.cfg.iface.clone();
                let shown = if iface.is_empty() {
                    if w.iface.is_empty() {
                        "automatisch".to_string()
                    } else {
                        format!("automatisch ({})", w.iface)
                    }
                } else {
                    iface.clone()
                };
                egui::ComboBox::from_id_salt("wlan_if")
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut iface, String::new(), "automatisch");
                        for (name, monitor, _) in w.iface_list() {
                            let label = if monitor {
                                format!("{name} (Monitor)")
                            } else {
                                name.clone()
                            };
                            ui.add_enabled_ui(!monitor, |ui| {
                                ui.selectable_value(&mut iface, name, label);
                            });
                        }
                    });
                if iface != w.cfg.iface {
                    w.set_iface(iface);
                }
                ui.end_row();
            }
            ui.label("Intervall");
            let mut iv = w.cfg.interval_s;
            let rail = rail_w(ui);
            value_slider(
                ui,
                egui::Slider::new(&mut iv, 1.0..=60.0)
                    .step_by(1.0)
                    .fixed_decimals(0)
                    .suffix(" s"),
                rail,
            );
            if iv != w.cfg.interval_s {
                w.set_interval(iv);
            }
            ui.end_row();
            ui.label("Transparenz");
            let mut t = 1.0 - w.cfg.ap_alpha;
            let rail = rail_w(ui);
            value_slider(
                ui,
                egui::Slider::new(&mut t, 0.0..=1.0)
                    .custom_formatter(|v, _| format!("{:.0} %", v * 100.0)),
                rail,
            )
            .on_hover_text(
                "Transparenz der WLAN-Kanäle im Spektrum: 0 % = volle Stärke, 100 % = ausgeblendet",
            );
            if (1.0 - t - w.cfg.ap_alpha).abs() > 1e-6 {
                w.cfg.ap_alpha = (1.0 - t).clamp(0.0, 1.0);
            }
            ui.end_row();
        });
        if !w.is_demo()
            && (w.is_server() || cfg!(not(target_arch = "wasm32")))
            && ui.small_button("Interfaces neu suchen").clicked()
        {
            restart = true;
        }
        if restart {
            w.restart();
        }
    }

    /// WLAN über den Server: Verbindung mitbenutzen bzw. selbst halten, Nachrichten weiterreichen
    fn wifi_remote(&mut self, now: f64) {
        let r = &mut self.src.remote;
        // Verbindungsangaben speichern (Fingerabdruck wird beim ersten Verbinden gemerkt)
        for (c, v) in [
            (&mut self.cfg.server_addr, &r.addr),
            (&mut self.cfg.server_token, &r.token),
            (&mut self.cfg.server_pin, &r.pin),
        ] {
            if c != v {
                c.clone_from(v);
            }
        }
        r.want_wifi = self.wifi.is_server();
        if !r.want_wifi && self.src.kind != SourceKind::Server && r.connected {
            r.close();
        }
        if r.want_wifi && self.src.kind != SourceKind::Server {
            // sonst holt `Sources::poll` die Nachrichten ab
            let mut rows = Vec::new();
            r.poll(now, &mut rows);
        }
        if r.opened != self.remote_opened {
            self.remote_opened = r.opened;
            self.wifi.on_reconnect();
        }
        self.wifi.inbox.append(&mut r.wifi_in);
        self.wifi.server_status(r.connected, r.status.as_ref());
        if self.wifi.is_server() && !r.connected && !r.error.is_empty() {
            self.wifi.status = format!("Server: {}", r.error);
        }
    }

    fn ap_action(&mut self, a: ApAction) {
        match a {
            ApAction::Select(m) => self.wifi.selected = m,
            ApAction::Zoom(m) => {
                self.wifi.selected = Some(m);
                let Some(ap) = self.wifi.find(m) else { return };
                let Some(band) = ap.band() else { return };
                let (lo, hi) = ap_range(ap.center, ap.width);
                if band != self.band {
                    self.set_band(band);
                }
                self.set_sweep_range(lo, hi, false);
                // auch zoomen, wenn der Bereich schon stimmte, die Ansicht aber verschoben wurde
                self.zoom_to_range();
            }
        }
    }

    fn spectrum_section(&mut self, ui: &mut egui::Ui) {
        let mut auto = false;
        let c = &mut self.cfg;
        grid(ui, "spektrum", |ui| {
            ui.label("Anzeige");
            egui::ComboBox::from_id_salt("spektrum_anzeige")
                .selected_text(if c.density { "Dichte" } else { "Kurve" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut c.density, false, "Kurve");
                    ui.selectable_value(&mut c.density, true, "Dichte")
                        .on_hover_text(
                            "Wie oft welcher Pegel vorkommt: rot = fast immer, \
                             gelb = oft, grün = selten (ähnlich Ekahau)",
                        );
                });
            ui.end_row();
            if c.density {
                ui.label("  Nachleuchten")
                    .on_hover_text("Wie lange vergangene Sweeps in der Dichte sichtbar bleiben");
                value_slider(
                    ui,
                    egui::Slider::new(&mut c.density_persist, 1.0..=30.0)
                        .step_by(1.0)
                        .fixed_decimals(0)
                        .suffix(" s"),
                    rail_w(ui),
                );
                ui.end_row();
            }
            ui.label("Live");
            ui.horizontal(|ui| {
                ui.checkbox(&mut c.show_live, "");
                ui.color_edit_button_srgb(&mut c.color_live);
            });
            ui.end_row();
            ui.label("  Abfall").on_hover_text(
                "Wie schnell die Live-Kurve nach einem Signal wieder zurückgeht (dB pro Sekunde); \
                 neue, höhere Werte erscheinen immer sofort. Ganz links: sofort zurück",
            );
            let rail = rail_w(ui);
            value_slider(
                ui,
                egui::Slider::new(&mut c.live_decay, DECAY_INSTANT..=DECAY_MIN)
                    .step_by(1.0)
                    .custom_formatter(|v, _| {
                        if v >= DECAY_INSTANT as f64 {
                            "sofort".into()
                        } else {
                            format!("{v:.0} dB/s")
                        }
                    })
                    .custom_parser(|t| {
                        let t = t.trim().trim_end_matches("dB/s").trim();
                        if t.eq_ignore_ascii_case("sofort") {
                            Some(DECAY_INSTANT as f64)
                        } else {
                            t.parse().ok()
                        }
                    }),
                rail,
            );
            ui.end_row();
            // bei der Dichte keine Füllung (die Dichte ist selbst die Fläche)
            if !c.density {
                ui.label("  Füllung")
                    .on_hover_text("Fläche unter der Live-Kurve; 0 % = keine Füllung");
                value_slider(
                    ui,
                    egui::Slider::new(&mut c.fill_alpha, 0.0..=0.8)
                        .custom_formatter(|v, _| format!("{:.0} %", v * 100.0)),
                    rail,
                );
                c.fill = c.fill_alpha > 0.005;
                ui.end_row();
            }
            ui.label("Peak-Hold");
            ui.horizontal(|ui| {
                ui.checkbox(&mut c.show_peak, "");
                ui.color_edit_button_srgb(&mut c.color_peak);
            });
            ui.end_row();
            ui.label("Mittelwert");
            ui.horizontal(|ui| {
                ui.checkbox(&mut c.show_avg, "");
                ui.color_edit_button_srgb(&mut c.color_avg);
            });
            ui.end_row();
            ui.label("Pegelbereich");
            db_range(ui, &mut self.spectrum.lo_db, &mut self.spectrum.hi_db);
            ui.end_row();
            ui.label("Pegel-Offset").on_hover_text(
                "Wird zu den SDR-Werten addiert, um sie grob auf dBm zu kalibrieren (gilt je Quelle)",
            );
            let key = self.src.offset_key().to_string();
            let key = key.as_str();
            let mut off = c.offset_for(key);
            ui.horizontal(|ui| {
                if value_field(
                    ui,
                    egui::DragValue::new(&mut off)
                        .range(-200.0..=200.0)
                        .speed(0.5)
                        .suffix(" dB"),
                )
                .changed()
                {
                    c.offsets.insert(key.into(), off);
                }
                // Platzhalter wie das „…“ im Pegelbereich: „Auto“ steht unter dem oberen Wert
                let h = ui.spacing().interact_size.y;
                ui.add_sized([DOTS_W, h], egui::Label::new(""));
                auto = ui
                    .add_sized([VALUE_W, h], egui::Button::new("Auto"))
                    .on_hover_text(
                        "Auto-Pegel: Spektrum und Wasserfall auf Rauschboden und stärkste Signale \
                         einstellen",
                    )
                    .clicked();
            });
            ui.end_row();
            ui.label("Auto-Pegel").on_hover_text(
                "Spektrum und Wasserfall auf Rauschboden und stärkste Signale einstellen",
            );
            ui.checkbox(&mut c.auto_levels, "nach dem Start");
            ui.end_row();
        });
        if auto {
            self.auto_levels();
        }
        if self.spectrum.hi_db < self.spectrum.lo_db + 10.0 {
            self.spectrum.hi_db = self.spectrum.lo_db + 10.0;
        }
    }

    fn waterfall_section(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.cfg;
        grid(ui, "wasserfall", |ui| {
            ui.label("Anzeigen");
            ui.checkbox(&mut c.show_waterfall, "");
            ui.end_row();
            ui.label("Farbskala");
            let cur = crate::waterfall::COLORMAPS
                .iter()
                .find(|(k, _)| *k == c.colormap)
                .map_or("Klassisch", |(_, l)| l);
            egui::ComboBox::from_id_salt("farbskala")
                .selected_text(cur)
                .show_ui(ui, |ui| {
                    for (k, l) in crate::waterfall::COLORMAPS {
                        ui.selectable_value(&mut c.colormap, k.to_string(), l);
                    }
                });
            ui.end_row();
            ui.label("Zeilen").on_hover_text(
                "Länge des Verlaufs; eine Zeile je 40 ms. Ändern leert den Wasserfall.",
            );
            let rail = rail_w(ui);
            value_slider(
                ui,
                egui::Slider::new(&mut c.wf_rows, WF_ROWS_MIN..=WF_ROWS_MAX)
                    .logarithmic(true)
                    .custom_formatter(|v, _| format!("{v:.0} ({:.0} s)", v * ROW_INTERVAL)),
                rail,
            );
            ui.end_row();
            ui.label("Farben");
            db_range(ui, &mut self.waterfall.lo_db, &mut self.waterfall.hi_db);
            ui.end_row();
        });
        if self.waterfall.hi_db < self.waterfall.lo_db + 5.0 {
            self.waterfall.hi_db = self.waterfall.lo_db + 5.0;
        }
    }

    fn window_section(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.cfg;
        grid(ui, "fenster", |ui| {
            ui.label("Skalierung")
                .on_hover_text("Grösse der ganzen Oberfläche; auch mit Strg + / Strg − / Strg 0");
            let mut scale = c.ui_scale;
            egui::ComboBox::from_id_salt("skalierung")
                .selected_text(format!("{:.0} %", scale * 100.0))
                .show_ui(ui, |ui| {
                    for p in [80, 90, 100, 110, 125, 150, 175, 200, 250] {
                        let v = p as f32 / 100.0;
                        if ui
                            .selectable_label((scale - v).abs() < 0.005, format!("{p} %"))
                            .clicked()
                        {
                            scale = v;
                        }
                    }
                });
            if (scale - c.ui_scale).abs() > 1e-4 {
                c.ui_scale = scale;
                ui.ctx().set_zoom_factor(scale);
            }
            ui.end_row();
            ui.label("Bilder/s")
                .on_hover_text("Weniger Bilder/s senken die CPU-Last fast linear");
            ui.horizontal(|ui| {
                for f in [25, 15, 10, 5] {
                    ui.selectable_value(&mut c.fps, f, f.to_string());
                }
            });
            ui.end_row();
        });
    }

    /// Darstellungs-Einstellungen auf Spektrum und Wasserfall übertragen
    fn apply_display(&mut self) {
        let c = &self.cfg;
        let col = |v: [u8; 3]| Color32::from_rgb(v[0], v[1], v[2]);
        self.spectrum.fill = c.fill && c.fill_alpha > 0.005 && !c.density;
        self.density.persist_s = c.density_persist;
        self.spectrum.fill_alpha = c.fill_alpha;
        self.spectrum.show_live = c.show_live;
        self.spectrum.live_color = col(c.color_live);
        self.spectrum.peak_color = col(c.color_peak);
        self.spectrum.avg_color = col(c.color_avg);
        self.waterfall
            .set_rows(c.wf_rows.clamp(WF_ROWS_MIN, WF_ROWS_MAX));
        self.waterfall.set_colormap(&c.colormap);
        // Offset geändert (oder andere Quelle): vorhandene Daten mitverschieben
        let off = c.offset_for(self.src.offset_key());
        let d = off - self.offset;
        if d != 0.0 {
            self.offset = off;
            for v in [
                &mut self.live,
                &mut self.target,
                &mut self.avg,
                &mut self.peak,
                &mut self.tick_max,
            ] {
                for x in v.iter_mut() {
                    *x += d;
                }
            }
            self.waterfall.shift(d);
            self.density.reset(self.grid.n);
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
        let show_wf = self.cfg.show_waterfall;
        let spec_h = if show_wf {
            (avail.y - axis_h) * self.cfg.spec_frac.clamp(SPLIT_MIN, SPLIT_MAX)
        } else {
            avail.y - axis_h
        };

        // Spektrum
        let (resp, painter) = ui.allocate_painter(vec2(avail.x, spec_h), Sense::click_and_drag());
        let rect = resp.rect;
        let mut zoomed = self.view.interact(&resp, rect);
        self.spectrum.paint_grid(&painter, rect, &self.view);
        self.refresh_overlays();
        let ovl_on = |k: &str| self.cfg.overlays.contains(k);
        spectrum::paint_overlay_regions(&painter, rect, &self.view, &self.ovls.1, ovl_on);
        if self.cfg.density {
            let now = self.now();
            let lv = (self.spectrum.lo_db, self.spectrum.hi_db);
            self.density
                .paint(&ctx, &painter, rect, &self.view, &self.grid, lv, now);
        }
        let traces = Traces {
            live: &self.live,
            avg: self.cfg.show_avg.then_some(&self.avg[..]),
            peak: self.cfg.show_peak.then_some(&self.peak[..]),
        };
        self.spectrum
            .paint(&painter, rect, &self.view, &self.grid, traces);
        shade_outside(&painter, rect, &self.view, &self.grid);
        self.wifi
            .paint_curves(&painter, rect, &self.view, &self.spectrum, self.band);
        let ovl_on = |k: &str| self.cfg.overlays.contains(k);
        spectrum::paint_overlay_labels(&painter, rect, &self.view, &self.ovls.1, ovl_on);
        self.view.paint_drag(&painter, rect);
        if resp.clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let f = self.view.f_of(pos.x, rect);
            let hit = self
                .wifi
                .hit(f, self.spectrum.db_of(pos.y, rect), self.band);
            self.ap_action(ApAction::Select(hit));
        }
        if let Some(pos) = resp.hover_pos() {
            let f = self.view.f_of(pos.x, rect);
            let mut txt =
                spectrum::hover_text(self.band, f, Some(self.spectrum.db_of(pos.y, rect)));
            let other = overlays::describe(&self.ovls.1, f, |k| self.cfg.overlays.contains(k));
            if !other.is_empty() {
                txt += &format!("  [{}]", other.join(", "));
            }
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
        zoomed |= self.view.interact(&resp_ax, resp_ax.rect);
        spectrum::paint_freq_axis(&painter_ax, resp_ax.rect, &self.view, self.band);
        self.view.paint_drag(&painter_ax, resp_ax.rect);
        if show_wf {
            // Trennlinie unter der Achse: ziehen ändert die Höhen von Spektrum und Wasserfall
            let r = egui::Rect::from_min_size(
                resp_ax.rect.left_bottom() - vec2(0.0, 6.0),
                vec2(avail.x, 6.0),
            );
            let h = ui.interact(r, ui.scope_id().with("teiler"), Sense::click_and_drag());
            let total = (avail.y - axis_h).max(1.0);
            if h.dragged() {
                self.cfg.spec_frac = (self.cfg.spec_frac.clamp(SPLIT_MIN, SPLIT_MAX)
                    + h.drag_delta().y / total)
                    .clamp(SPLIT_MIN, SPLIT_MAX);
            }
            if h.double_clicked() {
                self.cfg.spec_frac = Settings::default().spec_frac;
            }
            let active = h.hovered() || h.dragged();
            if active {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            painter_ax.hline(
                resp_ax.rect.x_range(),
                resp_ax.rect.bottom() - 0.5,
                egui::Stroke::new(
                    if active { 2.0 } else { 1.0 },
                    Color32::from_gray(if active { 160 } else { 60 }),
                ),
            );
        }

        // Wasserfall
        if show_wf {
            let h = ui.available_height().max(10.0);
            let (resp_w, painter_w) =
                ui.allocate_painter(vec2(avail.x, h), Sense::click_and_drag());
            let rect = resp_w.rect;
            zoomed |= self.view.interact(&resp_w, rect);
            self.waterfall.paint(&ctx, &painter_w, rect, &self.view);
            self.wifi
                .paint_selection(&painter_w, rect, &self.view, self.band);
            self.view.paint_drag(&painter_w, rect);
            let mark = self.paint_marks(&painter_w, rect, resp_w.hover_pos());
            if let Some(pos) = resp_w.hover_pos() {
                let f = self.view.f_of(pos.x, rect);
                let mut txt = spectrum::hover_text(self.band, f, None);
                if let Some(t) = self
                    .waterfall
                    .row_time((pos.y - rect.top()) / rect.height())
                {
                    txt += &format!("  vor {:.1} s", self.now() - t);
                }
                if let Some(b) = mark {
                    txt += &format!(
                        "\nerkannt: {} – {:.1} MHz, {:.1} MHz breit, {}, {:.0} dB",
                        b.label(),
                        b.center,
                        b.width,
                        classify::format_duration(b.duration),
                        b.peak + self.offset
                    );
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
        if zoomed {
            // Zoom = neuer Sweep-Bereich (Doppelklick: ganzes Band)
            let (lo, hi) = (self.view.lo.round(), self.view.hi.round());
            self.set_sweep_range(lo, hi, false);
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
                if self.cfg.show_waterfall { "an" } else { "aus" },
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

    /// Aktuellen Zustand in die Einstellungen übernehmen
    fn collect_settings(&mut self) {
        let l = self.levels();
        self.cfg.set_levels(self.band, l);
        self.cfg.band = self.band;
        self.cfg.source = self.src.kind.key().into();
        self.cfg.running = self.src.running();
        self.cfg.demo_rate = self.src.demo_rate;
        self.cfg.wifi = self.wifi.cfg.clone();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.cfg.e310 = self.src.e310.settings.clone();
            self.cfg.hackrf = self.src.hackrf.settings.clone();
            self.cfg.uhd = self.src.uhd.settings.clone();
        }
    }
}

impl eframe::App for WdApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let t_start = Instant::now();
        let ctx = ui.ctx().clone();
        // Skalierung: auch über Strg +/−/0 (egui) änderbar → mitspeichern
        self.cfg.ui_scale = ctx.zoom_factor();
        let now = self.now();
        if self.restart_at.is_some_and(|t| now >= t) {
            if self.src.running() {
                self.start_source();
            }
            self.restart_at = None;
        }
        self.advance(&ctx, now);

        egui::Panel::top("werkzeuge").show(ui, |ui| self.toolbar(ui));
        // Seitenleiste vor den unteren Bereichen: reicht so bis ganz unten
        if self.cfg.side_panel {
            egui::Panel::right("einstellungen")
                .resizable(true)
                .default_size(380.0)
                .size_range(280.0..=600.0)
                .show(ui, |ui| self.side_panel(ui));
        }
        // auch bei ausgeblendeter Seitenleiste (Offset folgt der Quelle)
        self.apply_display();
        self.wifi_remote(now);
        if self.wifi.poll(now) {
            self.clf.set_aps(&self.wifi.aps);
        }
        let aux_cfg = self.wifi.cfg.aux.clone();
        self.wifi.dev.poll(&aux_cfg, now);
        for c in self.wifi.take_outbox() {
            self.src.remote.send(&c);
        }
        if self.cfg.detect && now >= self.next_findings {
            self.next_findings = now + 0.5;
            self.findings = self.clf.findings(now);
        } else if !self.cfg.detect {
            self.findings.clear();
        }
        egui::Panel::bottom("status").show(ui, |ui| self.status(ui));

        // Tabelle innerhalb des mittleren Bereichs: ihre Trennlinie reicht so nie in die
        // Seitenleiste (bei Skalierung ≥ 125 % zeichnet egui sie sonst über die ganze Breite)
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let tp = egui::Panel::bottom("ap_tabelle")
                    .resizable(true)
                    .default_size(self.cfg.table_height)
                    .size_range(80.0..=900.0)
                    .show(ui, |ui| {
                        let now = self.now();
                        // Inhalt in einem festen Rechteck (eigene Ebene, beschnitten); das Panel
                        // belegt genau dieses Rechteck. Sonst passt sich die Höhe dem Inhalt an:
                        // fast leere Reiter schrumpfen, Scrollbereiche wachsen von Bild zu Bild.
                        let rect = ui.available_rect_before_wrap();
                        let mut child = ui
                            .new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
                        child.set_clip_rect(rect.intersect(ui.clip_rect()));
                        let a = self.wifi.bottom_ui(&mut child, self.band, now);
                        ui.advance_cursor_after_rect(rect);
                        a
                    });
                self.cfg.table_height = tp.response.rect.height();
                if let Some(a) = tp.inner {
                    self.ap_action(a);
                }
                egui::CentralPanel::default().show(ui, |ui| self.plots(ui));
            });

        self.update_stats(&ctx, now, t_start.elapsed().as_secs_f64());
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(
            1.0 / self.cfg.fps.max(1) as f64,
        ));
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if self.opts.no_save {
            return;
        }
        self.collect_settings();
        eframe::set_value(storage, eframe::APP_KEY, &self.cfg);
    }

    #[cfg(target_arch = "wasm32")]
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(&mut *self)
    }
}

/// Breiten im Quellen-Raster: Textfelder (Adresse, Seriennummer, Geräte-Args) reichen bis zum
/// rechten Rand der breitesten Einstellung darunter (gemessen im letzten Bild)
#[derive(Default)]
struct ColW {
    /// rechter Rand aus dem letzten Bild (0 = noch unbekannt)
    field: f32,
    /// rechter Rand in diesem Bild
    right: f32,
    /// Länge der Schiene des letzten Schiebereglers
    rail: f32,
}

impl ColW {
    fn track(&mut self, r: egui::Response) -> egui::Response {
        self.right = self.right.max(r.rect.max.x);
        r
    }

    /// Schieberegler; die Schiene passt sich der Breite der Seitenleiste an, damit Schiene und
    /// Wert immer hineinpassen
    fn slider(&mut self, ui: &mut egui::Ui, s: egui::Slider) -> egui::Response {
        // Platz für das Wertfeld rechts daneben
        let rail =
            (ui.available_width() - VALUE_W - ui.spacing().item_spacing.x - 2.0).clamp(50.0, 150.0);
        self.rail = rail;
        self.track(value_slider(ui, s, rail))
    }

    /// Breite eines Textfelds, das in der Zelle an der aktuellen Position beginnt
    fn text_w(&self, ui: &egui::Ui) -> f32 {
        let w = if self.field > 0.0 {
            self.field - ui.cursor().min.x
        } else {
            140.0
        };
        // nie über den sichtbaren Rand hinaus
        w.min(ui.available_width()).max(80.0)
    }
}

fn defaults_button(ui: &mut egui::Ui) -> bool {
    ui.small_button("Standardwerte").clicked()
}

/// Portnummer als gewöhnliches Textfeld (nur Ziffern, nicht mit der Maus verstellbar)
fn port_edit(ui: &mut egui::Ui, id: &str, port: &mut u16, enabled: bool) -> egui::Response {
    let id = ui.make_persistent_id(id);
    let mut t: String = ui
        .data(|d| d.get_temp(id))
        .unwrap_or_else(|| port.to_string());
    let r = ui.add_enabled(
        enabled,
        egui::TextEdit::singleline(&mut t)
            .char_limit(5)
            .desired_width(60.0),
    );
    t.retain(|c| c.is_ascii_digit());
    if r.has_focus() {
        if let Ok(p) = t.parse::<u16>()
            && p > 0
        {
            *port = p;
        }
        ui.data_mut(|d| d.insert_temp(id, t));
    } else {
        // nicht in Bearbeitung: gültigen Wert anzeigen (leere oder ungültige Eingabe verworfen)
        ui.data_mut(|d| d.remove::<String>(id));
    }
    r
}

/// Zeilen der E310Settings im Quellen-Raster
fn e310_rows(ui: &mut egui::Ui, s: &mut E310Settings, running: bool, w: &mut ColW) {
    use wd_core::e310::GainMode;
    ui.label("Adresse");
    let tw = w.text_w(ui);
    ui.add_enabled(
        !running,
        egui::TextEdit::singleline(&mut s.host).desired_width(tw),
    )
    .on_disabled_hover_text("Zum Ändern anhalten");
    ui.end_row();
    ui.label("Port");
    port_edit(ui, "e310_port", &mut s.port, !running).on_disabled_hover_text("Zum Ändern anhalten");
    ui.end_row();

    ui.label("Abtastrate");
    w.slider(
        ui,
        egui::Slider::new(&mut s.rate_msps, 2.1..=30.72)
            .suffix(" MS/s")
            .step_by(0.01),
    );
    ui.end_row();
    ui.label("Verstärkung");
    w.track(
        egui::ComboBox::from_id_salt("gain_mode")
            .selected_text(gain_mode_label(s.gain_mode))
            .show_ui(ui, |ui| {
                for m in GainMode::ALL {
                    ui.selectable_value(&mut s.gain_mode, m, gain_mode_label(m));
                }
            })
            .response,
    );
    ui.end_row();
    ui.label("RX-Gain");
    w.slider(
        ui,
        egui::Slider::new(&mut s.gain_db, -3.0..=71.0)
            .suffix(" dB")
            .step_by(1.0),
    );
    ui.end_row();
    ui.label("FFT-Größe");
    w.track(
        egui::ComboBox::from_id_salt("fft")
            .selected_text(s.fft_size.to_string())
            .show_ui(ui, |ui| {
                for n in [256, 512, 1024, 2048, 4096] {
                    ui.selectable_value(&mut s.fft_size, n, n.to_string());
                }
            })
            .response,
    );
    ui.end_row();
    ui.label("Mittelungen");
    w.slider(
        ui,
        egui::Slider::new(&mut s.averages, 1..=512).logarithmic(true),
    );
    ui.end_row();
    ui.label("Genutzte Bandbreite").on_hover_text(
        "Anteil der Abtastrate pro Schritt; der Rest (Filterflanken) wird verworfen",
    );
    w.slider(
        ui,
        egui::Slider::new(&mut s.usable, 0.3..=0.95)
            .step_by(0.05)
            .suffix(" × Rate"),
    );
    ui.end_row();
    ui.label("Einschwingzeit");
    w.slider(
        ui,
        egui::Slider::new(&mut s.settle_ms, 0.0..=20.0)
            .step_by(0.1)
            .suffix(" ms"),
    );
    ui.end_row();
    ui.label("Max. Sweeps/s")
        .on_hover_text("0 = so schnell wie möglich");
    w.slider(ui, egui::Slider::new(&mut s.max_rate, 0..=200));
    ui.end_row();
    ui.label("Max. Werte/Sweep").on_hover_text(
        "Das Gerät fasst benachbarte Werte per Maximum zusammen; die Anzeige rastert auf 1500 Punkte",
    );
    w.slider(
        ui,
        egui::Slider::new(&mut s.max_bins, 500..=16384).logarithmic(true),
    );
    ui.end_row();
    ui.label("RF-Port")
        .on_hover_text("leer = unverändert, z.B. A_BALANCED");
    // so breit wie die Schiene der Schieberegler darüber
    let sw = w.rail;
    ui.add_enabled(
        !running,
        egui::TextEdit::singleline(&mut s.rf_port).desired_width(sw),
    )
    .on_disabled_hover_text("Zum Ändern anhalten");
    ui.end_row();
}

/// Zeilen der HackrfSettings im Quellen-Raster
fn hackrf_rows(ui: &mut egui::Ui, s: &mut HackrfSettings, w: &mut ColW) {
    ui.label("Seriennummer")
        .on_hover_text("leer = erstes Gerät");
    let tw = w.text_w(ui);
    ui.add(egui::TextEdit::singleline(&mut s.serial).desired_width(tw));
    ui.end_row();
    ui.label("Bin-Breite")
        .on_hover_text("Feinere Bins kosten Sweeps/s; die Anzeige rastert ohnehin auf 1500 Punkte");
    w.track(
        egui::ComboBox::from_id_salt("hackrf_bin")
            .selected_text(format!("{} kHz", s.bin_width_hz / 1000))
            .show_ui(ui, |ui| {
                for b in [20_000, 50_000, 100_000, 200_000, 500_000, 1_000_000] {
                    ui.selectable_value(&mut s.bin_width_hz, b, format!("{} kHz", b / 1000));
                }
            })
            .response,
    );
    ui.end_row();
    ui.label("LNA (ZF)");
    w.slider(
        ui,
        egui::Slider::new(&mut s.lna_db, 0..=40)
            .step_by(8.0)
            .suffix(" dB"),
    );
    ui.end_row();
    ui.label("VGA (Basisband)");
    w.slider(
        ui,
        egui::Slider::new(&mut s.vga_db, 0..=62)
            .step_by(2.0)
            .suffix(" dB"),
    );
    ui.end_row();
    ui.label("RF-Verstärker");
    ui.checkbox(&mut s.amp, "+14 dB");
    ui.end_row();
    ui.label("Antennenspeisung")
        .on_hover_text("Nur mit aktiven Antennen/LNAs einschalten");
    ui.checkbox(&mut s.antenna_power, "an");
    ui.end_row();
}

/// Zeilen der UhdSettings im Quellen-Raster
fn uhd_rows(ui: &mut egui::Ui, s: &mut UhdSettings, running: bool, w: &mut ColW) {
    ui.label("Geräte-Args")
        .on_hover_text("leer = erstes Gerät, z.B. type=b200 oder serial=…");
    let tw = w.text_w(ui);
    ui.add_enabled(
        !running,
        egui::TextEdit::singleline(&mut s.args).desired_width(tw),
    )
    .on_disabled_hover_text("Zum Ändern anhalten");
    ui.end_row();
    ui.label("Abtastrate")
        .on_hover_text("B210: bis 61.44 MS/s über USB 3, über USB 2 höchstens ~40");
    w.slider(
        ui,
        egui::Slider::new(&mut s.rate_msps, 1.0..=wd_core::uhd::RATE_MAX_MSPS)
            .step_by(0.5)
            .suffix(" MS/s"),
    );
    // das 0,5-Raster rundet den Höchstwert sonst auf 61,5 auf
    s.rate_msps = s.rate_msps.min(wd_core::uhd::RATE_MAX_MSPS);
    ui.end_row();
    ui.label("RX-Gain");
    w.slider(
        ui,
        egui::Slider::new(&mut s.gain_db, 0.0..=76.0)
            .step_by(1.0)
            .suffix(" dB"),
    );
    ui.end_row();
    ui.label("Antenne");
    w.track(
        egui::ComboBox::from_id_salt("uhd_ant")
            .selected_text(s.antenna.clone())
            .show_ui(ui, |ui| {
                for a in ["RX2", "TX/RX"] {
                    ui.selectable_value(&mut s.antenna, a.to_string(), a);
                }
            })
            .response,
    );
    ui.end_row();
    ui.label("FFT-Größe");
    w.track(
        egui::ComboBox::from_id_salt("uhd_fft")
            .selected_text(s.fft_size.to_string())
            .show_ui(ui, |ui| {
                for n in [256, 512, 1024, 2048, 4096] {
                    ui.selectable_value(&mut s.fft_size, n, n.to_string());
                }
            })
            .response,
    );
    ui.end_row();
    ui.label("Mittelungen");
    w.slider(
        ui,
        egui::Slider::new(&mut s.averages, 1..=512).logarithmic(true),
    );
    ui.end_row();
    ui.label("Genutzte Bandbreite").on_hover_text(
        "Anteil der Abtastrate pro Schritt; der Rest (Filterflanken) wird verworfen",
    );
    w.slider(
        ui,
        egui::Slider::new(&mut s.usable, 0.3..=0.95)
            .step_by(0.05)
            .suffix(" × Rate"),
    );
    ui.end_row();
    ui.label("Einschwingzeit");
    w.slider(
        ui,
        egui::Slider::new(&mut s.settle_ms, 0.0..=20.0)
            .step_by(0.1)
            .suffix(" ms"),
    );
    ui.end_row();
    ui.label("Max. Sweeps/s")
        .on_hover_text("0 = so schnell wie möglich (kostet ein Vielfaches an CPU)");
    w.slider(ui, egui::Slider::new(&mut s.max_rate, 0..=200));
    ui.end_row();
}

/// Zeilen „Adresse“, „Token“, „Zertifikat“ (nativ) und „Verbindung“ für die Server-Verbindung
fn server_conn_rows(ui: &mut egui::Ui, r: &mut crate::remote::Remote, running: bool, w: &ColW) {
    let mut changed = false;
    ui.label("Adresse");
    let tw = w.text_w(ui);
    let resp = ui
        .add(
            egui::TextEdit::singleline(&mut r.addr)
                .hint_text(format!("host:{}", crate::proto::DEFAULT_PORT))
                .desired_width(tw),
        )
        .on_hover_text(
            "Rechner mit „wifidiver --server“, z.B. 192.168.1.5 oder host:8090\n\
             ohne TLS (--no-tls): ws://host:8090",
        );
    changed |= resp.lost_focus();
    ui.end_row();
    ui.label("Token");
    let tw = w.text_w(ui);
    let resp = ui
        .add(
            egui::TextEdit::singleline(&mut r.token)
                .password(true)
                .hint_text("aus der Ausgabe des Servers")
                .desired_width(tw),
        )
        .on_hover_text("Steht beim Start des Servers in der Ausgabe (und in ~/.local/share/wifidiver/server-token)");
    changed |= resp.lost_focus();
    ui.end_row();
    #[cfg(not(target_arch = "wasm32"))]
    if !r.pin.is_empty() {
        ui.label("Zertifikat");
        ui.horizontal(|ui| {
            ui.weak(format!("{} …", &r.pin[..r.pin.len().min(17)]))
                .on_hover_text(format!(
                    "SHA-256 des Server-Zertifikats, beim ersten Verbinden gemerkt:\n{}\n\
                     Muss mit der Ausgabe des Servers übereinstimmen.",
                    r.pin
                ));
            if ui
                .small_button("vergessen")
                .on_hover_text("Nur wenn der Server ein neues Zertifikat hat")
                .clicked()
            {
                r.pin.clear();
                changed = true;
            }
        });
        ui.end_row();
    }
    // nur bei geänderten Angaben neu verbinden
    if changed && r.settings_changed() {
        r.reconnect();
    }
    ui.label("Verbindung");
    let (t, c) = if r.connected {
        ("verbunden".to_string(), Color32::from_rgb(110, 200, 110))
    } else if !r.error.is_empty() {
        (r.error.clone(), Color32::from_rgb(224, 160, 64))
    } else if running {
        ("verbinde …".to_string(), Color32::GRAY)
    } else {
        ("getrennt (Start verbindet)".to_string(), Color32::GRAY)
    };
    ui.add(egui::Label::new(RichText::new(t).color(c)).wrap());
    ui.end_row();
}

/// Im Browser: wurde die Seite vom WifiDiver-Server ausgeliefert? Dann dessen Adresse und ein
/// Token aus der Adresszeile (`?token=…`, wird danach aus der Adresszeile entfernt).
#[cfg(target_arch = "wasm32")]
fn served_by_server() -> Option<(String, Option<String>)> {
    let w = web_sys::window()?;
    let d = w.document()?;
    d.query_selector("meta[name='wifidiver-server']").ok()??;
    let loc = w.location();
    let host = loc.host().ok()?;
    let scheme = if loc.protocol().ok()?.as_str() == "https:" {
        "wss"
    } else {
        "ws"
    };
    let token = loc.search().ok().and_then(|q| {
        q.trim_start_matches('?')
            .split('&')
            .find_map(|kv| kv.strip_prefix("token="))
            .filter(|t| !t.is_empty())
            .map(str::to_string)
    });
    if token.is_some()
        && let Ok(h) = w.history()
    {
        let path = loc.pathname().unwrap_or_else(|_| "/".into());
        let _ = h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&path));
    }
    Some((format!("{scheme}://{host}{}", crate::proto::WS_PATH), token))
}

/// Feste Breite der Wertfelder (Wert neben dem Schieberegler, dB-Felder): verstellte Werte
/// ändern so nie die Grösse
/// Ein Abfall-Schritt: höhere Zielwerte sofort, sonst höchstens um `drop` dB Richtung Ziel.
fn decay_step(live: &mut [f32], target: &[f32], drop: f32) {
    for (l, &t) in live.iter_mut().zip(target) {
        if t.is_nan() {
            continue;
        }
        *l = if l.is_nan() || t >= *l {
            t
        } else {
            t.max(*l - drop)
        };
    }
}

const VALUE_W: f32 = 84.0;
/// Breite des „…“ zwischen zwei Wertfeldern
const DOTS_W: f32 = 16.0;

/// Länge der Schiene, damit „[Wert] … [Wert]“ darunter links und rechts bündig mit dem
/// Schieberegler abschliesst
fn rail_w(ui: &egui::Ui) -> f32 {
    VALUE_W + DOTS_W + ui.spacing().item_spacing.x
}

/// Schieberegler mit Schiene `rail` und Wertfeld fester Breite
fn value_slider(ui: &mut egui::Ui, s: egui::Slider, rail: f32) -> egui::Response {
    let old = ui.spacing().clone();
    ui.spacing_mut().slider_width = rail;
    ui.spacing_mut().interact_size.x = VALUE_W;
    let r = ui.add(s);
    *ui.spacing_mut() = old;
    r
}

/// Zahlenfeld fester Breite
fn value_field(ui: &mut egui::Ui, d: egui::DragValue) -> egui::Response {
    let h = ui.spacing().interact_size.y;
    ui.add(d.min_size(egui::vec2(VALUE_W, h)))
}

/// Pegelbereich „[unten] … [oben]“ in dB
fn db_range(ui: &mut egui::Ui, lo: &mut f32, hi: &mut f32) {
    ui.horizontal(|ui| {
        value_field(
            ui,
            egui::DragValue::new(lo).range(-160.0..=0.0).suffix(" dB"),
        );
        let h = ui.spacing().interact_size.y;
        ui.add_sized([DOTS_W, h], egui::Label::new("…"));
        value_field(
            ui,
            egui::DragValue::new(hi).range(-150.0..=30.0).suffix(" dB"),
        );
    });
}

/// Zweispaltiges Raster Beschriftung | Wert
fn grid(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, add);
}

fn gain_mode_label(m: wd_core::e310::GainMode) -> &'static str {
    use wd_core::e310::GainMode;
    match m {
        GainMode::Manual => "manuell",
        GainMode::SlowAttack => "AGC langsam",
        GainMode::FastAttack => "AGC schnell",
        GainMode::Hybrid => "AGC hybrid",
    }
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

/// Bereiche außerhalb des Sweep-Bereichs abdunkeln (nur wenn er schmaler als das Band ist)
fn shade_outside(painter: &egui::Painter, rect: egui::Rect, view: &FreqView, g: &Grid) {
    let shade = Color32::from_black_alpha(140);
    let xl = view.x_of(g.lo_mhz, rect).clamp(rect.left(), rect.right());
    let xr = view.x_of(g.hi_mhz, rect).clamp(rect.left(), rect.right());
    if xl > rect.left() {
        painter.rect_filled(
            egui::Rect::from_x_y_ranges(rect.left()..=xl, rect.y_range()),
            0.0,
            shade,
        );
    }
    if xr < rect.right() {
        painter.rect_filled(
            egui::Rect::from_x_y_ranges(xr..=rect.right(), rect.y_range()),
            0.0,
            shade,
        );
    }
}

/// Sweep-Bereich für einen AP: belegte Breite mit Rand (wie in der Python-Version)
fn ap_range(center: f64, width: u32) -> (f64, f64) {
    let w = width.max(20) as f64;
    let m = (w * 0.25).max(5.0);
    (center - w / 2.0 - m, center + w / 2.0 + m)
}

#[cfg(test)]
mod tests {
    use super::decay_step;

    #[test]
    fn decay_rises_instantly_and_falls_slowly() {
        let mut live = vec![f32::NAN, -80.0, -40.0, -50.0];
        let target = [-60.0, -50.0, -90.0, f32::NAN];
        decay_step(&mut live, &target, 5.0);
        // leer → Ziel, höher → sofort, tiefer → nur 5 dB, kein Ziel → bleibt
        assert_eq!(live[0], -60.0);
        assert_eq!(live[1], -50.0);
        assert_eq!(live[2], -45.0);
        assert_eq!(live[3], -50.0);
        // nie unter das Ziel
        decay_step(&mut live, &target, 100.0);
        assert_eq!(live[2], -90.0);
        // sofort
        let mut l = vec![-40.0];
        decay_step(&mut l, &[-90.0], f32::INFINITY);
        assert_eq!(l[0], -90.0);
    }
}
