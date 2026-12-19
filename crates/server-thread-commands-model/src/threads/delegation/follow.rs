//! What keeps delegated tasks moving once their commands committed decides from the records it
//! reads: which events end a wake or touch a child's task (`wake_ended`, `syncs_child`), which
//! run the settlement sweep at once (`settles_soon`), what a restart left of a cohort's wake
//! (`recover_wake`), which of a thread's runs have a wake to offer (`offered_runs`), whether a
//! cohort's wake is due to be dispatched (`offer_due`), which run read a task's result
//! (`observed_run`), and which children of a thread's tasks Stop reaches (`stopped_children`,
//! `childNeedsStop`).
//!
//! The records are read through `FollowReads`, each only when the decision reaches it.

use serde_json::Value;

use super::{Reads, Record, at, run_terminal, task_ids_of, text};
use crate::threads::control;

/// What following delegated tasks reads beyond a delivery's records.
pub trait FollowReads: Reads {
    /// The thread's runs by ordinal.
    fn thread_runs(&mut self, thread_id: &str) -> Result<Vec<Record>, Self::Error>;
    /// Whether a provider thread of the thread still reports pending background tasks.
    fn background_pending(&mut self, thread_id: &str) -> Result<bool, Self::Error>;
}

/// Whether a committed event ended a run, which may end the wake it carried.
pub fn wake_ended(kind: &str, status: Option<&str>) -> bool {
    kind == "run.updated" && status.is_some_and(run_terminal)
}

/// Whether an event on a thread may give a delegated child's task its result: the end of its
/// last run, a run that waits, or work it left (background tasks its provider thread reports,
/// tasks it delegated in turn) changing.
pub fn syncs_child(kind: &str, child: bool, ended: bool, status: Option<&str>) -> bool {
    child
        && (ended
            || status == Some("waiting")
            || matches!(kind, "provider-thread.updated" | "subagent.updated"))
}

/// Whether an event runs the settlement sweep at once: a thread that settles, or leaves the list
/// (archived or deleted), may free a delegated child whose own events are all in, so upstream
/// sweeps every thread then.
pub fn settles_soon(kind: &str) -> bool {
    matches!(
        kind,
        "thread.settled" | "thread.archived" | "thread.deleted"
    )
}

/// What a restart left of the wake a cohort reserved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    /// The wake's run ended while the server was down: its end delivers the tasks.
    Finish(String),
    /// The wake's run is still under way, or names no id.
    Wait,
    /// The wake was never dispatched: offer it.
    Offer,
}

/// A cohort's wake that ended while the server was down delivers its tasks; one never dispatched
/// is dispatched. The wake message is read only when the cohort names one.
pub fn recover_wake<R: FollowReads>(
    reads: &mut R,
    thread_id: &str,
    parent_run_id: &str,
) -> Result<Recovery, R::Error> {
    let runs = reads.thread_runs(thread_id)?;
    let Some(message_id) = runs
        .iter()
        .find(|candidate| text(candidate, "id") == Some(parent_run_id))
        .and_then(|parent| at(parent, "delegatedCompletion")["delivery"]["messageId"].as_str())
    else {
        return Ok(Recovery::Offer);
    };
    let wake_run = reads
        .message(thread_id, message_id)?
        .and_then(|message| text(&message, "runId").map(str::to_owned))
        .and_then(|run_id| {
            runs.iter()
                .find(|candidate| text(candidate, "id") == Some(run_id.as_str()))
        });
    Ok(match wake_run {
        Some(wake_run) => match text(wake_run, "id") {
            Some(run_id) if text(wake_run, "status").is_some_and(run_terminal) => {
                Recovery::Finish(run_id.to_owned())
            }
            _ => Recovery::Wait,
        },
        None => Recovery::Offer,
    })
}

/// `offerDelegatedCompletionDeliveries`: the runs of `runs`, the thread's by ordinal, whose
/// cohort reserved a delivery, in that order. A run that names no id is offered nothing.
pub fn offered_runs(runs: &[Record]) -> Vec<&str> {
    runs.iter()
        .filter(|run| at(run, "delegatedCompletion")["delivery"].is_object())
        .filter_map(|run| text(run, "id"))
        .collect()
}

