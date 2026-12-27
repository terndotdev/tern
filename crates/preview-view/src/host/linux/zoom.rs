//! A browser tab's user zoom is relative to the scale at which its viewport
//! fits. The two can change independently, including during a gesture.

use std::cell::Cell;

use gpui_kit::TouchPhase;

pub(super) struct Zoom {
    fit: Cell<f64>,
    factor: Cell<f64>,
    gesture: Cell<Option<(f64, f64)>>,
}

impl Default for Zoom {
    fn default() -> Self {
        Self {
            fit: Cell::new(1.),
            factor: Cell::new(1.),
            gesture: Cell::default(),
        }
    }
}

impl Zoom {
    pub(super) fn fit(&self, scale: f64) -> f64 {
        self.fit.set(scale);
        self.factor.get() * scale
    }

    pub(super) fn changed(&self) -> bool {
        self.factor.get() != 1.
    }

    pub(super) fn reset(&self) -> f64 {
        self.gesture.set(None);
        self.factor.set(1.);
        self.fit.get()
    }

    pub(super) fn pinch(&self, phase: TouchPhase, delta: f32) -> Option<f64> {
        // Both XInput and Wayland report scale relative to the start. GPUI
        // gives us the difference between successive reports.
        let factor = match phase {
            TouchPhase::Started => {
                self.gesture.set(Some((self.factor.get(), 1.)));
                return None;
            }
            TouchPhase::Moved if delta.is_finite() => {
                let (start, scale) = self.gesture.get()?;
                let scale = scale + f64::from(delta);
                self.gesture.set(Some((start, scale)));
                (start * scale).clamp(0.5, 2.)
            }
            TouchPhase::Cancelled => self.gesture.take()?.0,
            TouchPhase::Ended => {
                self.gesture.set(None);
                return None;
            }
            TouchPhase::Moved => return None,
        };
        self.factor.set(factor);
        Some(self.fit.get() * factor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TouchPhase::*;

    #[test]
    fn zoom_is_local_to_a_tab_and_relative_to_its_viewport() {
        let tab = Zoom::default();
        let other = Zoom::default();
        tab.pinch(Started, 0.);
        assert_eq!(tab.pinch(Moved, 0.25), Some(1.25));
        assert_eq!(tab.pinch(Moved, 0.25), Some(1.5));
        tab.pinch(Ended, 0.);
        assert_eq!(tab.fit(0.5), 0.75);
        assert_eq!(other.pinch(Moved, 0.5), None);
        assert!(!other.changed());
        assert_eq!(tab.reset(), 0.5);
        assert!(!tab.changed());
    }

    #[test]
    fn zoom_is_bounded_and_cancel_restores_the_previous_factor() {
        let tab = Zoom::default();
        tab.pinch(Started, 0.);
        assert_eq!(tab.pinch(Moved, 4.), Some(2.));
        assert_eq!(tab.pinch(Cancelled, 0.), Some(1.));
        tab.pinch(Started, 0.);
        assert_eq!(tab.pinch(Moved, f32::NAN), None);
        assert_eq!(tab.pinch(Moved, -0.9), Some(0.5));
        tab.reset();
        assert_eq!(tab.pinch(Moved, 0.5), None);
    }
}
