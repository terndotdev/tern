//! What `cancelDelegatedTask` decides from the records it reads: whether the calling session
//! still owns its thread and the modes it may cancel within (`owns`, `modes`), which task it
//! cancels (`cancelled_task`), whether a retry replays it (`replays`), the threads a cancel stops,
//! in the order it stops them, and why it refuses (`cancel_stops`), the command each Stop is
//! committed under (`stop_command_id`), and the queued runs of the task it removes
//! (`queued_cancels`).

use std::collections::HashSet;

use tern_server_projection_model::thread::Thread;

use super::follow::{FollowReads, stopped_children};
use super::{Child, Record, text};
use crate::threads::work::BoundSession;
use crate::turns::intake::Limit;

/// What checking the calling session's ownership reads.
pub trait OwnerReads {
    type Error;
    /// The provider sessions bound to the thread.
    fn bound_sessions(&mut self, thread_id: &str) -> Result<Vec<BoundSession>, Self::Error>;
    /// The provider thread with this id.
    fn provider_thread(&mut self, id: &str) -> Result<Option<Record>, Self::Error>;
}

/// Whether the session `session_id` of `instance_id` still owns `owner`, the thread `thread_id`
/// read under the writer: the thread is neither deleted nor archived, runs on that instance, has
/// a provider thread, keeps the session bound and not stopped or failed, and its provider thread
/// is the thread's on that session. The sessions are read only for a thread that may still be
/// owned, and the provider thread only once the session is found bound.
pub fn owns<R: OwnerReads>(
    reads: &mut R,
    thread_id: &str,
    owner: &Thread,
    session_id: &str,
    instance_id: &str,
) -> Result<bool, R::Error> {
    let Some(id) = owner.text("activeProviderThreadId") else {
        return Ok(false);
    };
    if owner.deleted() || owner.archived() || owner.provider_instance_id() != Some(instance_id) {
        return Ok(false);
    }
    let bound = reads.bound_sessions(thread_id)?.iter().any(|binding| {
        binding.id == session_id
            && binding.provider_instance_id == instance_id
            && !matches!(binding.status.as_str(), "stopped" | "error")
    });
    if !bound {
        return Ok(false);
    }
    Ok(reads.provider_thread(id)?.is_some_and(|provider| {
        text(&provider, "appThreadId") == Some(thread_id)
            && text(&provider, "providerInstanceId") == Some(instance_id)
            && text(&provider, "providerSessionId") == Some(session_id)
    }))
}

/// The modes `owner` runs in, which bound what it may delegate and cancel. `None` when it records
/// either one not.
pub fn modes(owner: &Thread) -> Option<Limit> {
    Some(Limit {
        runtime_mode: owner.text("runtimeMode")?.to_owned(),
        interaction_mode: owner.text("interactionMode")?.to_owned(),
    })
}

/// The task a cancel ends, of the parent's `tasks`: the one with this id that the parent
/// delegated (`app_owned`) to `child_id`.
pub fn cancelled_task(tasks: Vec<Record>, task_id: &str, child_id: &str) -> Option<Record> {
    tasks.into_iter().find(|task| {
        text(task, "id") == Some(task_id)
            && text(task, "origin") == Some("app_owned")
            && text(task, "childThreadId") == Some(child_id)
    })
}

/// Whether a receipt the cancel's command id already has replays the cancel: only the child's
/// accepted Stop does. Any other means the id was used for something else.
pub fn replays(receipt_thread_id: &str, status: &str, command_type: &str, child_id: &str) -> bool {
    receipt_thread_id == child_id && status == "accepted" && command_type == "thread.stop"
}

/// The command a cancel's Stop of `target` is committed under: the cancel's own id (`id`) for the
/// task's child, whose Stop carries the cancel's marker, and one derived from it for each
/// delegate under it.
pub fn stop_command_id(id: &str, target: &str, child_id: &str) -> String {
    if target == child_id {
        id.to_owned()
    } else {
        format!("{id}:stop:{target}")
    }
}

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
