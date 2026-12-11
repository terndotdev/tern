//! The commands the delegation tools send about a task they delegated, decided in the parent's
//! transaction: `delegated_task.completion-delivery.acknowledge` and `.dispose`
//! (`dispatchDelegatedTaskCompletionDeliveryResolution`), `delegated_task.wake-policy`
//! (`dispatchDelegatedTaskWakePolicy`), and the marker a cancel commits with the child's Stop
//! (`cancelDelegatedTask`).

use rusqlite::Transaction;
use serde_json::{Value, json};

use super::completion::{
    self, Child, Record, at, delivery_state, live, plan_delivery, plan_events, run_event,
    task_event, task_terminal, task_with, text,
};
use crate::threads::control;
use crate::threads::decide::{Event, Plan, Refusal};
use crate::threads::thread::{self, Thread};

/// How a task's delivery is resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// `task_status` read the result; the run that read it, if one was under way.
    Acknowledge { observed_by: Option<String> },
    /// A cancel ended the task, and no wake reports it.
    Dispose,
}

impl Resolution {
    pub(crate) fn command_type(&self) -> &'static str {
        match self {
            Self::Acknowledge { .. } => "delegated_task.completion-delivery.acknowledge",
            Self::Dispose => "delegated_task.completion-delivery.dispose",
        }
    }
}

/// A decided command, and whether the parent's wakes should be offered after it commits.
pub(crate) struct Decided {
    pub plan: Plan,
    pub offer: bool,
}

fn parent(
    transaction: &Transaction<'_>,
    parent_id: &str,
) -> rusqlite::Result<Result<Thread, Refusal>> {
    Ok(match thread::read(transaction, parent_id)? {
        Some(Ok(thread)) => Ok(thread),
        Some(Err(_)) => Err(Refusal::NotApplied(
            "a thread whose stored payload Rust cannot write back exactly".to_owned(),
        )),
        None => Err(Refusal::Missing),
    })
}

/// The parent's app-owned task, or the refusal upstream gives.
fn task(
    transaction: &Transaction<'_>,
    parent_id: &str,
    task_id: &str,
) -> rusqlite::Result<Result<Record, Refusal>> {
    let task = completion::tasks_of(transaction, parent_id)?
        .into_iter()
        .find(|task| {
            text(task, "id") == Some(task_id) && text(task, "origin") == Some("app_owned")
        });
    Ok(task.ok_or_else(|| {
        Refusal::Dispatch(format!(
            "Delegated task {task_id} is not an app-owned task of thread {parent_id}."
        ))
    }))
}

fn run(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: Option<&str>,
) -> rusqlite::Result<Option<Record>> {
    let Some(run_id) = run_id else {
        return Ok(None);
    };
    Ok(control::runs(transaction, thread_id)?
        .into_iter()
        .find(|run| text(run, "id") == Some(run_id)))
}

