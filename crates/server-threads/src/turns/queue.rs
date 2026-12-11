//! `startNextQueuedRun`: once nothing runs, the next queued run that is not held starts, as the
//! server's own write (no command id), with its `provider-turn.start` effect. A queue whose last
//! run failed at the provider is held instead, so the failure does not consume every waiting
//! message.
//!
//! It runs where upstream's does: before a message is decided (`latestRunEnded`), after
//! `queue.resume` and `queued-run.start` (`userStarted`), and after a run ends: a completed run
//! once its checkpoint is recorded, any other at once.
//!
//! Own mode starts the queued messages it takes: a user's, in the folder and provider thread it
//! queued in, on the thread's model or on another model of the thread's provider instance that
//! the provider applies on its next turn or in a new session. That change is planned through the
//! bridge (`ProviderSwitchService.plan`), which a write cannot wait on: `start_next` answers
//! `Started::Prepare`, the caller plans it and asks again with the plan (`Options::selection`).
//! Anything else it leaves queued with a warning: automatic messages, a model change that
//! restarts the session, a provider switch, a folder that moved, a reserved provider thread
//! another run took, and a requested result (the orchestration tools, not ported).

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::batch::Batch;
use super::ids;
use super::intake;
use super::schemas::{self, RUN, ordered};
use super::start::write_events;
use super::write::{Domain, Writer};
use crate::threads::control::{
    self, is_active, latest_executed, root_failure_class, scheduled, starts_as_typed, usage_limited,
};
use crate::threads::decide::Effect;
use crate::threads::thread::{self, iso};

/// Why the queue is looked at.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `queued-run.start`'s run.
    pub queued_run_id: Option<String>,
    /// The run that just ended, when it failed.
    pub failed_run_id: Option<String>,
    /// The latest run ended, as its run-end reaction would see it.
    pub latest_run_ended: bool,
    /// The plan of a queued run's model change, made before asking again.
    pub selection: Option<PreparedSelection>,
    /// The run whose end starts the queue (`endedRunId`).
    pub ended_run_id: Option<String>,
}

/// The plan of the model change a queued run starts with.
#[derive(Debug, Clone)]
pub struct PreparedSelection {
    pub run_id: String,
    pub target: Value,
    pub plan: super::selection::Plan,
}

/// What looking at the queue did.
#[derive(Debug, Clone, PartialEq)]
pub enum Started {
    /// Nothing was written.
    No,
    /// A run started, or the queue was held.
    Yes,
    /// The next run changes the thread's model: plan the change to `target`, then ask again.
    Prepare { run_id: String, target: Value },
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn ordinal(run: &Map<String, Value>) -> i64 {
    run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)
}

/// `canStartQueuedRun`.
fn can_start(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_threads AS thread \
             WHERE thread.thread_id = ?1 AND thread.archived_at IS NULL AND thread.deleted_at IS NULL \
               AND EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
                 WHERE thread_id = ?1 AND status = 'queued' \
                   AND json_extract(payload_json, '$.queueHeld') IS NOT 1) \
               AND NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
                 WHERE thread_id = ?1 AND status IN ('preparing', 'starting', 'running', 'waiting')))",
        )?
        .query_row([thread_id], |row| row.get(0))
}

/// `queuedRunsInDeliveryOrder` for a queue of user messages: by queue position, then ordinal.
fn delivery_order(runs: &[Map<String, Value>]) -> Vec<&Map<String, Value>> {
    let mut queued: Vec<&Map<String, Value>> = runs
        .iter()
        .filter(|run| text(run, "status") == Some("queued"))
        .collect();
    queued.sort_by_key(|run| {
        (
            run.get("queuePosition")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| ordinal(run)),
            ordinal(run),
        )
    });
    queued
}

/// Why a fresh run detaches the session it leaves.
const FRESH_CONTEXT_DETACH_REASON: &str = "Started a fresh session.";

fn system_event(
    kind: &'static str,
    thread_id: &str,
    run_id: Option<&str>,
    node_id: Option<&str>,
    instance: &str,
    now: &str,
    payload: Map<String, Value>,
) -> Domain {
    Domain {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run_id.map(str::to_owned),
        node_id: node_id.map(str::to_owned),
        provider_instance_id: Some(instance.to_owned()),
        occurred_at: now.to_owned(),
        payload,
        ..Domain::default()
    }
}

