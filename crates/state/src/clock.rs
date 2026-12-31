use std::time::{Duration, Instant};

const SECOND: Duration = Duration::from_secs(1);
const HALF_MINUTE: Duration = Duration::from_secs(30);

/// What on screen counts the seconds. The window tells it for as long as the
/// parts it is read from are not in the state, and each goes as its part comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// A thread of any server works, and its row says for how long.
    pub threads: bool,
    /// The thread panel says how many seconds ago the providers' limits were
    /// checked.
    pub limits: bool,
    /// The thread panel says how long a subagent has been at work.
    pub agents: bool,
}

/// When the times on screen are drawn again: each second while something counts
/// them, else each half minute, for the times ago.
///
/// Both ends are kept as they are set and move on only once they have passed.
/// Worked out from now, they would move on with every input, and with one each
/// half second no second would ever end.
pub(super) struct Clock {
    counts: Counts,
    second_ends: Instant,
    half_minute_ends: Instant,
    half_minutes: u64,
}

impl Clock {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            counts: Counts {
                threads: false,
                limits: false,
                agents: false,
            },
            second_ends: now + SECOND,
            half_minute_ends: now + HALF_MINUTE,
            half_minutes: 0,
        }
    }

    /// Ends the second and the half minute that are over.
    pub(super) fn pass(&mut self, now: Instant) {
        self.second_ends = end_after(self.second_ends, SECOND, now);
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

    /// Another number each time a half minute has ended.
    pub(super) fn half_minutes(&self) -> u64 {
        self.half_minutes
    }

    /// When the times are drawn again next.
    pub(super) fn ends(&self) -> Instant {
        let Counts {
            threads,
            limits,
            agents,
        } = self.counts;
        if threads || limits || agents {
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
