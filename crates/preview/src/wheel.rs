//! Where the wheel over a page goes when the page shares it with what holds
//! it, as a browser decides for a frame inside a page that scrolls: once for
//! each swipe, not for each of its events.
//!
//! A swipe up or down on a trackpad leans to the side now and then, most of
//! all as it starts, slows and coasts. Were each event sent where it leans, the
//! page would take those few and slide sideways under the reader while the
//! conversation scrolls.

use std::time::{Duration, Instant};

/// How long the wheel keeps still before the next event starts another swipe,
/// where the platform does not say when one starts. A trackpad sends an event
/// every frame while it moves or coasts.
const QUIET: Duration = Duration::from_millis(300);

/// Where a wheel event goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelTo {
    /// What holds the page, which scrolls up and down.
    Holder,
    /// The page, which keeps a push to the side.
    Page,
}

/// Where an event stands in its swipe, as the platform tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swipe {
    /// Fingers came down on the trackpad: a swipe starts here.
    Starts,
    /// The rest of a swipe, its end and what coasts after it.
    Goes,
    /// The platform does not say, as for a mouse wheel.
    Unknown,
}

/// Sends each swipe one way, decided by the first of its events that moves.
#[derive(Debug, Default)]
pub struct WheelLatch {
    to: Option<WheelTo>,
    last: Option<Instant>,
}

impl WheelLatch {
    /// Where the event at `now` that moves `x` to the side and `y` up or down
    /// goes.
    pub fn route(&mut self, x: f64, y: f64, swipe: Swipe, now: Instant) -> WheelTo {
        let quiet = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) > QUIET);
        self.last = Some(now);
        match swipe {
            Swipe::Starts => self.to = None,
            // A swipe that started elsewhere scrolls what holds the page, as
            // it did until the page came under the pointer.
            Swipe::Goes if quiet => self.to = Some(WheelTo::Holder),
            Swipe::Unknown if quiet => self.to = None,
            Swipe::Goes | Swipe::Unknown => {}
        }
        if self.to.is_none() && (x != 0. || y != 0.) {
            self.to = Some(if x.abs() > y.abs() {
                WheelTo::Page
            } else {
                WheelTo::Holder
            });
        }
        self.to.unwrap_or(WheelTo::Holder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ways the events of one swipe go, each `frame` after the last.
    fn routes(
        latch: &mut WheelLatch,
        start: Instant,
        events: &[(f64, f64, Swipe)],
    ) -> Vec<WheelTo> {
        let frame = Duration::from_millis(16);
        events
            .iter()
            .enumerate()
            .map(|(i, &(x, y, swipe))| latch.route(x, y, swipe, start + frame * i as u32))
            .collect()
    }

    #[test]
    fn a_swipe_up_or_down_keeps_scrolling_the_conversation_as_it_leans_aside() {
        let mut latch = WheelLatch::default();
        let swipe = [
            (0., 0., Swipe::Starts),
            (-1., 6., Swipe::Goes),
            (-4., 3., Swipe::Goes),
            (-3., 1., Swipe::Goes),
            (0., 0., Swipe::Goes),
            // What coasts after the fingers lift.
            (-2., 1., Swipe::Goes),
            (-2., 0., Swipe::Goes),
        ];
        assert_eq!(
            routes(&mut latch, Instant::now(), &swipe),
            [WheelTo::Holder; 7]
        );
    }

    #[test]
    fn a_swipe_to_the_side_stays_with_the_page_as_it_leans_up_or_down() {
        let mut latch = WheelLatch::default();
        let swipe = [
            (0., 0., Swipe::Starts),
            (-6., 1., Swipe::Goes),
            (-3., 5., Swipe::Goes),
            (0., 0., Swipe::Goes),
        ];
        assert_eq!(
            routes(&mut latch, Instant::now(), &swipe),
            [WheelTo::Holder, WheelTo::Page, WheelTo::Page, WheelTo::Page]
        );
        // The next swipe decides again.
        let next = [(0., 0., Swipe::Starts), (1., 8., Swipe::Goes)];
        let later = Instant::now() + Duration::from_millis(100);
        assert_eq!(
            routes(&mut latch, later, &next),
            [WheelTo::Holder, WheelTo::Holder]
        );
    }

    #[test]
    fn a_swipe_that_started_beside_the_page_goes_on_scrolling_the_conversation() {
        let mut latch = WheelLatch::default();
        let swipe = [(-5., 1., Swipe::Goes), (-5., 0., Swipe::Goes)];
        assert_eq!(
            routes(&mut latch, Instant::now(), &swipe),
            [WheelTo::Holder; 2]
        );
    }

    #[test]
    fn without_swipes_the_wheel_decides_again_once_it_kept_still() {
        let mut latch = WheelLatch::default();
        let start = Instant::now();
        let turns = [(0., 3., Swipe::Unknown), (4., 1., Swipe::Unknown)];
        assert_eq!(routes(&mut latch, start, &turns), [WheelTo::Holder; 2]);
        let aside = [(4., 0., Swipe::Unknown), (1., 2., Swipe::Unknown)];
        let later = start + QUIET * 2;
        assert_eq!(routes(&mut latch, later, &aside), [WheelTo::Page; 2]);
    }
}
