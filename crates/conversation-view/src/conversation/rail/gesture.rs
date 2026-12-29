//! What a trackpad's gesture over the message rail comes to in questions. A
//! mouse that reports its wheel in pixels, such as a Magic Mouse, counts as
//! one.
//!
//! Only the fingers count, and not every system tells them from the momentum
//! after they left. macOS says when they do. Windows says so only once its
//! inertia is over, and Wayland never does, nor do some mice on macOS. Where
//! nothing told them apart, the speed does.

use std::time::{Duration, Instant};

use gpui_kit::*;

/// How far a gesture goes for one question, and the least time from one to the
/// next, however fast it is. Set by hand on a real trackpad, so that a flick
/// passes about as many questions as one over the text does.
pub(in crate::conversation) const QUESTION: Pixels = px(45.);
const PACE: Duration = Duration::from_millis(24);
/// How long nothing comes before a gesture has paused. What comes next is
/// another one, even where nothing says so.
pub(in crate::conversation) const PAUSE: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Gesture {
    /// When its last event came.
    heard: Option<Instant>,
    /// Whether that event was its first, so where it goes is where it began.
    begins: bool,
    /// Whether it began over the rail.
    over_rail: bool,
    /// Whether the fingers left, so the rest is momentum.
    left: bool,
    /// Whether word came of its start.
    started: bool,
    /// Whether momentum ever came after word that the fingers left. What such
    /// a trackpad sends before that is the fingers'.
    told: bool,
    speed: Speed,
    /// Whether it looks like momentum by its speed.
    slowed: bool,
    axis: OngoingScroll,
    /// How far it went since the last question.
    travel: Pixels,
    stepped: Option<Instant>,
}

/// How far an event of a gesture goes. `None` for a wheel's notch, and for a
/// finger on a touchscreen, which moves what is under it.
pub(super) fn distance(event: &ScrollEvent) -> Option<Point<Pixels>> {
    match event.delta {
        ScrollDelta::Pixels(distance) if event.source == ScrollSource::Pointer => Some(distance),
        _ => None,
    }
}

impl Gesture {
    /// Follows each event in the window, over the rail or not, before anything
    /// takes it. Returns whether it is what goes on of a gesture over the rail
    /// after the fingers left, which is to move nothing.
    pub(super) fn hear(
        &mut self,
        distance: Point<Pixels>,
        phase: TouchPhase,
        now: Instant,
    ) -> bool {
        let since = self.heard.map(|last| now.duration_since(last));
        let paused = since.is_none_or(|since| since >= PAUSE);
        let begins = phase == TouchPhase::Started || phase == TouchPhase::Moved && paused;
        if begins {
            *self = Self {
                started: phase == TouchPhase::Started,
                told: self.told,
                ..Self::default()
            };
        }
        self.heard = Some(now);
        self.begins = begins;
        self.told |= self.left && phase == TouchPhase::Moved;
        self.left |= matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled);
        let since = since.filter(|_| !begins).unwrap_or_default();
        let slowed = self.speed.has_slowed(distance.y, since);
        self.slowed = slowed && !(self.started && self.told);
        self.left && self.over_rail
    }

    /// How many questions the event just heard goes on by, which is one at
    /// most, and back when negative. `None` when the gesture began elsewhere:
    /// it stays with what it scrolls, whatever the pointer has come to.
    pub(super) fn step(
        &mut self,
        mut distance: Point<Pixels>,
        phase: TouchPhase,
        now: Instant,
    ) -> Option<isize> {
        self.over_rail |= self.begins;
        if !self.over_rail {
            return None;
        }
        self.axis.filter(&mut distance, phase);
        if distance.y * self.travel.signum() < px(0.) {
            self.travel = px(0.);
        }
        self.travel += distance.y;
        let soon = self.stepped.is_some_and(|at| now.duration_since(at) < PACE);
        if soon || self.slowed || self.travel.abs() < QUESTION {
            return Some(0);
        }
        self.stepped = Some(now);
        let back = self.travel > px(0.);
        // What is over a question more is dropped, so no more of them follow
        // once the fingers slow down.
        self.travel %= QUESTION;
        Some(if back { -1 } else { 1 })
    }
}

/// How fast a gesture goes, over about its last 50ms.
#[derive(Default)]
struct Speed {
    distance: f32,
    seconds: f32,
    /// Its fastest and its slowest since it last went clearly faster.
    top: f32,
    low: f32,
}

impl Speed {
    /// Adds how far an event went `since` the one before. Returns whether the
    /// gesture has got slower and slower to half its speed, as momentum does.
    /// Fingers hardly slow down that far without going faster in between.
    fn has_slowed(&mut self, distance: Pixels, since: Duration) -> bool {
        let since = since.as_secs_f32();
        let kept = (since / -0.05).exp();
        self.distance = self.distance * kept + f32::from(distance.abs());
        self.seconds = self.seconds * kept + since;
        if self.seconds == 0. {
            return false;
        }
        let speed = self.distance / self.seconds;
        self.low = self.low.min(speed);
        if speed > self.low * 1.5 {
            (self.top, self.low) = (speed, speed);
        }
        self.top = self.top.max(speed);
        speed < self.top * 0.5
    }
}
