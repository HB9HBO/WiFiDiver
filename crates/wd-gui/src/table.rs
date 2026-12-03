//! Einfache sortierbare Tabelle (Monitor-Tab): Zellen mit Text, Sortierschlüssel und Farben.

use eframe::egui::{self, Color32, RichText, Sense};
use egui_extras::{Column, TableBuilder};

#[derive(Clone, Debug, PartialEq, PartialOrd)]
pub enum Key {
    Num(f64),
    Text(String),
}

#[derive(Clone, Debug)]
pub struct Cell {
    pub text: String,
    pub key: Key,
    pub fg: Option<Color32>,
    pub bg: Option<Color32>,
}

impl Cell {
    /// Text, sortiert nach Text (ohne Gross-/Kleinschreibung)
    pub fn text(t: impl Into<String>) -> Self {
        let text = t.into();
        Self {
            key: Key::Text(text.to_lowercase()),
            text,
            fg: None,
            bg: None,
        }
    }

    /// Text, sortiert nach Zahl
    pub fn num(t: impl Into<String>, k: f64) -> Self {
        Self {
            text: t.into(),
            key: Key::Num(k),
            fg: None,
            bg: None,
        }
    }

    pub fn fg(mut self, c: Color32) -> Self {
        self.fg = Some(c);
        self
    }

    pub fn bg(mut self, c: Color32) -> Self {
        self.bg = Some(c);
        self
    }
}

/// Sortierung: (Spalte, absteigend)
pub type Sort = (usize, bool);

pub struct TableResponse {
    /// angeklickte Zeile (Index nach dem Sortieren in `rows`)
    pub clicked: Option<usize>,
    pub double_clicked: Option<usize>,
}

/// Zeichnet die Tabelle; sortiert `rows` vorher nach `sort`. `selected` = hervorgehobene Zeile
/// (Index nach dem Sortieren). Die letzte Spalte füllt den Rest.
pub fn show(
    ui: &mut egui::Ui,
    id: &str,
    cols: &[(&str, f32)],
    rows: &mut [Vec<Cell>],
    sort: &mut Sort,
    selected: impl Fn(&[Cell]) -> bool,
) -> TableResponse {
    let (sc, desc) = *sort;
    rows.sort_by(|a, b| {
        let o = match (a.get(sc).map(|c| &c.key), b.get(sc).map(|c| &c.key)) {
            (Some(x), Some(y)) => x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal),
            _ => std::cmp::Ordering::Equal,
        };
        if desc { o.reverse() } else { o }
    });
    let mut resp = TableResponse {
        clicked: None,
        double_clicked: None,
    };
    let mut sort_click = None;
    let row_h = 20.0;
    // Text nicht markierbar: sonst fängt er den Klick ab und die Zeile wird nicht gewählt
    ui.style_mut().interaction.selectable_labels = false;
    let mut tb = TableBuilder::new(ui)
        .id_salt(id)
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .auto_shrink([false, false])
        // egui_extras nimmt sonst mindestens 200 px, auch wenn weniger sichtbar ist: die
        // Tabelle ragt dann unter die Statusleiste und kurze Listen lassen sich nicht scrollen
        .min_scrolled_height(0.0)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
    for (k, &(_, w)) in cols.iter().enumerate() {
        tb = tb.column(if k + 1 == cols.len() {
            Column::remainder().at_least(w)
        } else {
            Column::initial(w).clip(true)
        });
    }
    tb.header(row_h, |mut h| {
        for (k, &(name, _)) in cols.iter().enumerate() {
            h.col(|ui| {
                let arrow = if k == sc {
                    if desc { " v" } else { " ^" }
                } else {
                    ""
                };
                let r = ui.add(
                    egui::Label::new(RichText::new(format!("{name}{arrow}")).strong())
                        .sense(Sense::click()),
                );
                if r.clicked() {
                    sort_click = Some(k);
                }
            });
        }
    })
    .body(|body| {
        body.rows(row_h, rows.len(), |mut row| {
            let i = row.index();
            let cells = &rows[i];
            row.set_selected(selected(cells));
            for c in cells {
                row.col(|ui| {
                    if let Some(bg) = c.bg {
                        ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                    }
                    let t = RichText::new(&c.text);
                    let t = match c.fg {
                        Some(f) => t.color(f),
                        None => t,
                    };
                    ui.label(t);
                });
            }
            let r = row.response();
            if r.double_clicked() {
                resp.double_clicked = Some(i);
            } else if r.clicked() {
                resp.clicked = Some(i);
            }
        });
    });
    if let Some(k) = sort_click {
        if k == sort.0 {
            sort.1 = !sort.1;
        } else {
            *sort = (k, false);
        }
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Zeigt eine Tabelle in einem 800×300-Fenster, dreht das Mausrad und meldet, ob die erste
    /// Zeile danach noch gezeichnet wird (= nicht gescrollt).
    fn first_row_visible_after_wheel(last: &str) -> bool {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 300.0));
        let cols = [("A", 135.0), ("B", 140.0), ("C", 220.0), ("D", 150.0)];
        let mut found = true;
        for frame in 0..12 {
            let mut input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            input
                .events
                .push(egui::Event::PointerMoved(egui::pos2(300.0, 150.0)));
            if frame >= 2 {
                input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -200.0),
                    modifiers: Default::default(),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                });
            }
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let mut rows: Vec<Vec<Cell>> = (0..200)
                        .map(|i| {
                            vec![
                                Cell::text(format!("ZEILE{i:03}")),
                                Cell::text("x"),
                                Cell::text("y"),
                                Cell::text(last),
                            ]
                        })
                        .collect();
                    let mut sort = (0, false);
                    show(ui, "t", &cols, &mut rows, &mut sort, |_| false);
                });
            });
            // ohne Renderer: Texturänderungen verwerfen (sonst Debug-Assert in epaint)
            out.textures_delta.clear();
            found = out.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == "ZEILE000"),
            );
        }
        found
    }

    #[test]
    fn scrolls_with_short_last_column() {
        assert!(!first_row_visible_after_wheel("kurz"));
    }

    #[test]
    fn scrolls_with_long_last_column() {
        let long = (0..40)
            .map(|i| format!("Netz-{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        assert!(!first_row_visible_after_wheel(&long));
    }
}
