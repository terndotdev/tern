//! Where the wheel over a page goes when the page shares it with what holds
//! it, as a browser decides for a frame inside a page that scrolls: once for
//! each swipe, not for each of its events.
//!
//! A swipe up or down on a trackpad leans to the side now and then, most of
//! all as it starts, slows and coasts. Were each event sent where it leans, the
//! page would take those few and slide sideways under the reader while the
//! conversation scrolls.
//!
//! A swipe to the side is the page's. One up or down is the page's too where
//! the page takes it: a script of its own handles the wheel under the pointer,
//! as a map or a 3D model that zooms does, or something in it scrolls that
//! way. Only the page knows, so the swipe's first events go to it, and it
//! answers what it did with them ([`crate::page::News::Wheel`]). What holds
//! the page scrolls by all of a swipe the page left, those events included.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use tern_core::Instant;

/// How long the wheel keeps still before the next event starts another swipe,
/// where the platform does not say when one starts. A trackpad sends an event
/// every frame while it moves or coasts.
const QUIET: Duration = Duration::from_millis(300);
/// How long a page may take to say whether it takes a swipe. One busy for
/// longer leaves it, so what holds the page never stops under the reader. On
/// Linux an answer waits for the GTK loop, which runs every 16 ms, on its way
/// to the page and back.
const ANSWERS: Duration = Duration::from_millis(150);

/// Where a wheel event goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WheelTo {
    /// What holds the page, which scrolls this far, up when positive.
    Holder(f64),
    /// The page.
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

/// A [`WheelLatch`] that a page's web view sends the wheel by and that what
/// shows the page tells what the page answers.
pub type SharedWheel = Rc<RefCell<WheelLatch>>;

/// Sends each swipe one way, decided by the first of its events that moves,
/// or by the page.
#[derive(Debug, Default)]
pub struct WheelLatch {
    to: To,
    last: Option<Instant>,
    /// Whether the page answers. Until it does, a swipe up or down scrolls
    /// what holds it.
    answers: bool,
    /// When the reader last scrolled what holds the page.
    scrolled: Option<Instant>,
}

#[derive(Debug, Default)]
enum To {
    #[default]
    Undecided,
    /// The page was asked, and `held` is how far the swipe went since.
    Asked {
        since: Instant,
        held: f64,
    },
    Holder,
    Page,
}

impl WheelLatch {
    /// Where the event at `now` that moves `x` to the side and `y` up or down
    /// goes.
    pub fn route(&mut self, x: f64, y: f64, swipe: Swipe, now: Instant) -> WheelTo {
        let within = |time: Option<Instant>, limit| {
            time.is_some_and(|time| now.saturating_duration_since(time) <= limit)
        };
        let quiet = !within(self.last, QUIET);
        self.last = Some(now);
        if let To::Asked { since, held } = &mut self.to {
            *held += y;
            if within(Some(*since), ANSWERS) {
                return WheelTo::Page;
            }
            let held = *held;
            self.to = To::Holder;
            return WheelTo::Holder(held);
        }
        match swipe {
            Swipe::Starts => self.to = To::Undecided,
            // A swipe that started elsewhere scrolls what holds the page, as
            // it did until the page came under the pointer.
            Swipe::Goes if quiet => self.to = To::Holder,
            Swipe::Unknown if quiet => self.to = To::Undecided,
            Swipe::Goes | Swipe::Unknown => {}
        }
        if matches!(self.to, To::Undecided) && (x != 0. || y != 0.) {
            self.to = if x.abs() > y.abs() {
                To::Page
            } else if self.answers && !within(self.scrolled, QUIET) {
                To::Asked {
                    since: now,
                    held: y,
                }
            } else {
                // The page came under the pointer as the reader scrolled past
                // it, who goes on scrolling with the next swipe.
                To::Holder
            };
        }
        match self.to {
            To::Page | To::Asked { .. } => WheelTo::Page,
            // A web view tells swipes apart by where they start.
            To::Undecided if self.answers => WheelTo::Page,
            To::Undecided | To::Holder => WheelTo::Holder(y),
        }
    }

    /// Hears whether the page answers, which one that loads does not yet.
    pub fn answers(&mut self, answers: bool) {
        self.answers = answers;
    }

    /// Hears whether the page `took` the wheel. Gives how far what holds the
    /// page scrolls at once for a swipe the page left.
    pub fn answered(&mut self, took: bool) -> Option<f64> {
        let To::Asked { held, .. } = self.to else {
            return None;
        };
        self.to = if took { To::Page } else { To::Holder };
        (!took).then_some(held)
    }