/// `dispatchDelegatedTaskCompletionDeliveryResolution`.
pub(crate) fn resolve(
    transaction: &Transaction<'_>,
    parent_id: &str,
    task_id: &str,
    resolution: &Resolution,
    now: &str,
) -> rusqlite::Result<Result<Decided, Refusal>> {
    let parent = match parent(transaction, parent_id)? {
        Ok(parent) => parent,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let task = match task(transaction, parent_id, task_id)? {
        Ok(task) => task,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let parent_run = run(transaction, parent_id, text(&task, "runId"))?;
    let nothing = || {
        Ok(Ok(Decided {
            plan: Plan::default(),
            offer: false,
        }))
    };
    // A read with no run under way may come after finalization held the result for a live run.
    if *resolution == (Resolution::Acknowledge { observed_by: None }) {
        if !task_terminal(&task)
            || delivery_state(&task) != Some("pending")
            || parent_run.as_ref().is_some_and(live)
        {
            return nothing();
        }
        let plan = plan_delivery(
            transaction,
            &parent,
            parent_run.as_ref(),
            &task,
            task.clone(),
            now,
        )?;
        if delivery_state(&plan.task) == Some("pending") {
            return nothing();
        }
        let mut events = vec![task_event(parent_id, plan.task.clone(), now)];
        events.extend(plan_events(&parent, &plan, now));
        return Ok(Ok(Decided {
            plan: Plan {
                events,
                ..Plan::default()
            },
            offer: true,
        }));
    }
    let state = match resolution {
        Resolution::Acknowledge { .. } => "acknowledged",
        Resolution::Dispose => "disposed",
    };
    // Two reads can race: the second answers with the task as it is.
    if delivery_state(&task) == Some(state)
        || (state == "acknowledged" && delivery_state(&task) == Some("disposed"))
    {
        return Ok(Ok(Decided {
            plan: Plan {
                events: vec![task_event(parent_id, task, now)],
                ..Plan::default()
            },
            offer: false,
        }));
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
        return Ok(Ok(Decided {
            plan: Plan {
                events,
                ..Plan::default()
            },
            offer: false,
        }));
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
        return Ok(Ok(Decided {
            plan: Plan {
                events,
                ..Plan::default()
            },
            offer: false,
        }));
    }
    let remaining: Vec<String> = delivered.into_iter().filter(|id| id != task_id).collect();
    let wake = control::message(
        transaction,
        parent_id,
        delivery["messageId"].as_str().unwrap_or_default(),
    )?;
    let wake_run = run(
        transaction,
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
        completion::run_with_cohort(&parent_run, next),
        now,
    ));
    if let (Some(wake_run), true) = (&wake_run, queued) {
        if remaining.is_empty() {
            events.extend(control::cancellation(
                transaction,
                parent_id,
                wake_run,
                now,
            )?);
        } else if let Some(mut wake) = wake {
            let tasks = completion::tasks_of(transaction, parent_id)?;
            wake.insert(
                "text".into(),
                json!(completion::wake_detail(&remaining, &tasks)),
            );
            wake.insert(
                "delegatedCompletion".into(),
                json!({
                    "parentRunId": at(&parent_run, "id"),
                    "generation": delivery["generation"],
                    "taskIds": remaining,
                }),
            );
            wake.insert("updatedAt".into(), json!(now));
            events.push(completion::event(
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
    Ok(Ok(Decided {
        plan: Plan {
            events,
            ..Plan::default()
        },
        offer: false,
    }))
}

/// `dispatchDelegatedTaskWakePolicy`: a task's wake changes, as a wait that ended without the
/// result asks; a result held for the live run that waited is delivered now.
pub(crate) fn wake_policy(
    transaction: &Transaction<'_>,
    parent_id: &str,
    task_id: &str,
    wake: &str,
    now: &str,
) -> rusqlite::Result<Result<Decided, Refusal>> {
    let parent = match parent(transaction, parent_id)? {
        Ok(parent) => parent,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let task = match task(transaction, parent_id, task_id)? {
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
    let parent_run = run(transaction, parent_id, text(&task, "runId"))?;
    // Finalization already offered for ended parent runs.
    let plan = match &parent_run {
        Some(parent_run) if wake == "always" && task_terminal(&task) && live(parent_run) => {
            Some(plan_delivery(
                transaction,
                &parent,
                Some(parent_run),
                &updated,
                updated.clone(),
                now,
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
    Ok(Ok(Decided {
        plan: Plan {
            events,
            ..Plan::default()
        },
        offer: true,
    }))
}

/// `progressAfterTurn`: a waiting run has ended its turn, so its task waits only on the work it
/// left.
fn progress_after_turn(child: &mut Child) -> completion::Progress {
    for run in &mut child.runs {
        if text(run, "status") == Some("waiting") {
            run.insert("status".into(), json!("completed"));
        }
    }
    child.progress(false)
}

/// The marker `cancelDelegatedTask` commits with the child's Stop: the run the cancel stopped, so
/// the task ends with it (interrupted when it completed) and its parent gets no wake. `None`
/// when the task already has its result.
pub(crate) fn cancel_marker(
    transaction: &Transaction<'_>,
    parent_id: &str,
    task_id: &str,
    child_id: &str,
    now: &str,
) -> rusqlite::Result<Option<Event>> {
    let Some(task) = completion::tasks_of(transaction, parent_id)?
        .into_iter()
        .find(|task| {
            text(task, "id") == Some(task_id)
                && text(task, "origin") == Some("app_owned")
                && text(task, "childThreadId") == Some(child_id)
                && matches!(
                    text(task, "status"),
                    Some("pending" | "running" | "waiting")
                )
        })
    else {
        return Ok(None);
    };
    let Some(mut child) = Child::read(transaction, child_id)? else {
        return Ok(None);
    };
    let original = child
        .thread
        .get("forkedFrom")
        .is_some_and(|forked| forked["type"] == "node" && forked["nodeId"] == task_id);
    let active = child
        .runs
        .iter()
        .filter(|run| live(run))
        .max_by_key(|run| run.get("ordinal").and_then(Value::as_i64).unwrap_or(0))
        .cloned();
    let progress = progress_after_turn(&mut child);
    let unsettled = original && !progress.result_available;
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
    Ok(Some(completion::event(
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