fn write_system(transaction: &Transaction<'_>, events: &mut [Domain]) -> rusqlite::Result<()> {
    let writers = vec![Writer::default(); events.len()];
    let mut batch = Batch::default();
    write_events(transaction, &mut batch, events, &writers)?;
    batch.finish(transaction)
}

/// `releaseUnattendedHolds`: a hold waits for a person to review what they queued, and nobody
/// reviews a scheduled task's or an agent's messages, so the thread's newest run completing
/// releases those, unless Stop reached it.
pub fn release_unattended_holds(
    transaction: &Transaction<'_>,
    thread_id: &str,
    completed_run_id: &str,
) -> rusqlite::Result<()> {
    let runs = control::runs(transaction, thread_id)?;
    let held: Vec<&Map<String, Value>> = runs
        .iter()
        .filter(|run| {
            text(run, "status") == Some("queued") && run.get("queueHeld") == Some(&json!(true))
        })
        .collect();
    if held.is_empty()
        || latest_executed(&runs).and_then(|run| text(run, "id")) != Some(completed_run_id)
    {
        return Ok(());
    }
    let stopped: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request')",
        )?
        .query_row([thread_id, completed_run_id], |row| row.get(0))?;
    if stopped {
        return Ok(());
    }
    let now = iso(jiff::Timestamp::now().as_millisecond());
    let mut events = Vec::new();
    for run in held {
        let message = match text(run, "userMessageId") {
            Some(id) => control::message(transaction, thread_id, id)?,
            None => None,
        };
        let unattended = message.is_some_and(|message| {
            text(&message, "createdBy") != Some("user")
                || message
                    .get("scheduledTaskId")
                    .is_some_and(|task| !task.is_null())
        });
        if unattended {
            events.push(system_event(
                "run.updated",
                thread_id,
                text(run, "id"),
                None,
                text(run, "providerInstanceId").unwrap_or_default(),
                &now,
                schemas::with(run, &[("queueHeld", json!(false))], RUN),
            ));
        }
    }
    if !events.is_empty() {
        write_system(transaction, &mut events)?;
    }
    Ok(())
}

/// Starts the thread's next queued run, or holds its queue.
/// Whether the queue drains this run on its own (`queueDelivery` is `automatic-queue`): a run's
/// end starts it, it was not held, and that run was not stopped.
fn automatic_delivery(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Map<String, Value>],
    queued: &Map<String, Value>,
    options: &Options,
) -> rusqlite::Result<bool> {
    let ended = if options.latest_run_ended {
        crate::threads::control::latest_executed(runs)
            .and_then(|run| text(run, "id").map(str::to_owned))
    } else {
        options.ended_run_id.clone()
    };
    let Some(ended) = ended else {
        return Ok(false);
    };
    if queued.get("queueHeld") == Some(&json!(true)) {
        return Ok(false);
    }
    let stopped: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request')",
        )?
        .query_row([thread_id, ended.as_str()], |row| row.get(0))?;
    Ok(!stopped)
}

pub fn start_next(
    transaction: &Transaction<'_>,
    thread_id: &str,
    options: &Options,
) -> rusqlite::Result<Started> {
    let mut prepare = None;
    let wrote = start(transaction, thread_id, options, &mut prepare)?;
    Ok(match prepare {
        Some((run_id, target)) => Started::Prepare { run_id, target },
        None if wrote => Started::Yes,
        None => Started::No,
    })
}