    /// Hears that the reader scrolled what holds the page.
    pub fn scrolled(&mut self, now: Instant) {
        self.scrolled = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(16);

    /// The wheel over a page that answers.
    fn answering() -> WheelLatch {
        let mut latch = WheelLatch::default();
        latch.answers(true);
        latch
    }

    /// The ways the events of one swipe go, each a frame after the last.
    fn routes(
        latch: &mut WheelLatch,
        start: Instant,
        events: &[(f64, f64, Swipe)],
    ) -> Vec<WheelTo> {
        events
            .iter()
            .enumerate()
            .map(|(i, &(x, y, swipe))| latch.route(x, y, swipe, start + FRAME * i as u32))
            .collect()
    }

    #[test]
    fn a_swipe_the_page_left_scrolls_the_conversation_all_the_way() {
        let mut latch = answering();
        let start = Instant::now();
        let first = [
            (0., 0., Swipe::Starts),
            (-1., 6., Swipe::Goes),
            (-4., 3., Swipe::Goes),
        ];
        assert_eq!(routes(&mut latch, start, &first), [WheelTo::Page; 3]);
        // What it moved before the page answered is not lost.
        assert_eq!(latch.answered(false), Some(9.));
        let rest = [
            (-3., 1., Swipe::Goes),
            (0., 0., Swipe::Goes),
            // What coasts after the fingers lift.
            (-2., 1., Swipe::Goes),
        ];
        assert_eq!(
            routes(&mut latch, start + FRAME * 3, &rest),
            [
                WheelTo::Holder(1.),
                WheelTo::Holder(0.),
                WheelTo::Holder(1.)
            ]
        );
        // The page answers for each event it saw.
        assert_eq!(latch.answered(false), None);
    }

    #[test]
    fn a_swipe_the_page_takes_never_scrolls_the_conversation() {
        let mut latch = answering();
        let start = Instant::now();
        let first = [(0., 0., Swipe::Starts), (0., 6., Swipe::Goes)];
        assert_eq!(routes(&mut latch, start, &first), [WheelTo::Page; 2]);
        assert_eq!(latch.answered(true), None);
        let rest = [(0., 6., Swipe::Goes); 20];
        assert_eq!(
            routes(&mut latch, start + FRAME * 2, &rest),
            [WheelTo::Page; 20]
        );
        // The next swipe asks again: the pointer may be elsewhere on the page.
        let next = [(0., 0., Swipe::Starts), (0., 5., Swipe::Goes)];
        let later = start + FRAME * 30;
        assert_eq!(routes(&mut latch, later, &next), [WheelTo::Page; 2]);
        assert_eq!(latch.answered(false), Some(5.));
    }

    #[test]
    fn a_page_too_busy_to_answer_leaves_the_swipe() {
        let mut latch = answering();
        let start = Instant::now();
        let first = [(0., 0., Swipe::Starts), (0., 6., Swipe::Goes)];
        routes(&mut latch, start, &first);
        let late = start + FRAME + ANSWERS * 2;
        assert_eq!(
            routes(&mut latch, late, &[(0., 4., Swipe::Goes)]),
            [WheelTo::Holder(10.)]
        );
        // Its answer comes too late to stop the conversation.
        assert_eq!(latch.answered(true), None);
        assert_eq!(
            routes(&mut latch, late + FRAME, &[(0., 4., Swipe::Goes)]),
            [WheelTo::Holder(4.)]
        );
    }

    #[test]
    fn a_page_that_does_not_answer_yet_leaves_every_swipe_up_or_down() {
        let mut latch = WheelLatch::default();
        let swipe = [(0., 0., Swipe::Starts), (-1., 6., Swipe::Goes)];
        assert_eq!(
            routes(&mut latch, Instant::now(), &swipe),
            [WheelTo::Holder(0.), WheelTo::Holder(6.)]
        );
    }

    #[test]
    fn a_swipe_to_the_side_stays_with_the_page_as_it_leans_up_or_down() {
        let mut latch = answering();
        let swipe = [
            (0., 0., Swipe::Starts),
            (-6., 1., Swipe::Goes),
            (-3., 5., Swipe::Goes),
            (0., 0., Swipe::Goes),
        ];
        assert_eq!(
            routes(&mut latch, Instant::now(), &swipe),
            [WheelTo::Page; 4]
        );
        assert_eq!(latch.answered(false), None);
    }

    #[test]
    fn a_swipe_that_started_beside_the_page_goes_on_scrolling_the_conversation() {
        let mut latch = answering();
        let swipe = [(-5., 1., Swipe::Goes), (-5., 2., Swipe::Goes)];
        assert_eq!(
            routes(&mut latch, Instant::now(), &swipe),
            [WheelTo::Holder(1.), WheelTo::Holder(2.)]
        );
    }

    #[test]
    fn a_reader_scrolling_past_a_page_is_not_stopped_by_it() {
        let mut latch = answering();
        let start = Instant::now();
        // The conversation brought the page under the pointer.
        latch.scrolled(start);
        let turns = [(0., 20., Swipe::Unknown), (0., 20., Swipe::Unknown)];
        assert_eq!(
            routes(&mut latch, start + FRAME, &turns),
            [WheelTo::Holder(20.); 2]
        );
        let flick = [(0., 0., Swipe::Starts), (0., 8., Swipe::Goes)];
        assert_eq!(
            routes(&mut latch, start + FRAME * 4, &flick)[1],
            WheelTo::Holder(8.)
        );
        // At rest, the page is asked again.
        let later = start + QUIET * 3;
        assert_eq!(
            routes(&mut latch, later, &[(0., 20., Swipe::Unknown)]),
            [WheelTo::Page]
        );
        assert_eq!(latch.answered(true), None);
    }

    #[test]
    fn without_swipes_the_wheel_decides_again_once_it_kept_still() {
        let mut latch = answering();
        let start = Instant::now();
        let turns = [(0., 3., Swipe::Unknown), (4., 1., Swipe::Unknown)];
        routes(&mut latch, start, &turns);
        assert_eq!(latch.answered(false), Some(4.));
        let aside = [(4., 0., Swipe::Unknown), (1., 2., Swipe::Unknown)];
        let later = start + QUIET * 2;
        assert_eq!(routes(&mut latch, later, &aside), [WheelTo::Page; 2]);
        assert_eq!(latch.answered(false), None);
    }
}
