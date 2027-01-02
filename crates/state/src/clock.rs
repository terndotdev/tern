use std::time::Duration;

use tern_core::Instant;

const SECOND: Duration = Duration::from_secs(1);
const HALF_MINUTE: Duration = Duration::from_secs(30);

/// What on screen counts the seconds, besides the threads at work. The window
/// tells it for as long as the parts it is read from are not in the state, and
/// each goes as its part comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// The thread panel says how many seconds ago the providers' limits were
    /// checked.
    pub limits: bool,
    /// The thread panel says how long a subagent has been at work.
    pub agents: bool,
}

/// When the times on screen are drawn again: each second while something counts
/// them, else each half minute, for the times ago.
///
/// Both ends are kept as they are set and move on only as the window wakes for one
/// that has passed. Worked out from now, they would move on with every input, and
/// with one each half second no second would ever end. While nothing counts the
/// seconds, their end is left behind, so what begins to is drawn at once.
pub(super) struct Clock {
    counts: Counts,
    second_ends: Instant,
    half_minute_ends: Instant,
    seconds: u64,
    half_minutes: u64,
}

impl Clock {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            counts: Counts {
                limits: false,
                agents: false,
            },
            second_ends: now + SECOND,
            half_minute_ends: now + HALF_MINUTE,
            seconds: 0,
            half_minutes: 0,
        }
    }

    /// Ends the second and the half minute that are over, as the window wakes.
    pub(super) fn pass(&mut self, now: Instant) {
        let second_ends = end_after(self.second_ends, SECOND, now);
        if second_ends != self.second_ends {
            self.second_ends = second_ends;
            self.seconds += 1;
        }
        let half_minute_ends = end_after(self.half_minute_ends, HALF_MINUTE, now);
        if half_minute_ends != self.half_minute_ends {
            self.half_minute_ends = half_minute_ends;
            self.half_minutes += 1;
        }
    }

    pub(super) fn count(&mut self, counts: Counts) {
        self.counts = counts;
    }

    pub(super) fn counts(&self) -> Counts {
        self.counts
    }

    /// Another number each time a second has ended, while something counts them.
    pub(super) fn seconds(&self) -> u64 {
        self.seconds
    }

    /// Another number each time a half minute has ended.
    pub(super) fn half_minutes(&self) -> u64 {
        self.half_minutes
    }

    /// When the times are drawn again next. `working` says whether a thread of any
    /// server is at work, as its row says for how long, or a conversation says so of its own.
    pub(super) fn ends(&self, working: bool) -> Instant {
        let Counts { limits, agents } = self.counts;
        if working || limits || agents {
            self.second_ends
        } else {
            self.half_minute_ends
        }
    }
}

/// `end` while it is still to come, else the next one, of those that follow it
/// at every `length`.
fn end_after(end: Instant, length: Duration, now: Instant) -> Instant {
    let Some(over) = now.checked_duration_since(end) else {
        return end;
    };
    // More than one is over after the computer slept.
    let over = Duration::from_nanos((over.as_nanos() % length.as_nanos()) as u64);
    now + length - over
}
