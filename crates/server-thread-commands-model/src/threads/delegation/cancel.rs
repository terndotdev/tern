//! What `cancelDelegatedTask` decides from the records it reads: the threads a cancel stops, in
//! the order it stops them, and why it refuses (`cancel_stops`), and the queued runs of the task
//! it removes (`queued_cancels`).

use std::collections::HashSet;

use super::follow::{FollowReads, stopped_children};
use super::{Child, text};
use crate::turns::intake::Limit;

/// Why a cancel stops nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unstoppable {
    /// A thread was reached twice: the delegation tree changed.
    Changed,
    /// A delegated thread is missing or unreadable.
    Unavailable,
    /// A delegated thread records no runtime or interaction mode.
    Denied,
    /// A delegated thread runs above what the caller may change: the mode (`runtime` or
    /// `interaction`) it exceeds, and the modes it runs in.
    Escalated {
        thread_id: String,
        mode: &'static str,
        runtime: String,
        interaction: String,
    },
}

/// The threads a cancel of `child_id`'s task stops, each descendant before its parent: the child,
/// and each delegate under it that still works. Every thread of the tree, including one that no
/// longer works, must stay within both `ceilings` unless it was deleted. A thread is visited once;
/// reaching one again, or the caller, refuses the cancel.
pub fn cancel_stops<R: FollowReads>(
    reads: &mut R,
    caller_id: &str,
    child_id: &str,
    ceilings: [&Limit; 2],
) -> Result<Result<Vec<String>, Unstoppable>, R::Error> {
    let mut seen = HashSet::from([caller_id.to_owned()]);
    let mut pending = vec![(child_id.to_owned(), true)];
    let mut stops = Vec::new();
    while let Some((id, stop)) = pending.pop() {
        if !seen.insert(id.clone()) {
            return Ok(Err(Unstoppable::Changed));
        }
        let Some(target) = reads.thread(&id)? else {
            return Ok(Err(Unstoppable::Unavailable));
        };
        if !target.deleted() {
            let (Some(runtime), Some(interaction)) =
                (target.text("runtimeMode"), target.text("interactionMode"))
            else {
                return Ok(Err(Unstoppable::Denied));
            };
            for ceiling in ceilings {
                if let Some(mode) = ceiling.exceeded(runtime, interaction) {
                    return Ok(Err(Unstoppable::Escalated {
                        thread_id: id,
                        mode,
                        runtime: runtime.to_owned(),
                        interaction: interaction.to_owned(),
                    }));
                }
            }
        }
        for (child, active, _) in stopped_children(reads, &id)? {
            pending.push((child, active));
        }
        if stop {
            stops.push(id);
        }
    }
    stops.reverse();
    Ok(Ok(stops))
}

/// The queued runs a cancel removes from `child`, the task's records: Stop holds queued turns for
/// Resume, but a cancel removes the task's own, those of a follow-up task, the run it names
/// (`child_run_id`) and those the parent sent. Upstream 9677111b also cancels every queued parent
/// message; this scopes that fallback to the task so another follow-up cannot lose its input.
pub fn queued_cancels(child: &Child, parent_id: &str, child_run_id: &str) -> Vec<String> {
    child
        .runs
        .iter()
        .filter(|run| text(run, "status") == Some("queued"))
        .filter_map(|run| {
            let run_id = text(run, "id")?;
            let from_parent = text(run, "userMessageId").is_some_and(|id| {
                child.messages.iter().any(|message| {
                    text(message, "id") == Some(id)
                        && text(message, "senderThreadId") == Some(parent_id)
                })
            });
            (text(run, "delegatedTaskId").is_some() || run_id == child_run_id || from_parent)
                .then(|| run_id.to_owned())
        })
        .collect()
}
