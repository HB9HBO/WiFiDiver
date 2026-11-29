use eframe::egui::{Color32, Painter, Rect, Response, Stroke, StrokeKind};
use wd_core::Band;

/// Sichtbarer Frequenzbereich, gemeinsam für Spektrum und Wasserfall; entspricht dem Sweep-Bereich.
#[derive(Clone, Copy, Debug)]
pub struct FreqView {
    pub lo: f64,
    pub hi: f64,
    pub full_lo: f64,
    pub full_hi: f64,
    /// Bereich, der gerade mit der Maus markiert wird (Start, aktuell) in MHz
    drag: Option<(f64, f64)>,
}

impl FreqView {
    /// Kleinster Ausschnitt in MHz
    const MIN_SPAN: f64 = wd_core::band::MIN_SPAN_MHZ;

    pub fn new(lo: f64, hi: f64) -> Self {
        Self {
            lo,
            hi,
            full_lo: lo,
            full_hi: hi,
            drag: None,
        }
    }

    pub fn for_band(b: Band) -> Self {
        let (lo, hi) = b.range_mhz();
        Self::new(lo, hi)
    }

    pub fn span(&self) -> f64 {
        self.hi - self.lo
    }

    pub fn x_of(&self, f: f64, rect: Rect) -> f32 {
        rect.left() + ((f - self.lo) / self.span()) as f32 * rect.width()
    }

    pub fn f_of(&self, x: f32, rect: Rect) -> f64 {
        self.lo + ((x - rect.left()) / rect.width()) as f64 * self.span()
    }

    pub fn reset(&mut self) {
        self.lo = self.full_lo;
        self.hi = self.full_hi;
    }

    /// Auf `lo..hi` zoomen (mindestens [`Self::MIN_SPAN`], innerhalb des Bandes)
    pub fn zoom_to(&mut self, lo: f64, hi: f64) {
        let (lo, hi) = (lo.min(hi), lo.max(hi));
        let full = self.full_hi - self.full_lo;
        let span = (hi - lo).clamp(Self::MIN_SPAN, full);
        let c = ((lo + hi) / 2.0).clamp(self.full_lo + span / 2.0, self.full_hi - span / 2.0);
        self.lo = c - span / 2.0;
        self.hi = c + span / 2.0;
    }

    /// Maus auf einer Fläche auswerten: Ziehen = Bereich markieren und darauf zoomen,
    /// Doppelklick = ganzes Band. Kein Verschieben, kein Mausrad: die Ansicht ist immer der
    /// Sweep-Bereich. Gibt `true` zurück, wenn sich der Ausschnitt geändert hat.
    pub fn interact(&mut self, resp: &Response, rect: Rect) -> bool {
        let before = (self.lo, self.hi);
        if resp.double_clicked() {
            self.drag = None;
            self.reset();
        }
        let f_at = |v: &Self, x: f32| v.f_of(x.clamp(rect.left(), rect.right()), rect);
        if resp.drag_started()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let f = f_at(self, p.x);
            self.drag = Some((f, f));
        }
        if resp.dragged()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let f = f_at(self, p.x);
            if let Some(d) = self.drag.as_mut() {
                d.1 = f;
            }
        }
        if resp.drag_stopped()
            && let Some((a, b)) = self.drag.take()
        {
            // sehr kleine Bewegung = kein Zoom (versehentliches Ziehen beim Klicken)
            if (self.x_of(a, rect) - self.x_of(b, rect)).abs() >= 6.0 {
                self.zoom_to(a, b);
            }
        }
        before != (self.lo, self.hi)
    }
}

impl FreqView {
    /// Markierten Bereich (während des Ziehens) hervorheben
    pub fn paint_drag(&self, painter: &Painter, rect: Rect) {
        let Some((a, b)) = self.drag else { return };
        let (x0, x1) = (self.x_of(a.min(b), rect), self.x_of(a.max(b), rect));
        let r = Rect::from_x_y_ranges(x0.max(rect.left())..=x1.min(rect.right()), rect.y_range());
        painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(120, 170, 255, 40));
        painter.rect_stroke(
            r,
            0.0,
            Stroke::new(1.0, Color32::from_rgb(120, 170, 255)),
            StrokeKind::Inside,
        );
    }
}

/// Kanalnummer in der Nähe von `f` (±2.5 MHz) oder `None`
pub fn channel_at(band: Band, f: f64) -> Option<u32> {
    band.channels()
        .into_iter()
        .find(|&ch| (band.channel_freq(ch) - f).abs() <= 2.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_to_range() {
        let mut v = FreqView::new(2400.0, 2500.0);
        v.zoom_to(2450.0, 2430.0);
        assert_eq!((v.lo, v.hi), (2430.0, 2450.0));
        v.zoom_to(2440.0, 2441.0); // kleiner als MIN_SPAN
        assert_eq!((v.lo, v.hi), (2438.0, 2443.0));
        v.zoom_to(2380.0, 2420.0); // nicht über den Bandrand
        assert_eq!((v.lo, v.hi), (2400.0, 2440.0));
        v.reset();
        assert_eq!((v.lo, v.hi), (2400.0, 2500.0));
    }

    #[test]
    fn channels() {
        assert_eq!(channel_at(Band::B2g4, 2437.5), Some(6));
        assert_eq!(channel_at(Band::B2g4, 2490.0), None);
    }
}