/// The wake `offerDelegatedCompletionDelivery` dispatches for a cohort.
#[derive(Debug, Clone, PartialEq)]
pub struct Due {
    pub message_id: String,
    pub generation: Value,
    pub task_ids: Vec<String>,
}

/// `offerDelegatedCompletionDelivery`: the wake the cohort of `parent_run_id` reserved, unless it
/// was already dispatched, or no longer can be: the thread is archived or deleted, the cohort is
/// not open, its delivery names no wake message or carries no task, or the run has no provider
/// thread. Upstream offers nothing for a cohort without a delivery, whose `messageId` is always
/// set; a delivery without one is offered nothing either, rather than a wake under an empty id.
/// The wake message is read only when nothing else rules it out.
pub fn offer_due<R: FollowReads>(
    reads: &mut R,
    thread_id: &str,
    parent_run_id: &str,
) -> Result<Option<Due>, R::Error> {
    let Some(parent) = reads.thread(thread_id)? else {
        return Ok(None);
    };
    let Some(parent_run) = reads
        .thread_runs(thread_id)?
        .into_iter()
        .find(|candidate| text(candidate, "id") == Some(parent_run_id))
    else {
        return Ok(None);
    };
    let cohort = at(&parent_run, "delegatedCompletion");
    let delivery = &cohort["delivery"];
    let task_ids = task_ids_of(delivery);
    let message_id = delivery["messageId"].as_str().unwrap_or_default();
    if parent.archived()
        || parent.deleted()
        || cohort["disposition"] != "open"
        || message_id.is_empty()
        || task_ids.is_empty()
        || at(&parent_run, "providerThreadId").is_null()
        || reads.message(thread_id, message_id)?.is_some()
    {
        return Ok(None);
    }
    Ok(Some(Due {
        message_id: message_id.to_owned(),
        generation: delivery["generation"].clone(),
        task_ids,
    }))
}

/// The run that read a task's result: the latest of the thread's runs under way on the instance
/// that read it.
pub fn observed_run(runs: &[Record], instance_id: &str) -> Option<String> {
    runs.iter()
        .filter(|run| {
            control::is_active(run) && text(run, "providerInstanceId") == Some(instance_id)
        })
        .max_by_key(|run| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0))
        .and_then(|run| text(run, "id").map(str::to_owned))
}

/// The children of a thread's delegated tasks, once each: whether it still works
/// (`childNeedsStop`) and whether it delegated tasks of its own. A child is read only the first
/// time a task names it, and its provider threads only when none of its runs works.
pub fn stopped_children<R: FollowReads>(
    reads: &mut R,
    thread_id: &str,
) -> Result<Vec<(String, bool, bool)>, R::Error> {
    let mut children: Vec<(String, bool, bool)> = Vec::new();
    for task in reads.tasks(thread_id)? {
        let (Some("app_owned"), Some(child)) =
            (text(&task, "origin"), text(&task, "childThreadId"))
        else {
            continue;
        };
        let active = matches!(
            text(&task, "status"),
            Some("pending" | "running" | "waiting")
        );
        if let Some(known) = children.iter_mut().find(|(known, _, _)| known == child) {
            known.1 |= active;
            continue;
        }
        let Some(thread) = reads.thread(child)? else {
            continue;
        };
        let runs = reads.thread_runs(child)?;
        let works = !thread.deleted()
            && (runs.iter().any(|run| {
                matches!(
                    text(run, "status"),
                    Some("preparing" | "starting" | "running" | "queued")
                ) || at(run, "delegatedCompletion")["delivery"].is_object()
            }) || reads.background_pending(child)?);
        let delegates = reads
            .tasks(child)?
            .iter()
            .any(|task| text(task, "origin") == Some("app_owned"));
        children.push((child.to_owned(), active || works, delegates));
    }
    Ok(children)
}
