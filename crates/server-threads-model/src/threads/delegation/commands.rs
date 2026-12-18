//! What the commands the delegation tools send about a task they delegated decide in the parent's
//! transaction: `delegated_task.completion-delivery.acknowledge` and `.dispose`
//! (`dispatchDelegatedTaskCompletionDeliveryResolution`), `delegated_task.wake-policy`
//! (`dispatchDelegatedTaskWakePolicy`), and the marker a cancel commits with the child's Stop
//! (`cancelDelegatedTask`).
//!
//! The records are read through `CommandReads`, each only when the decision reaches it.

use serde_json::{Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};

use super::{
    Child, Reads, Record, at, delivery_state, event, live, plan_delivery, plan_events, run_event,
    run_with_cohort, task_event, task_terminal, task_with, text, wake_detail,
};
use crate::threads::plan::{Event, Plan, Refusal};

/// How a task's delivery is resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// `task_status` read the result; the run that read it, if one was under way.
    Acknowledge { observed_by: Option<String> },
    /// A cancel ended the task, and no wake reports it.
    Dispose,
}

impl Resolution {
    pub fn command_type(&self) -> &'static str {
        match self {
            Self::Acknowledge { .. } => "delegated_task.completion-delivery.acknowledge",
            Self::Dispose => "delegated_task.completion-delivery.dispose",
        }
    }
}

/// A decided command, and whether the parent's wakes should be offered after it commits.
#[derive(Debug)]
pub struct Decided {
    pub plan: Plan,
    pub offer: bool,
}

/// What the delegation commands read beyond a delivery's records.
pub trait CommandReads: Reads {
    /// `getThread`: the stored thread, deleted ones included. `Err` when its payload cannot be
    /// written back exactly.
    fn stored_thread(
        &mut self,
        thread_id: &str,
    ) -> Result<Option<Result<Thread, Unreadable>>, Self::Error>;
    /// The child thread's records its task's progress reads, `None` when the thread is missing
    /// or unreadable.
    /// The thread's runs by ordinal.
    fn thread_runs(&mut self, thread_id: &str) -> Result<Vec<Record>, Self::Error>;
    fn child(&mut self, child_id: &str) -> Result<Option<Child>, Self::Error>;
}

fn parent<R: CommandReads>(
    reads: &mut R,
    parent_id: &str,
) -> Result<Result<Thread, Refusal>, R::Error> {
    Ok(match reads.stored_thread(parent_id)? {
        Some(Ok(thread)) => Ok(thread),
        Some(Err(_)) => Err(Refusal::NotApplied(
            "a thread whose stored payload Rust cannot write back exactly".to_owned(),
        )),
        None => Err(Refusal::Missing),
    })
}

/// The parent's app-owned task, or the refusal upstream gives.
fn task<R: CommandReads>(
    reads: &mut R,
    parent_id: &str,
    task_id: &str,
) -> Result<Result<Record, Refusal>, R::Error> {
    let task = reads.tasks(parent_id)?.into_iter().find(|task| {
        text(task, "id") == Some(task_id) && text(task, "origin") == Some("app_owned")
    });
    Ok(task.ok_or_else(|| {
        Refusal::Dispatch(format!(
            "Delegated task {task_id} is not an app-owned task of thread {parent_id}."
        ))
    }))
}

fn run<R: CommandReads>(
    reads: &mut R,
    thread_id: &str,
    run_id: Option<&str>,
) -> Result<Option<Record>, R::Error> {
    match run_id {
        Some(run_id) => Ok(reads
            .thread_runs(thread_id)?
            .into_iter()
            .find(|run| text(run, "id") == Some(run_id))),
        None => Ok(None),
    }
}

fn decided(events: Vec<Event>, offer: bool) -> Decided {
    Decided {
        plan: Plan {
            events,
            ..Plan::default()
        },
        offer,
    }
}

