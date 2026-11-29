//! Signalverlauf: Pegel je BSSID über ein rollierendes Zeitfenster.

use std::collections::{HashMap, VecDeque};

use eframe::egui::{
    self, Align2, Color32, FontId, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, pos2, vec2,
};
use wd_core::wifi::{AccessPoint, Mac};

use crate::wifi::ap_color;

/// Wählbare Zeitfenster in Sekunden
pub const WINDOWS: [u32; 5] = [60, 120, 300, 600, 1800];
/// Längstes Fenster: so lange werden Werte aufbewahrt
const KEEP_S: f64 = 1800.0;
const DB_LO: f32 = -100.0;
const DB_HI: f32 = -20.0;

/// Messwerte einer BSSID: (Zeit in s, Pegel in dBm)
type Series = VecDeque<(f64, f32)>;

#[derive(Default)]
pub struct History {
    data: HashMap<Mac, Series>,
}

impl History {
    /// Ergebnisse eines Scans anhängen
    pub fn add_scan(&mut self, aps: &[AccessPoint], now: f64) {
        for ap in aps {
            self.data
                .entry(ap.bssid)
                .or_default()
                .push_back((now, ap.signal_dbm));
        }
        self.data.retain(|_, dq| {
            while dq.front().is_some_and(|&(t, _)| t < now - KEEP_S) {
                dq.pop_front();
            }
            !dq.is_empty()
        });
    }

    /// Zusätzliche Pegelwerte (z.B. aus Beacons im Monitormodus) für bekannte BSSIDs
    pub fn add_samples(&mut self, samples: &[(f64, Mac, f32)]) {
        for &(t, m, v) in samples {
            if let Some(dq) = self.data.get_mut(&m) {
                dq.push_back((t, v));
            }
        }
    }

    /// BSSIDs ohne Verlauf mit einem ersten Wert anlegen (Monitormodus liefert den Rest)
    pub fn add_scan_missing(&mut self, aps: &[AccessPoint], now: f64) {
        for ap in aps {
            self.data
                .entry(ap.bssid)
                .or_insert_with(|| VecDeque::from([(now, ap.signal_dbm)]));
        }
    }

    pub fn clear(&mut self) {
        self.data.clear();
    }

    /// Zeichnen. `visible` liefert für eine BSSID den Anzeigenamen, wenn sie gezeigt werden soll.
    /// Gibt die BSSID zurück, deren Kurve angeklickt wurde (`Some(None)` = Klick ins Leere).
    pub fn ui(
        &self,
        ui: &mut egui::Ui,
        now: f64,
        window_s: f64,
        selected: Option<Mac>,
        visible: impl Fn(Mac) -> Option<String>,
    ) -> Option<Option<Mac>> {
        let (resp, painter) = ui.allocate_painter(ui.available_size(), Sense::click());
        let full = resp.rect;
        let plot = Rect::from_min_max(full.min + vec2(48.0, 20.0), full.max - vec2(12.0, 24.0));
        if plot.width() < 40.0 || plot.height() < 30.0 {
            return None;
        }
        painter.rect_filled(full, 0.0, Color32::from_gray(14));
        axes(&painter, plot, window_s);

        let x_of = |t: f64| plot.right() - ((now - t) / window_s) as f32 * plot.width();
        let y_of = |db: f32| {
            plot.bottom() - ((db - DB_LO) / (DB_HI - DB_LO)).clamp(0.0, 1.0) * plot.height()
        };
        let clip = painter.with_clip_rect(plot.expand(4.0));

        // sichtbare Kurven; ausgewählte zuletzt (oben)
        let mut curves: Vec<(Mac, String, &Series)> = self
            .data
            .iter()
            .filter_map(|(m, dq)| visible(*m).map(|n| (*m, n, dq)))
            .collect();
        curves.sort_by_key(|(m, _, _)| (Some(*m) == selected, m.0));
        let hover = resp.hover_pos().filter(|p| plot.expand(4.0).contains(*p));
        let mut nearest: Option<(f32, Mac, &str, f32, f64)> = None;
        for (m, name, dq) in &curves {
            let sel = Some(*m) == selected;
            let col = if selected.is_none() || sel {
                ap_color(m)
            } else {
                ap_color(m).gamma_multiply(0.45)
            };
            let pts: Vec<Pos2> = dq
                .iter()
                .filter(|&&(t, _)| t >= now - window_s - 10.0)
                .map(|&(t, db)| pos2(x_of(t), y_of(db)))
                .collect();
            if pts.is_empty() {
                continue;
            }
            if pts.len() >= 2 {
                clip.add(Shape::line(
                    pts.clone(),
                    Stroke::new(if sel { 3.0 } else { 1.5 }, col),
                ));
            }
            for p in &pts {
                clip.circle_filled(*p, if sel { 2.5 } else { 1.8 }, col);
            }
            if sel && let Some(last) = pts.last() {
                clip.text(
                    *last + vec2(-4.0, -6.0),
                    Align2::RIGHT_BOTTOM,
                    name,
                    FontId::proportional(12.0),
                    Color32::WHITE,
                );
            }
            if let Some(h) = hover {
                for (p, &(t, db)) in pts
                    .iter()
                    .zip(dq.iter().filter(|&&(t, _)| t >= now - window_s - 10.0))
                {
                    let d = p.distance(h);
                    if d < 12.0 && nearest.is_none_or(|n| d < n.0) {
                        nearest = Some((d, *m, name.as_str(), db, now - t));
                    }
                }
            }
        }
        if curves.is_empty() {
            painter.text(
                plot.center(),
                Align2::CENTER_CENTER,
                "Noch keine Messwerte (oder alle Netze ausgefiltert)",
                FontId::proportional(13.0),
                Color32::from_gray(140),
            );
        }
        if let Some((_, m, name, db, age)) = nearest {
            painter.text(
                plot.right_top() + vec2(-6.0, 4.0),
                Align2::RIGHT_TOP,
                format!("{name}  [{m}]  {db:.0} dBm  vor {age:.0} s"),
                FontId::proportional(12.0),
                Color32::WHITE,
            );
        }
        clicked(&resp, nearest.map(|n| n.1))
    }
}

