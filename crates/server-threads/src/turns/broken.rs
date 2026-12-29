//! A panic in the work that hands a thread's agent something: a message, a steer, an answer, a
//! Stop or a rollback. An error there says what the provider did. A panic says nothing: the
//! agent may have what it was sent or not, and what the session's adapter keeps of it may be half
//! changed. So the session is let go of, which ends the turn under way on it as failed, with the
//! reason, and stops the agent. The thread's next message opens a session of its own, which
//! picks the conversation up as after an idle release (`sessions`).

use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use tern_server_threads_model::turns::queue::SERVER_FAILED;

use super::Turns;
use super::start::NotStarted;
use crate::unwind::caught;

/// Why a turn did not start.
pub(super) const STARTING: &str = "The server ran into an internal error while it started this turn. Send the message again; if it keeps failing, check the server log.";
/// Why a turn a steer went into ended.
pub(super) const STEERING: &str = "The server ran into an internal error while it handed your message to the agent, and ended the turn. Send the message again; if it keeps failing, check the server log.";
/// Why a turn that was being stopped ended.
pub(super) const STOPPING: &str = "The server ran into an internal error while it stopped this turn, and closed the agent's session. Send a message to go on.";
/// Why a turn that waited for an answer ended.
pub(super) const ANSWERING: &str = "The server ran into an internal error while it handed your answer to the agent, and ended the turn. Send a message to go on.";
/// Why a turn whose events could not be taken ended.
pub(super) const REPORTING: &str = "The server ran into an internal error while it read what the agent reported, and ended the turn. Send a message to go on.";
/// Why a rollback failed.
pub(super) const ROLLING_BACK: &str = "The server ran into an internal error while it went back to this checkpoint, and may have gone back only in part. Try again; if it keeps failing, check the server log.";

/// The failure of a run cut short for `why`, which its queue does not wait on.
pub(super) fn failure(why: &str) -> Value {
    json!({ "class": "unknown", "message": why, "code": SERVER_FAILED, "retryable": null })
}

/// A turn whose start panicked.
pub(super) fn not_started() -> NotStarted {
    NotStarted {
        message: STARTING.to_owned(),
        failure: Some(failure(STARTING)),
    }
}

impl Turns {
    /// Runs `work`, which reaches the agent through the session `session_id`. When it panics, the
    /// session is let go of, and `why` is the error and what the turn it cuts short reads.
    pub(super) async fn on_session<T>(
        &self,
        session_id: &str,
        why: &'static str,
        work: impl Future<Output = T>,
    ) -> Result<T, String> {
        match caught(work).await {
            Ok(done) => Ok(done),
            Err(_) => {
                self.end_broken_session(session_id, why).await;
                Err(why.to_owned())
            }
        }
    }

    /// Lets go of a session after a panic in work on it. The runs that read its events end as
    /// they do when a provider's process goes, with `why`.
    pub(super) async fn end_broken_session(&self, session_id: &str, why: &'static str) {
        let Some(session) = self.live_session(session_id).await else {
            return;
        };
        tracing::error!(
            session = session_id,
            thread = session.thread_id,
            "ending a provider session after a panic"
        );
        // The first reason stands.
        let _ = session.broken.set(why);
        // What outlived a turn on it can never report again.
        session.lost.store(true, Ordering::SeqCst);
        self.release_session(session_id).await;
    }
}
