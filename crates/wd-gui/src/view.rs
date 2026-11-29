use eframe::egui::{Rect, Response, Ui};
use wd_core::Band;

/// Sichtbarer Frequenzbereich, gemeinsam für Spektrum und Wasserfall (Zoom/Pan synchron).
#[derive(Clone, Copy, Debug)]
pub struct FreqView {
    pub lo: f64,
    pub hi: f64,
    pub full_lo: f64,
    pub full_hi: f64,
}

impl FreqView {
    /// Kleinster Ausschnitt in MHz
    const MIN_SPAN: f64 = 2.0;
    /// So weit darf über das Band hinaus herausgezoomt werden (MHz, wie in der Python-Version)
    pub const MARGIN: f64 = 20.0;

    pub fn new(lo: f64, hi: f64) -> Self {
        Self {
            lo,
            hi,
            full_lo: lo,
            full_hi: hi,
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

    /// Um `factor` zoomen (< 1 = hinein), Frequenz `at` bleibt an ihrer Stelle.
    pub fn zoom(&mut self, factor: f64, at: f64) {
        let full = self.full_hi - self.full_lo + 2.0 * Self::MARGIN;
        let span = (self.span() * factor).clamp(Self::MIN_SPAN, full);
        let rel = (at - self.lo) / self.span();
        self.lo = at - rel * span;
        self.hi = self.lo + span;
        self.clamp();
    }

    pub fn pan(&mut self, df: f64) {
        self.lo += df;
        self.hi += df;
        self.clamp();
    }

    fn clamp(&mut self) {
        let span = self.span();
        let (lo, hi) = (self.full_lo - Self::MARGIN, self.full_hi + Self::MARGIN);
        if self.lo < lo {
            self.lo = lo;
            self.hi = self.lo + span;
        }
        if self.hi > hi {
            self.hi = hi;
            self.lo = self.hi - span;
        }
    }

    /// Maus auf einer Fläche auswerten: Rad = Zoom, Ziehen = Verschieben, Doppelklick = alles.
    /// Gibt `true` zurück, wenn sich der Ausschnitt geändert hat.
    pub fn interact(&mut self, ui: &Ui, resp: &Response, rect: Rect) -> bool {
        let before = (self.lo, self.hi);
        if resp.double_clicked() {
            self.reset();
        }
        if resp.dragged() {
            let dx = resp.drag_delta().x;
            self.pan(-(dx / rect.width()) as f64 * self.span());
        }
        if let Some(pos) = resp.hover_pos() {
            let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let mut factor = (-scroll as f64 / 200.0).exp();
            if zoom != 1.0 {
                factor /= zoom as f64;
            }
            if (factor - 1.0).abs() > 1e-6 {
                self.zoom(factor, self.f_of(pos.x, rect));
            }
        }
        before != (self.lo, self.hi)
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
    fn zoom_keeps_anchor_and_bounds() {
        let mut v = FreqView::new(2400.0, 2500.0);
        v.zoom(0.5, 2450.0);
        assert!((v.lo - 2425.0).abs() < 1e-9 && (v.hi - 2475.0).abs() < 1e-9);
        v.pan(-100.0);
        assert_eq!(v.lo, 2380.0);
        v.zoom(10.0, 2450.0);
        assert_eq!((v.lo, v.hi), (2380.0, 2520.0));
    }

    #[test]
    fn channels() {
        assert_eq!(channel_at(Band::B2g4, 2437.5), Some(6));
        assert_eq!(channel_at(Band::B2g4, 2490.0), None);
    }
}