fn start(
    transaction: &Transaction<'_>,
    thread_id: &str,
    options: &Options,
    prepare: &mut Option<(String, Value)>,
) -> rusqlite::Result<bool> {
    if !can_start(transaction, thread_id)? {
        return Ok(false);
    }
    let Some(Ok(app_thread)) = thread::read(transaction, thread_id)? else {
        return Ok(false);
    };
    let mut runs = control::runs(transaction, thread_id)?;
    if runs.iter().any(is_active) {
        return Ok(false);
    }
    let pick = |runs: &[Map<String, Value>], queued_run_id: Option<&str>| -> Option<usize> {
        let found = match queued_run_id {
            Some(id) => runs
                .iter()
                .find(|run| text(run, "id") == Some(id) && text(run, "status") == Some("queued")),
            None => delivery_order(runs)
                .into_iter()
                .find(|run| run.get("queueHeld") != Some(&json!(true))),
        };
        found.and_then(|found| runs.iter().position(|run| std::ptr::eq(run, found)))
    };
    let stored_message = |run: &Map<String, Value>| match text(run, "userMessageId") {
        Some(id) => control::message(transaction, thread_id, id),
        None => Ok(None),
    };
    // A wake every pull request of which moved on is cancelled instead of started.
    let mut target = options.queued_run_id.clone();
    while let Some(index) = pick(&runs, target.as_deref()) {
        let Some(message) = stored_message(&runs[index])? else {
            break;
        };
        if !crate::threads::watches::stale_wake(transaction, &app_thread, &message)? {
            break;
        }
        let now = iso(jiff::Timestamp::now().as_millisecond());
        let mut events: Vec<Domain> =
            control::cancellation(transaction, thread_id, &runs[index], &now)?
                .iter()
                .map(crate::threads::decide::Event::domain)
                .collect();
        write_system(transaction, &mut events)?;
        runs = control::runs(transaction, thread_id)?;
        target = None;
    }
    // A wake that outlived some of its pull requests tells only the current ones.
    if let Some(index) = pick(&runs, target.as_deref())
        && let Some(message) = stored_message(&runs[index])?
        && let Some(mut rebuilt) =
            crate::threads::watches::current_wake(transaction, &app_thread, &message)?
    {
        let now = iso(jiff::Timestamp::now().as_millisecond());
        rebuilt.insert("updatedAt".into(), json!(now));
        let run = &runs[index];
        let mut events = vec![system_event(
            "message.updated",
            thread_id,
            text(run, "id"),
            text(run, "rootNodeId"),
            text(run, "providerInstanceId").unwrap_or_default(),
            &now,
            rebuilt,
        )];
        write_system(transaction, &mut events)?;
    }
    let stored = pick(&runs, target.as_deref()).map(|index| &runs[index]);
    let Some(stored) = stored else {
        return Ok(false);
    };
    let run_id = text(stored, "id").unwrap_or_default().to_owned();
    let leave = |why: &str| {
        tracing::warn!(
            thread = thread_id,
            run = run_id,
            "own mode leaves a queued run queued: {why}"
        );
        Ok(false)
    };
    let Some(message) = (match text(stored, "userMessageId") {
        Some(id) => control::message(transaction, thread_id, id)?,
        None => None,
    }) else {
        return leave("its message is missing");
    };
    let monitor_wake = crate::threads::watches::is_monitor_wake(&message);
    if !(starts_as_typed(&message) || monitor_wake)
        || message
            .get("context")
            .is_some_and(|context| context.get("guest").is_some())
    {
        return leave("an automatic message or a guest's");
    }
    if stored.contains_key("outputSchema") {
        return leave("a requested result (the orchestration tools, not ported)");
    }
    let fresh = stored.get("freshContext") == Some(&json!(true));
    // `followsCurrentConversation`: a monitor's wake, or a delegated task's, runs on the
    // thread's current model.
    let follows = message.get("followsThreadSelection") == Some(&json!(true))
        || monitor_wake
        || message.contains_key("delegatedCompletion");
    let thread_selection = app_thread
        .get("modelSelection")
        .cloned()
        .unwrap_or(Value::Null);
    let model_selection = if follows {
        thread_selection.clone()
    } else {
        stored.get("modelSelection").cloned().unwrap_or(Value::Null)
    };
    let instance = model_selection["instanceId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if usage_limited(transaction, &runs)? {
        return Ok(false);
    }
    let now = iso(jiff::Timestamp::now().as_millisecond());
    // A provider that failed would fail every waiting message too.
    let latest = latest_executed(&runs);
    let failed_run_id = if options.latest_run_ended {
        latest
            .filter(|run| text(run, "status") == Some("failed"))
            .and_then(|run| text(run, "id"))
            .map(str::to_owned)
    } else {
        options.failed_run_id.clone()
    };
    let failure_class = match (latest, &failed_run_id) {
        (Some(latest), Some(failed)) if text(latest, "id") == Some(failed.as_str()) => {
            root_failure_class(transaction, latest)?
        }
        _ => None,
    };
    if failure_class.is_some_and(|class| class != "validation_error")
        && latest.and_then(|run| text(run, "providerInstanceId")) == Some(instance.as_str())
    {
        let mut events: Vec<Domain> = runs
            .iter()
            .filter(|run| text(run, "status") == Some("queued"))
            .map(|run| {
                system_event(
                    "run.updated",
                    thread_id,
                    text(run, "id"),
                    None,
                    text(run, "providerInstanceId").unwrap_or_default(),
                    &now,
                    schemas::with(run, &[("queueHeld", json!(true))], RUN),
                )
            })
            .collect();
        write_system(transaction, &mut events)?;
        return Ok(true);
    }
    // `startNextQueuedRun`'s switch plan, for a change on the thread's own instance.
    let mut selection_event = None;
    if !super::selection::selections_equal(&thread_selection, &model_selection) {
        if thread_selection["instanceId"] != model_selection["instanceId"] {
            return leave("a queued run for another provider instance");
        }
        let prepared = options.selection.as_ref().filter(|prepared| {
            prepared.run_id == run_id
                && super::selection::selections_equal(&prepared.target, &model_selection)
        });
        let Some(prepared) = prepared else {
            *prepare = Some((run_id.clone(), model_selection.clone()));
            return Ok(false);
        };
        use super::selection::Transition;
        match &prepared.plan.transition {
            Transition::Reuse | Transition::SwitchModelInSession => {}
            // No session or native conversation yet: the next session starts on the new model.
            Transition::CreateWithHandoff
                if !prepared.plan.instance_changed && prepared.plan.release.is_empty() => {}
            Transition::Reject(reason) => {
                return leave(&format!("its model change was rejected: {reason}"));
            }
            _ => return leave("a queued run whose model change restarts the session"),
        }
        match super::steer::selection_event(transaction, thread_id, &model_selection, &now)? {
            Ok(event) => selection_event = Some(event.domain()),
            Err(_) => return leave("a thread Rust cannot write exactly"),
        }
    }
    // Runs that started while it waited go first in the transcript.
    let started_ahead = {
        let newer: Vec<&str> = runs
            .iter()
            .filter(|run| text(run, "status") != Some("queued") && ordinal(run) > ordinal(stored))
            .filter_map(|run| text(run, "id"))
            .collect();
        let mut found = false;
        for newer_run in newer {
            found = transaction
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
                     WHERE thread_id = ?1 AND run_id = ?2 AND type IN ('user_message', 'notification'))",
                )?
                .query_row([thread_id, newer_run], |row| row.get(0))?;
            if found {
                break;
            }
        }
        found
    };
    let run_ordinal = if started_ahead {
        runs.iter().map(ordinal).max().unwrap_or(0) + 1
    } else {
        ordinal(stored)
    };
    // The conversation the thread follows now; a fresh run starts on the provider thread its
    // queue reserved.
    let stored_thread = match text(stored, "providerThreadId") {
        Some(id) => control::provider_thread(transaction, id)?,
        None => None,
    };
    let provider_thread = if fresh {
        stored_thread
    } else {
        match super::boundary::conversation_provider_thread(
            transaction,
            thread_id,
            app_thread.text("activeProviderThreadId"),
        )? {
            Some(active) if follows => Some(active),
            _ => stored_thread,
        }
    };
    let Some(provider_thread) = provider_thread else {
        return leave("its provider thread is missing");
    };
    if fresh
        && (text(&provider_thread, "providerInstanceId") != Some(instance.as_str())
            || !provider_thread
                .get("firstRunOrdinal")
                .is_none_or(Value::is_null)
            || !provider_thread
                .get("nativeThreadRef")
                .is_none_or(Value::is_null))
    {
        return leave("a fresh run whose reserved provider thread was taken");
    }
    if text(&provider_thread, "providerInstanceId") != Some(instance.as_str()) {
        return leave("a provider switch");
    }
    if super::imported::owed_to(transaction, thread_id, &provider_thread)? {
        return leave("an imported transcript for a queued run to carry");
    }
    let root_node_id = text(stored, "rootNodeId").unwrap_or_default().to_owned();
    let scope_cwd: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(scope.payload_json, '$.cwd') \
             FROM orchestration_v2_projection_nodes AS node \
             JOIN orchestration_v2_projection_checkpoint_scopes AS scope \
               ON scope.scope_id = json_extract(node.payload_json, '$.checkpointScopeId') \
             WHERE node.node_id = ?1",
        )?
        .query_row([&root_node_id], |row| row.get(0))
        .optional()?
        .flatten();
    let attempt_instance: Option<String> = transaction
        .prepare_cached(
            "SELECT provider_instance_id FROM orchestration_v2_projection_run_attempts \
             WHERE attempt_id = ?1",
        )?
        .query_row(
            [text(stored, "activeAttemptId").unwrap_or_default()],
            |row| row.get(0),
        )
        .optional()?;
    let cwd = intake::workspace(transaction, &app_thread)?;
    let reusable = scope_cwd.is_some()
        && scope_cwd == cwd
        && text(stored, "providerThreadId") == text(&provider_thread, "id")
        && attempt_instance.as_deref() == Some(instance.as_str());
    if !reusable {
        return leave("its folder or provider thread changed while it waited");
    }

    let provider_thread_id = text(&provider_thread, "id").unwrap_or_default().to_owned();
    let mut starting_thread = provider_thread.clone();
    if starting_thread
        .get("providerSessionId")
        .is_none_or(Value::is_null)
    {
        starting_thread.insert(
            "providerSessionId".into(),
            json!(ids::provider_session(&instance, thread_id)),
        );
    }
    let status = if text(&provider_thread, "status") == Some("error") {
        "error"
    } else {
        "not_loaded"
    };
    starting_thread.insert("status".into(), json!(status));
    if starting_thread
        .get("firstRunOrdinal")
        .is_none_or(Value::is_null)
    {
        starting_thread.insert("firstRunOrdinal".into(), json!(run_ordinal));
    }
    starting_thread.insert("lastRunOrdinal".into(), json!(run_ordinal));
    starting_thread.insert("updatedAt".into(), json!(now));

    let model_switch = intake::model_switch_since(transaction, thread_id, &model_selection)?;
    let message_id = text(&message, "id").unwrap_or_default();
    let mut item = ordered(&[
        ("id", json!(ids::message_item(message_id))),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(root_node_id)),
        ("providerThreadId", json!(provider_thread_id)),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(run_ordinal * 100)),
        ("status", json!("completed")),
        ("title", Value::Null),
        ("startedAt", json!(now)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
        ("createdBy", message["createdBy"].clone()),
        ("creationSource", message["creationSource"].clone()),
        ("type", json!("user_message")),
        ("messageId", json!(message_id)),
        (
            "scheduledTaskId",
            message
                .get("scheduledTaskId")
                .cloned()
                .unwrap_or(Value::Null),
        ),
        (
            "freshContext",
            if fresh { json!(true) } else { Value::Null },
        ),
        ("inputIntent", json!("queued_turn")),
        ("text", message["text"].clone()),
        ("attachments", message["attachments"].clone()),
        ("modelSwitch", model_switch),
    ]);
    for key in ["scheduledTaskId", "freshContext", "modelSwitch"] {
        if item.get(key).is_some_and(Value::is_null) {
            item.shift_remove(key);
        }
    }
    super::intake::item_with_sender(&mut item, message.get("senderThreadId"));
    crate::composer_context::insert(&mut item, message.get("context"));
    if let Some(Value::Object(notification)) = message.get("notification") {
        super::intake::notification_item(&mut item, notification);
    }
    if let Some(completion) = message.get("delegatedCompletion")
        && let Some(notice) = crate::threads::delegation::completion::wake_notification(
            transaction,
            thread_id,
            completion,
        )?
    {
        super::intake::notification_item(&mut item, &notice);
    }
    // A fresh run releases the session of the active provider thread when it hosts one native
    // thread (`sessionsReleasedByFreshContext`). Nobody waits on a queued start, so a session
    // that runs background work stays up; own mode reads that work for the thread as a whole.
    let mut released = Vec::new();
    if fresh && !crate::threads::records::read(transaction, thread_id)?.background_work {
        let active_session = match app_thread.text("activeProviderThreadId") {
            Some(id) => control::provider_thread(transaction, id)?
                .and_then(|active| text(&active, "providerSessionId").map(str::to_owned)),
            None => None,
        };
        let new_session = text(&starting_thread, "providerSessionId");
        released = crate::threads::records::bound_sessions(transaction, thread_id)?
            .into_iter()
            .filter(|session| {
                Some(&session.id) == active_session.as_ref()
                    && Some(session.id.as_str()) != new_session
                    && session.status != "stopped"
                    && session.status != "error"
                    && !session.hosts_many_threads
            })
            .collect();
    }
    let mut changes = vec![
        ("modelSelection", model_selection.clone()),
        ("providerInstanceId", json!(instance)),
        ("providerThreadId", json!(provider_thread_id)),
        ("ordinal", json!(run_ordinal)),
        ("status", json!("starting")),
        ("queuePosition", Value::Null),
        ("startedAt", Value::Null),
        ("contextHandoffId", Value::Null),
    ];
    // `wakeWorkStartedAt`: a continuation, such as the wake run of background work, counts its
    // work from when the run before it started, and so does an agent's message the queue drains
    // on its own; one someone started or resumed starts it again.
    let continues = message
        .get("notification")
        .is_some_and(|notification| !notification.is_null())
        || stored
            .get("restartContinuationOfRunId")
            .is_some_and(Value::is_string)
        || (text(&message, "createdBy") == Some("agent")
            && text(&message, "creationSource") == Some("mcp")
            && message.get("senderThreadId").is_some_and(Value::is_string)
            && automatic_delivery(transaction, thread_id, &runs, stored, options)?);
    if continues && let Some(started) = super::intake::previous_work_started_at(&runs) {
        changes.push(("workStartedAt", started));
    }
    let starting_run = schemas::with(stored, &changes, RUN);
    // A fresh session drops a fork's pending context, unless a scheduled task sent it.
    let superseded = if fresh && !scheduled(&message) {
        super::fork::pending_transfer(transaction, thread_id)?
    } else {
        None
    };
    let mut events: Vec<Domain> = selection_event.into_iter().collect();
    events.extend(superseded.iter().map(|transfer| {
        system_event(
            "context-transfer.updated",
            thread_id,
            Some(&run_id),
            None,
            &instance,
            &now,
            super::fork::superseded(transfer, &now),
        )
    }));
    events.extend(released.iter().map(|session| {
        crate::threads::decide::detached_event(
            thread_id,
            session,
            &now,
            FRESH_CONTEXT_DETACH_REASON,
        )
        .domain()
    }));
    events.extend([
        system_event(
            "provider-thread.updated",
            thread_id,
            None,
            None,
            &instance,
            &now,
            starting_thread,
        ),
        system_event(
            "turn-item.updated",
            thread_id,
            Some(&run_id),
            Some(&root_node_id),
            &instance,
            &now,
            item,
        ),
        system_event(
            "run.updated",
            thread_id,
            Some(&run_id),
            Some(&root_node_id),
            &instance,
            &now,
            starting_run,
        ),
    ]);
    write_system(transaction, &mut events)?;
    let command_id = format!("command:system:start-queued:{run_id}");
    let mut effects: Vec<Effect> = released
        .iter()
        .map(|session| {
            crate::threads::decide::detach_effect(
                &command_id,
                session,
                FRESH_CONTEXT_DETACH_REASON,
                false,
            )
        })
        .collect();
    effects.push(Effect {
        id: format!(
            "effect:{command_id}:provider-turn.start:{run_id}:{}",
            ids::event(thread_id, Some(&command_id), None)
        ),
        request: json!({ "type": "provider-turn.start", "runId": run_id }),
    });
    crate::threads::effects::enqueue(transaction, &command_id, thread_id, &effects)?;
    Ok(true)
}