fn clicked(resp: &Response, nearest: Option<Mac>) -> Option<Option<Mac>> {
    resp.clicked().then_some(nearest)
}

fn axes(painter: &Painter, plot: Rect, window_s: f64) {
    let grid = Stroke::new(1.0, Color32::from_gray(40));
    let label = Color32::from_gray(150);
    let font = FontId::proportional(11.0);
    let mut db = DB_LO;
    while db <= DB_HI {
        let y = plot.bottom() - (db - DB_LO) / (DB_HI - DB_LO) * plot.height();
        painter.hline(plot.x_range(), y, grid);
        painter.text(
            pos2(plot.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            format!("{db:.0}"),
            font.clone(),
            label,
        );
        db += 10.0;
    }
    let step = match window_s as u32 {
        0..=60 => 10.0,
        61..=120 => 20.0,
        121..=300 => 60.0,
        301..=600 => 120.0,
        _ => 300.0,
    };
    let mut s = 0.0;
    while s <= window_s + 0.1 {
        let x = plot.right() - (s / window_s) as f32 * plot.width();
        painter.vline(x, plot.y_range(), grid);
        let txt = if s == 0.0 {
            "jetzt".to_string()
        } else if s >= 120.0 {
            format!("-{:.0} min", s / 60.0)
        } else {
            format!("-{s:.0} s")
        };
        // äusserste Beschriftung links bündig, damit sie nicht abgeschnitten wird
        let align = if s + step > window_s + 0.1 {
            Align2::LEFT_TOP
        } else {
            Align2::CENTER_TOP
        };
        painter.text(
            pos2(x, plot.bottom() + 4.0),
            align,
            txt,
            font.clone(),
            label,
        );
        s += step;
    }
    painter.text(
        pos2(plot.left() - 6.0, plot.top() - 9.0),
        Align2::RIGHT_BOTTOM,
        "dBm",
        font,
        label,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use wd_core::wifi::demo::DemoWifi;

    #[test]
    fn keeps_window() {
        let mut h = History::default();
        let mut d = DemoWifi::default();
        h.add_scan(&d.scan(), 0.0);
        h.add_scan(&d.scan(), 100.0);
        let n = h.data.len();
        assert!(n > 0);
        assert!(h.data.values().all(|q| q.len() == 2));
        h.add_scan(&d.scan(), KEEP_S + 50.0);
        assert!(h.data.values().all(|q| q.len() == 2)); // erster Wert verworfen
        h.add_scan(&[], 3.0 * KEEP_S);
        assert!(h.data.is_empty());
    }
}