/// `dispatchDelegatedTaskCompletionDeliveryResolution`. `allocate` names a new wake message
/// from the thread and the message's ordinal; `cancel` answers the events that take a queued
/// wake run off the queue, asked only when the wake reports no task any more.
pub fn resolve<R: CommandReads>(
    reads: &mut R,
    parent_id: &str,
    task_id: &str,
    resolution: &Resolution,
    now: &str,
    allocate: impl FnOnce(&str, i64) -> String,
    cancel: impl FnOnce(&Record) -> Result<Vec<Event>, R::Error>,
) -> Result<Result<Decided, Refusal>, R::Error> {
    let parent = match parent(reads, parent_id)? {
        Ok(parent) => parent,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let task = match task(reads, parent_id, task_id)? {
        Ok(task) => task,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let parent_run = run(reads, parent_id, text(&task, "runId"))?;
    // A read with no run under way may come after finalization held the result for a live run.
    if *resolution == (Resolution::Acknowledge { observed_by: None }) {
        if !task_terminal(&task)
            || delivery_state(&task) != Some("pending")
            || parent_run.as_ref().is_some_and(live)
        {
            return Ok(Ok(decided(Vec::new(), false)));
        }
        let plan = plan_delivery(
            reads,
            &parent,
            parent_run.as_ref(),
            &task,
            task.clone(),
            now,
            allocate,
        )?;
        if delivery_state(&plan.task) == Some("pending") {
            return Ok(Ok(decided(Vec::new(), false)));
        }
        let mut events = vec![task_event(parent_id, plan.task.clone(), now)];
        events.extend(plan_events(&parent, &plan, now));
        return Ok(Ok(decided(events, true)));
    }
    let state = match resolution {
        Resolution::Acknowledge { .. } => "acknowledged",
        Resolution::Dispose => "disposed",
    };
    // Two reads can race: the second answers with the task as it is.
    if delivery_state(&task) == Some(state)
        || (state == "acknowledged" && delivery_state(&task) == Some("disposed"))
    {
        return Ok(Ok(decided(vec![task_event(parent_id, task, now)], false)));
    }
    let observed = match resolution {
        Resolution::Acknowledge { observed_by } => json!(observed_by),
        Resolution::Dispose => Value::Null,
    };
    let updated = task_with(
        &task,
        &[
            (
                "completionDelivery",
                json!({ "state": state, "observedByRunId": observed }),
            ),
            ("updatedAt", json!(now)),
        ],
    );
    let mut events = vec![task_event(parent_id, updated, now)];
    let Some(parent_run) = parent_run else {
        return Ok(Ok(decided(events, false)));
    };
    let cohort = parent_run
        .get("delegatedCompletion")
        .cloned()
        .unwrap_or_default();
    let delivery = &cohort["delivery"];
    let delivered: Vec<String> = delivery["taskIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    if !delivery.is_object() || !delivered.iter().any(|id| id == task_id) {
        return Ok(Ok(decided(events, false)));
    }
    let remaining: Vec<String> = delivered.into_iter().filter(|id| id != task_id).collect();
    let wake = reads.message(
        parent_id,
        delivery["messageId"].as_str().unwrap_or_default(),
    )?;
    let wake_run = run(
        reads,
        parent_id,
        wake.as_ref().and_then(|wake| text(wake, "runId")),
    )?;
    let queued = wake_run
        .as_ref()
        .is_some_and(|run| text(run, "status") == Some("queued"));
    let mut next = cohort.clone();
    next["delivery"] = if remaining.is_empty() && (wake_run.is_none() || queued) {
        Value::Null
    } else {
        let mut delivery = delivery.clone();
        delivery["taskIds"] = json!(remaining);
        delivery
    };
    events.push(run_event(
        parent_id,
        run_with_cohort(&parent_run, next),
        now,
    ));
    if let (Some(wake_run), true) = (&wake_run, queued) {
        if remaining.is_empty() {
            events.extend(cancel(wake_run)?);
        } else if let Some(mut wake) = wake {
            let tasks = reads.tasks(parent_id)?;
            wake.insert("text".into(), json!(wake_detail(&remaining, &tasks)));
            wake.insert(
                "delegatedCompletion".into(),
                json!({
                    "parentRunId": at(&parent_run, "id"),
                    "generation": delivery["generation"],
                    "taskIds": remaining,
                }),
            );
            wake.insert("updatedAt".into(), json!(now));
            events.push(event(
                "message.updated",
                parent_id,
                text(wake_run, "id"),
                text(wake_run, "rootNodeId"),
                None,
                text(wake_run, "providerInstanceId"),
                now,
                wake,
            ));
        }
    }
    Ok(Ok(decided(events, false)))
}

/// `dispatchDelegatedTaskWakePolicy`: a task's wake changes, as a wait that ended without the
/// result asks; a result held for the live run that waited is delivered now. `allocate` names a
/// new wake message from the thread and the message's ordinal.
pub fn wake_policy<R: CommandReads>(
    reads: &mut R,
    parent_id: &str,
    task_id: &str,
    wake: &str,
    now: &str,
    allocate: impl FnOnce(&str, i64) -> String,
) -> Result<Result<Decided, Refusal>, R::Error> {
    let parent = match parent(reads, parent_id)? {
        Ok(parent) => parent,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let task = match task(reads, parent_id, task_id)? {
        Ok(task) => task,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if text(&task, "completionWake") == Some(wake) {
        return Ok(Err(Refusal::Dispatch(format!(
            "Delegated task {task_id} already wakes the parent with completionWake {wake}."
        ))));
    }
    let updated = task_with(
        &task,
        &[("completionWake", json!(wake)), ("updatedAt", json!(now))],
    );
    let parent_run = run(reads, parent_id, text(&task, "runId"))?;
    // Finalization already offered for ended parent runs.
    let plan = match &parent_run {
        Some(parent_run) if wake == "always" && task_terminal(&task) && live(parent_run) => {
            Some(plan_delivery(
                reads,
                &parent,
                Some(parent_run),
                &updated,
                updated.clone(),
                now,
                allocate,
            )?)
        }
        _ => None,
    };
    let mut events = vec![task_event(
        parent_id,
        plan.as_ref()
            .map_or_else(|| updated.clone(), |plan| plan.task.clone()),
        now,
    )];
    if let Some(plan) = &plan {
        events.extend(plan_events(&parent, plan, now));
    }
    Ok(Ok(decided(events, true)))
}

/// The marker `cancelDelegatedTask` commits with the child's Stop: the run the cancel stopped, so
/// the task ends with it (interrupted when it completed) and its parent gets no wake. `None`
/// when the task already has its result.
pub fn cancel_marker<R: CommandReads>(
    reads: &mut R,
    parent_id: &str,
    task_id: &str,
    child_id: &str,
    now: &str,
) -> Result<Option<Event>, R::Error> {
    let Some(task) = reads.tasks(parent_id)?.into_iter().find(|task| {
        text(task, "id") == Some(task_id)
            && text(task, "origin") == Some("app_owned")
            && text(task, "childThreadId") == Some(child_id)
            && matches!(
                text(task, "status"),
                Some("pending" | "running" | "waiting")
            )
    }) else {
        return Ok(None);
    };
    let Some(child) = reads.child(child_id)? else {
        return Ok(None);
    };
    let mut child = child.for_task(task_id);
    let active = child
        .runs
        .iter()
        .filter(|run| live(run))
        .max_by_key(|run| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0))
        .cloned();
    let progress = child.progress_after_turn();
    let unsettled = !progress.result_available;
    let Some(cancelled) = active.or(progress.result_run).filter(|_| unsettled) else {
        return Ok(None);
    };
    let marked = task_with(
        &task,
        &[
            ("cancelledRunId", at(&cancelled, "id").clone()),
            ("updatedAt", json!(now)),
        ],
    );
    Ok(Some(event(
        "subagent.updated",
        parent_id,
        None,
        Some(task_id),
        None,
        None,
        now,
        marked,
    )))
}
