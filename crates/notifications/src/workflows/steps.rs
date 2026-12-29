//! Which agents of a server's workflow runs tell the user that they ask for
//! something.
//!
//! - The agent of a step works in a thread of its own that no thread list has,
//!   so what it asks is told here, and a click opens the thread, where the user
//!   answers.
//! - Nothing else of a step tells the user: how it ends is for the run to tell,
//!   which pauses when it needs them ([`super::Need`]).
//! - A subagent of a step's agent names the run too, but tells its parent's
//!   view, as every subagent does.

use tern_protocol::ids::WorkflowRunId;
use tern_protocol::shell::{ThreadShell, WorkflowOrigin};
use tern_protocol::workflow::WorkflowRun;

use super::{News, WorkflowNotifier, subject};
use crate::asks::{Ask, Asks};
use crate::kind_of;

/// Remembers what the agents of one server's runs ask.
#[derive(Debug, Default)]
pub(super) struct Steps {
    asks: Asks,
    /// Whether the threads are those the server sent on this connection.
    are_sent: bool,
}

impl WorkflowNotifier {
    /// Takes in whether the server sent all its threads on the connection that
    /// is up. Until then they can be those of the server that was at its address
    /// before, which say nothing of what is open on this one.
    pub fn threads_sent(&mut self, are_sent: bool) {
        self.steps.are_sent = are_sent;
    }

    /// Takes in the server's `threads`, or `None` while it has not said which
    /// runs it has, as when another one took its place. `run` finds the run that
    /// a thread names, if this server has it. Until it does, and once that has
    /// ended, its agents tell nothing.
    pub fn observe_steps<'a>(
        &mut self,
        threads: Option<&'a [ThreadShell]>,
        run: impl Fn(&WorkflowOrigin) -> Option<&'a WorkflowRun>,
        is_muted: impl Fn(&WorkflowRunId) -> bool,
    ) -> News {
        let Steps { asks, are_sent } = &mut self.steps;
        let threads = threads.filter(|_| *are_sent || asks.has_begun());
        let open = threads.map(|threads| {
            threads.iter().filter_map(|thread| {
                let request = thread.pending_runtime_request.as_ref()?;
                let is_step = thread.lineage.workflow_step == Some(true);
                let gone = thread.archived_at.is_some() || thread.deleted_at.is_some();
                let origin = thread.workflow_run.as_ref();
                let run = run(origin.filter(|_| is_step && !gone)?)?;
                let ended = run.status.has_ended() || run.ended_at.is_some();
                (!ended).then(|| Ask {
                    thread: &thread.id,
                    request: &request.id,
                    kind: kind_of(request),
                    // The thread's title has the run's, which can be a prompt.
                    body: subject(run),
                    muted: is_muted(&run.run_id),
                })
            })
        });
        asks.observe(open)
    }
}

#[cfg(test)]
mod tests;
