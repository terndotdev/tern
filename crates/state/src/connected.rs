use std::time::Instant;

use jiff::Timestamp;
use tern_core::Unique;

use super::server::Access;

/// What lasts until the connection to a server drops.
pub(super) struct Connected {
    id: Unique,
    /// Whether the server said on it what it can run.
    configured: bool,
    held: Option<Held>,
    /// When it reads the limits of its providers again by itself.
    next_read: Option<Instant>,
    /// The question to the user whether it may read a provider's usage.
    access: Option<Access>,
}

/// The first completion of a thread that waits to be told of.
struct Held {
    due: Timestamp,
    /// When that is by the clock the window waits by.
    at: Instant,
}

impl Connected {
    pub(super) fn new() -> Self {
        Self {
            id: Unique::fresh(),
            configured: false,
            held: None,
            next_read: None,
            access: None,
        }
    }

    /// Which connection it is.
    pub(super) fn id(&self) -> Unique {
        self.id
    }

    pub(super) fn configure(&mut self) {
        self.configured = true;
    }

    pub(super) fn is_configured(&self) -> bool {
        self.configured
    }

    /// Has the state look again at `due` though no thread changes until then.
    /// `now` and `time` are the same moment, by the window's clock and by the
    /// computer's.
    pub(super) fn hold(&mut self, due: Option<Timestamp>, now: Instant, time: Timestamp) {
        self.held = due.map(|due| Held {
            due,
            at: now + due.duration_since(time).unsigned_abs(),
        });
    }

    pub(super) fn plan_read(&mut self, at: Option<Instant>) {
        self.next_read = at;
    }

    pub(super) fn next_read(&self) -> Option<Instant> {
        self.next_read
    }

    pub(super) fn access(&self) -> Option<&Access> {
        self.access.as_ref()
    }

    pub(super) fn access_mut(&mut self) -> &mut Option<Access> {
        &mut self.access
    }

    pub(super) fn wakes(&self) -> Option<Instant> {
        self.held.as_ref().map(|held| held.at)
    }

    /// The time to look at the threads by, if one was due by `now`. The window's
    /// clock has the last word: the computer's may have been set back meanwhile.
    pub(super) fn is_due(&self, now: Instant, time: Timestamp) -> Option<Timestamp> {
        let held = self.held.as_ref().filter(|held| held.at <= now)?;
        Some(held.due.max(time))
    }
}
