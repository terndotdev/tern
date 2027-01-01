//! Telling the server the user saw a thread, so its unread mark clears.
//!
//! Ported from `createThreadVisitTracker` in
//! `upstream/packages/client-runtime/src/state/threadVisits.ts`, without the
//! retry after a failed visit and the scheduled wakes tern does not have.

use std::time::Duration;

use tern_core::Instant;
use tern_protocol::shell::ThreadShell;

use tern_core::has_unseen_completion;

/// While a run streams, a thread's `updatedAt` moves several times a second,
/// and every visit is a command the server broadcasts to all clients.
pub const THROTTLE: Duration = Duration::from_secs(10);

/// What to do about the thread on screen after its row changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Visit {
    /// Send a visit as of this time.
    Send {
        visited_at: String,
        opened: bool,
    },
    /// Ask again after this long, with the row as it is then.
    Wait(Duration),
    Nothing,
}

/// Follows one thread while the user looks at it.
#[derive(Debug, Clone)]
pub struct VisitTracker {
    /// Opening the thread is the first visit the server hears.
    open_pending: bool,
    last_sent: Option<String>,
    last_sent_at: Option<Instant>,
}

impl Default for VisitTracker {
    fn default() -> Self {
        Self {
            open_pending: true,
            last_sent: None,
            last_sent_at: None,
        }
    }
}

impl VisitTracker {
    /// What to send for `thread` as it is at `now`.
    pub fn on_row(&mut self, thread: &ThreadShell, now: Instant) -> Visit {
        // A server that does not track visits has nothing to hear.
        let Some(last_visited) = &thread.last_visited_at else {
            return Visit::Nothing;
        };
        let updated = &thread.updated_at;
        if self.open_pending {
            self.open_pending = false;
            return self.send(updated, true, now);
        }
        // The timestamps are UTC in one fixed-width format, so text order is time order.
        let seen = last_visited
            .as_ref()
            .is_some_and(|visited| visited >= updated);
        if seen || self.last_sent.as_ref().is_some_and(|sent| sent >= updated) {
            return Visit::Nothing;
        }
        let elapsed = self
            .last_sent_at
            .map_or(THROTTLE, |at| now.saturating_duration_since(at));
        if has_unseen_completion(thread) || elapsed >= THROTTLE {
            self.send(updated, false, now)
        } else {
            Visit::Wait(THROTTLE - elapsed)
        }
    }

    fn send(&mut self, visited_at: &str, opened: bool, now: Instant) -> Visit {
        self.last_sent = Some(visited_at.to_owned());
        self.last_sent_at = Some(now);
        Visit::Send {
            visited_at: visited_at.to_owned(),
            opened,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_core::Shell;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::shell::{ShellStreamItem, ShellThreadStatus};

    fn thread() -> ThreadShell {
        let frame = include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .next()
            .unwrap();
        let messages = decode_frame(frame).unwrap();
        let [ServerMessage::Chunk { values, .. }] = messages.as_slice() else {
            panic!("expected one chunk");
        };
        let mut shell = Shell::default();
        shell.apply(serde_json::from_value::<ShellStreamItem>(values[0].clone()).unwrap());
        let mut thread = shell.threads.remove(0);
        thread.updated_at = "2026-11-30T01:00:00.000Z".into();
        thread.last_visited_at = Some(Some("2026-11-30T00:00:00.000Z".into()));
        thread
    }

    fn sent(visited_at: &str, opened: bool) -> Visit {
        Visit::Send {
            visited_at: visited_at.into(),
            opened,
        }
    }

    #[test]
    fn opening_is_the_first_visit() {
        let mut tracker = VisitTracker::default();
        let now = Instant::now();
        assert_eq!(
            tracker.on_row(&thread(), now),
            sent("2026-11-30T01:00:00.000Z", true)
        );
        // Nothing new since.
        assert_eq!(tracker.on_row(&thread(), now), Visit::Nothing);
    }

    #[test]
    fn streaming_updates_wait_for_the_throttle() {
        let mut tracker = VisitTracker::default();
        let start = Instant::now();
        let mut row = thread();
        tracker.on_row(&row, start);

        row.updated_at = "2026-11-30T01:00:01.000Z".into();
        let soon = start + Duration::from_secs(4);
        assert_eq!(
            tracker.on_row(&row, soon),
            Visit::Wait(Duration::from_secs(6))
        );
        let later = start + THROTTLE;
        assert_eq!(
            tracker.on_row(&row, later),
            sent("2026-11-30T01:00:01.000Z", false)
        );
    }

    #[test]
    fn a_finished_run_is_seen_at_once() {
        let mut tracker = VisitTracker::default();
        let start = Instant::now();
        let mut row = thread();
        tracker.on_row(&row, start);

        row.updated_at = "2026-11-30T01:00:02.000Z".into();
        row.status = ShellThreadStatus::Completed;
        row.latest_run_completed_at = Some("2026-11-30T01:00:02.000Z".into());
        assert_eq!(
            tracker.on_row(&row, start + Duration::from_secs(1)),
            sent("2026-11-30T01:00:02.000Z", false)
        );
    }

    #[test]
    fn opening_a_thread_never_visited_is_its_first_visit() {
        let mut tracker = VisitTracker::default();
        let mut row = thread();
        row.last_visited_at = Some(None);
        assert_eq!(
            tracker.on_row(&row, Instant::now()),
            sent("2026-11-30T01:00:00.000Z", true)
        );
        // Changes after it are visits too.
        row.updated_at = "2026-11-30T01:00:30.000Z".into();
        let later = Instant::now() + THROTTLE;
        assert_eq!(
            tracker.on_row(&row, later),
            sent("2026-11-30T01:00:30.000Z", false)
        );
    }

    #[test]
    fn a_server_without_visits_hears_nothing() {
        let mut tracker = VisitTracker::default();
        let mut row = thread();
        row.last_visited_at = None;
        assert_eq!(tracker.on_row(&row, Instant::now()), Visit::Nothing);
    }
}
