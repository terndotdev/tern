//! Demand for older rows comes from an input, never a layout alone.
//! A wheel's lasts until enough rows are above the reader.
//! A fast upward drag can get a few pages ahead. Only holding the
//! top of the track moves the reader into those rows without more input.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::*;

#[derive(Default)]
pub(super) struct Paging {
    motion: Option<Instant>,
    approaching: bool,
    travel: f32,
    pages: u8,
    requested: u8,
    at_top: bool,
    repeating: bool,
    ready: Option<Rc<Cell<bool>>>,
    timer: Option<Task<()>>,
}

impl Paging {
    pub(super) fn start(&mut self) {
        *self = Self {
            motion: Some(Instant::now()),
            ..Self::default()
        };
    }

    pub(super) fn wheel(&mut self) {
        self.approaching = true;
    }

    pub(super) fn moved(&mut self, from: Pixels, to: Pixels, max: Pixels, now: Instant) {
        let Some(previous) = self.motion else {
            return;
        };
        if to > from {
            // A reversal cancels the outstanding budget but does not
            // grant another three pages in the same gesture.
            let requested = self.requested;
            self.start();
            self.requested = requested;
            return;
        }
        self.approaching = true;
        self.travel += (from - to) / max;
        let seconds = (now - previous).as_secs_f32();
        let speed = self.travel / seconds.max(0.1);
        // Average over several frames, so a batch of coalesced events does
        // not turn a moderate drag into a sprint.
        if seconds >= 0.4 {
            self.travel = 0.;
            self.motion = Some(now);
        }
        self.at_top = to == px(0.);
        if self.at_top {
            // One page waits under the pointer until it stays here.
            self.pages = 1;
        } else if to / max <= 0.35 {
            if speed >= 1.5 {
                self.pages = 3;
            } else if speed >= 0.75 {
                self.pages = self.pages.max(2);
            }
        }
    }

    pub(super) fn take_request(&mut self, near: bool) -> bool {
        if self.motion.is_none() {
            // A page too low to take the reader away from the top brings
            // the next, whether or not the wheel went on meanwhile.
            self.approaching &= near;
            return self.approaching;
        }
        let approaching = std::mem::take(&mut self.approaching);
        if approaching && near {
            self.pages = self.pages.max(1);
        }
        if self.requested >= self.pages {
            return false;
        }
        self.requested += 1;
        true
    }

    // Arm only after an older page has landed. No polling while the
    // provider is slow or once there are no more pages. The timer can
    // wake the view but only its next render can move the list.
    pub(super) fn advance(&mut self, window: &mut Window, cx: &mut App) -> bool {
        if !self.at_top {
            return false;
        }
        if self.ready.as_ref().is_some_and(|ready| ready.take()) {
            self.timer = None;
            self.repeating = true;
            self.pages = 1;
            self.requested = 0;
            return true;
        }
        if self.timer.is_none() {
            let delay = if self.repeating { 100 } else { 400 };
            let ready = self.ready.get_or_insert_default().clone();
            let view = window.current_view();
            self.timer = Some(window.spawn(cx, async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
                let _ = cx.update(|_, cx| {
                    ready.set(true);
                    cx.notify(view);
                });
            }));
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Paging, px};

    #[test]
    fn upward_speed_limits_prefetch_and_a_reversal_stops_it() {
        for (millis, expected) in [(1800, 1), (700, 2), (250, 3)] {
            let mut paging = Paging::default();
            paging.start();
            let start = paging.motion.unwrap();
            paging.moved(
                px(1000.),
                px(300.),
                px(1000.),
                start + Duration::from_millis(millis),
            );
            assert!(paging.take_request(true));
            for _ in 1..expected {
                assert!(paging.take_request(false));
            }
            assert!(!paging.take_request(true));
            paging.start();
            let now = paging.motion.unwrap();
            paging.moved(px(1000.), px(300.), px(1000.), now);
            assert!(paging.take_request(false));
            paging.moved(px(300.), px(301.), px(1000.), now);
            assert!(!paging.take_request(true));
        }
    }
}
