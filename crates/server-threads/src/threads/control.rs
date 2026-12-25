//! The commands that act on a thread's work in flight, ported from `Orchestrator.ts`:
//! `runtime-request.respond` (`dispatchRuntimeRequestRespond`), `thread.stop`
//! (`dispatchThreadStop`, `dispatchRunInterrupt`, `markStoppedRun`, `holdStoppedThread`),
//! `queued-run.cancel`, `queued-run.edit`, `queue.resume` and `queued-run.start`, and the two
//! commands effects send: `thread.background-work.settle` and `runtime-request.delivery.fail`.
//!
//! Each decision reads the projection in the command's transaction, as `decide` does; what the
//! queue commands decide from those reads is `tern-server-threads-model`'s `threads::control`,
//! whose run helpers are re-exported here where the other decisions use them, what Stop, an
//! interrupt and the settles after them decide is its `threads::stop`, and what answering a
//! runtime request decides is its `threads::respond`. Stop ends a provider's native subagents
//! with the run (`endNativeSubagentTrees`) and ends the thread's pull request watches while
//! holding its queue.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::command::{Command, Kind};
use super::decide::{Effect, Event, Plan, Refusal, load};
use super::thread::{Thread, iso};
use crate::turns::schemas;
use crate::turns::{ids, intake};
use tern_server_threads_model::threads::control as model;
use tern_server_threads_model::threads::respond;
use tern_server_threads_model::threads::stop;
use tern_server_threads_model::threads::stop::STOPPED_BY_USER;
use tern_server_threads_model::turns::steer::Facts;

pub(crate) use tern_server_threads_model::threads::control::{
    follows_thread, hold_event, is_active, latest_executed,
};

type Decided = Result<Plan, Refusal>;

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn decode(stored: String) -> Option<Map<String, Value>> {
    serde_json::from_str(&stored).ok()
}

/// The stored payloads a query returns, in its order.
fn payloads(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Map<String, Value>>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_map(params, |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(decode)
        .collect())
}

fn payload(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_row(params, |row| row.get::<_, String>(0))
        .optional()?
        .and_then(decode))
}

/// The thread's runs by ordinal.
pub fn runs(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Vec<Map<String, Value>>> {
    payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [thread_id],
    )
}

pub(crate) fn node(
    transaction: &Transaction<'_>,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes WHERE node_id = ?1",
        [id],
    )
}

pub(crate) fn attempt(
    transaction: &Transaction<'_>,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts WHERE attempt_id = ?1",
        [id],
    )
}

pub(crate) fn provider_thread(
    transaction: &Transaction<'_>,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    Ok(payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE provider_thread_id = ?1",
        [id],
    )?
    .map(|stored| schemas::provider_thread(&stored).unwrap_or(stored)))
}

/// The driver of a provider instance the thread ran on or reserved a provider thread for.
pub(crate) fn instance_driver(
    transaction: &Transaction<'_>,
    thread_id: &str,
    instance: &str,
) -> rusqlite::Result<Option<String>> {
    transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.driver') \
             FROM orchestration_v2_projection_provider_threads \
             WHERE thread_id = ?1 AND provider_instance_id = ?2 \
             ORDER BY updated_at DESC, provider_thread_id ASC LIMIT 1",
        )?
        .query_row([thread_id, instance], |row| row.get(0))
        .optional()
        .map(Option::flatten)
}

pub(crate) fn message(
    transaction: &Transaction<'_>,
    thread_id: &str,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_messages \
         WHERE thread_id = ?1 AND message_id = ?2",
        [thread_id, id],
    )
}

/// `latestRootProviderFailure`: the failed run's last error on its root node.
pub(crate) fn root_failure(
    transaction: &Transaction<'_>,
    run: &Map<String, Value>,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    if !model::has_root_failure(run) {
        return Ok(None);
    }
    let failure: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json -> '$.failure' \
             FROM orchestration_v2_projection_turn_items \
             WHERE run_id = ?1 AND node_id = ?2 AND type = 'error' AND status = 'failed' \
             ORDER BY updated_at DESC, ordinal DESC, turn_item_id DESC LIMIT 1",
        )?
        .query_row(
            [
                text(run, "id").unwrap_or_default(),
                text(run, "rootNodeId").unwrap_or_default(),
            ],
            |row| row.get(0),
        )
        .optional()
        .map(Option::flatten)?;
    Ok(failure.and_then(|failure| serde_json::from_str(&failure).ok()))
}

/// `latestRootProviderFailure`'s class.
pub(crate) fn root_failure_class(
    transaction: &Transaction<'_>,
    run: &Map<String, Value>,
) -> rusqlite::Result<Option<String>> {
    Ok(root_failure(transaction, run)?
        .and_then(|failure| text(&failure, "class").map(str::to_owned)))
}

/// Whether the thread's latest run stopped on a usage limit, which holds its queue
/// (`usageLimitHoldsQueue`, without the session's last error).
pub(crate) fn usage_limited(
    transaction: &Transaction<'_>,
    runs: &[Map<String, Value>],
) -> rusqlite::Result<bool> {
    match latest_executed(runs) {
        Some(run) => Ok(model::usage_limit(
            root_failure_class(transaction, run)?.as_deref(),
        )),
        None => Ok(false),
    }
}

/// `usageLimitHoldsQueue` with no time, as snooze asks it: the instance's latest run stopped on
/// its usage limit, its latest session reports no other error since, and nothing ran after it.
pub(crate) fn usage_limit_holds_queue(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Map<String, Value>],
    instance: Option<&str>,
) -> rusqlite::Result<bool> {
    let Some(limited) = model::instance_latest_executed(runs, instance) else {
        return Ok(false);
    };
    let Some(failure) = root_failure(transaction, &limited)? else {
        return Ok(false);
    };
    let session_error: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(session.payload_json, '$.lastError') \
             FROM orchestration_v2_projection_provider_sessions AS session \
             JOIN orchestration_v2_projection_provider_session_bindings AS binding \
               ON binding.provider_session_id = session.provider_session_id \
             WHERE binding.thread_id = ?1 \
               AND json_extract(session.payload_json, '$.providerInstanceId') IS ?2 \
             ORDER BY session.updated_at DESC, session.provider_session_id ASC LIMIT 1",
        )?
        .query_row(rusqlite::params![thread_id, instance], |row| row.get(0))
        .optional()
        .map(Option::flatten)?;
    Ok(model::usage_limit_holds_queue(
        runs,
        &limited,
        &failure,
        session_error.as_deref(),
    ))
}

fn runtime_request(
    transaction: &rusqlite::Connection,
    thread_id: &str,
    request_id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
         WHERE thread_id = ?1 AND runtime_request_id = ?2",
        )?
        .query_row([thread_id, request_id], |row| row.get::<_, String>(0))
        .optional()
        .map(|stored| stored.and_then(decode))
}

/// The approval or question item that shows the request.
fn request_item(
    transaction: &Transaction<'_>,
    thread_id: &str,
    node_id: &str,
    request_id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND node_id = ?2 \
           AND type IN ('approval_request', 'user_input_request') \
           AND json_extract(payload_json, '$.requestId') = ?3 \
         ORDER BY ordinal ASC LIMIT 1",
        [thread_id, node_id, request_id],
    )
}

pub(super) fn is_message_answer(
    connection: &rusqlite::Connection,
    thread_id: &str,
    request_id: &str,
) -> rusqlite::Result<bool> {
    Ok(runtime_request(connection, thread_id, request_id)?
        .as_ref()
        .is_some_and(respond::takes_message))
}

pub(super) struct Response<'a> {
    pub command: &'a Command,
    pub request_id: &'a str,
    pub decision: Option<&'a str>,
    pub answers: Option<&'a Value>,
    pub steer: Option<&'a Facts>,
    pub providers: &'a dyn intake::Providers,
    pub limit: Option<&'a intake::Limit>,
    pub now: i64,
}

/// Decide the answer and its delivery together, using the current request state.
pub(super) fn respond(
    transaction: &Transaction<'_>,
    response: Response<'_>,
) -> rusqlite::Result<Decided> {
    let Response {
        command,
        request_id,
        decision,
        answers,
        steer,
        providers,
        limit,
        now,
    } = response;
    let thread_id = &command.thread_id;
    let thread = match load(transaction, thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let request = runtime_request(transaction, thread_id, request_id)?;
    let as_message = request
        .as_ref()
        .filter(|request| respond::takes_message(request));
    let (request, session_id, session, answers) = if let Some(request) = as_message {
        let answers = match respond::question_answers(answers) {
            Ok(answers) => answers,
            Err(refusal) => return Ok(Err(refusal)),
        };
        (request, None, None, answers)
    } else {
        let live = match respond::live(request_id, request.as_ref()) {
            Ok(live) => live,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let session = payload(
            transaction,
            "SELECT session.payload_json FROM orchestration_v2_projection_provider_sessions AS session \
             JOIN orchestration_v2_projection_provider_session_bindings AS binding \
               ON binding.provider_session_id = session.provider_session_id \
             WHERE binding.thread_id = ?1 AND session.provider_session_id = ?2",
            [thread_id.as_str(), live.session_id],
        )?;
        let (_, answers) = match respond::answers(&live, session.as_ref(), answers) {
            Ok(answered) => answered,
            Err(refusal) => return Ok(Err(refusal)),
        };
        (live.request, Some(live.session_id), session, answers)
    };
    let node_id = text(request, "nodeId").unwrap_or_default();
    let request_node = node(transaction, node_id)?;
    let item = request_item(transaction, thread_id, node_id, request_id)?;
    let message_plan = if as_message.is_some() && !respond::declined(decision) {
        let provider_id = match respond::asked_in(&thread, item.as_ref()) {
            Ok(provider_id) => provider_id,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let source = provider_thread(transaction, provider_id)?;
        let message = match respond::answer_message(
            &thread,
            request_id,
            item.as_ref(),
            source.as_ref(),
            answers.as_ref(),
        ) {
            Ok(message) => message,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let Ok(mut message) = intake::decode_message(&message) else {
            return Ok(Err(Refusal::Dispatch(
                "The answer could not be sent as a message.".into(),
            )));
        };
        message.steer = steer.cloned();
        message.limit = limit.cloned();
        match intake::message(
            transaction,
            thread_id,
            &command.command_id,
            &message,
            providers,
            now,
        )? {
            Ok(plan) => Some(plan),
            Err(refusal) => return Ok(Err(refusal)),
        }
    } else {
        None
    };
    Ok(respond::respond(respond::Respond {
        thread_id,
        thread: &thread,
        command_id: &command.command_id,
        request_id,
        request,
        delivery: session_id.zip(session.as_ref()),
        decision,
        answers,
        node: request_node,
        item,
        now,
    })
    .map(|settled| respond::with_message(settled, message_plan)))
}

/// `runtime-request.delivery.fail`: the request's node, read for `threads::respond`'s error item,
/// as the answer may not have reached the agent.
pub fn delivery_fail(
    transaction: &Transaction<'_>,
    command: &Command,
    request_id: &str,
    now: i64,
) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if thread.deleted() {
        return Ok(Ok(Plan::default()));
    }
    let node_id: Option<String> = transaction
        .prepare_cached(
            "SELECT node_id FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = ?1 AND runtime_request_id = ?2",
        )?
        .query_row([command.thread_id.as_str(), request_id], |row| row.get(0))
        .optional()?;
    let Some(node) = (match node_id {
        Some(id) => node(transaction, &id)?,
        None => None,
    }) else {
        return Ok(Ok(Plan::default()));
    };
    Ok(Ok(respond::delivery_failure(
        &command.thread_id,
        &thread,
        request_id,
        &node,
        now,
    )))
}

/// `hasRunInterruptRequest`.
fn stop_reached(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request')",
        )?
        .query_row([thread_id, run_id], |row| row.get(0))
}

/// `holdStoppedThread` for what own mode holds: the usage limit recovery disarmed, the Stop
/// recorded on each run whose restart continuation has not run yet, so it never starts, and
/// each queued run not held yet held, and the thread's pull request watches ended.
fn hold_stopped(
    transaction: &Transaction<'_>,
    thread: &Thread,
    command_id: &str,
    runs: &[Map<String, Value>],
    reason: &str,
    now: &str,
    events: &mut Vec<Event>,
) -> rusqlite::Result<Result<(), Refusal>> {
    let thread_id = thread.id();
    let mut updated = thread.clone();
    let latest = latest_executed(runs);
    let failure = match latest {
        Some(run) => root_failure(transaction, run)?,
        None => None,
    };
    match stop::disarmed_recovery(&mut updated, latest, failure.as_ref(), command_id, now) {
        Ok(event) => events.extend(event),
        Err(refusal) => return Ok(Err(refusal)),
    }
    for run in runs {
        if stop::continued(run) && awaits_restart_continuation(transaction, run)? {
            mark_stopped(transaction, thread_id, run, reason, now, events)?;
        }
        if stop::unheld(run) {
            events.push(hold_event(thread_id, run, true, now));
        }
    }
    match stop::watches_ended(&mut updated, now) {
        Ok(event) => events.extend(event),
        Err(refusal) => return Ok(Err(refusal)),
    }
    // The delegated results still owed go nowhere: the Stop ends the work that waited on them.
    let runs = super::delegation::completion::runs_after(transaction, thread_id, events)?;
    super::delegation::completion::dispose_cohorts(
        transaction,
        thread_id,
        &runs,
        super::delegation::completion::Disposal::Stop,
        now,
        events,
    )?;
    Ok(Ok(()))
}

/// `awaitsRestartContinuation`: the run's restart continuation is queued or running.
fn awaits_restart_continuation(
    transaction: &Transaction<'_>,
    run: &Map<String, Value>,
) -> rusqlite::Result<bool> {
    let status: Option<String> = transaction
        .prepare_cached("SELECT status FROM orchestration_v2_effect_outbox WHERE effect_id = ?1")?
        .query_row(
            [format!(
                "effect:restart-continuation:{}",
                text(run, "id").unwrap_or_default()
            )],
            |row| row.get(0),
        )
        .optional()?;
    Ok(matches!(status.as_deref(), Some("pending" | "running")))
}

/// `markStoppedRun`: records that Stop reached a run, once, so nothing it left starts again.
fn mark_stopped(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Map<String, Value>,
    reason: &str,
    now: &str,
    events: &mut Vec<Event>,
) -> rusqlite::Result<()> {
    let run_id = text(run, "id").unwrap_or_default();
    if !stop::markable(run)
        || stop::marked_in(events, run_id)
        || stop_reached(transaction, thread_id, run_id)?
    {
        return Ok(());
    }
    events.push(stop::stop_mark(
        ids::run_signal_item,
        thread_id,
        Some(run_id),
        run,
        reason,
        now,
    ));
    Ok(())
}

/// `dispatchThreadStop`: interrupts the run under way, or records that Stop reached the last
/// run, and holds the queue. A thread that delegated tasks stops them after it
/// (`delegated-tasks.stop`, queued after the interrupt) unless `stop_delegated` is off, as it is
/// for the Stop that ends a task's own child.
pub fn stop(
    transaction: &Transaction<'_>,
    command: &Command,
    reason: Option<&str>,
    stop_delegated: bool,
    live_sessions: &HashSet<String>,
    now: i64,
) -> rusqlite::Result<Decided> {
    let deleted = matches!(load(transaction, &command.thread_id)?, Ok(thread) if thread.deleted());
    let decided = stop_thread(transaction, command, reason, live_sessions, now)?;
    let Ok(mut plan) = decided else {
        return Ok(decided);
    };
    let delegated: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_subagents \
               WHERE thread_id = ?1 AND origin = 'app_owned' \
                 AND (child_thread_id IS NOT NULL \
                   OR json_type(payload_json, '$.remoteChild') IS NOT NULL))",
        )?
        .query_row([command.thread_id.as_str()], |row| row.get(0))?;
    if stop_delegated && delegated && !deleted {
        plan.effects
            .push(stop::delegated_stop(&command.command_id, reason));
    }
    Ok(Ok(plan))
}

pub(super) enum Interrupt {
    Decided(Decided),
    Unchanged {
        run_id: Option<String>,
        status: String,
    },
}

/// Select and interrupt within the command transaction, so a run ending and advancing
/// its queue cannot change the target of an explicit interruption.
pub(super) fn interrupt_run(
    transaction: &Transaction<'_>,
    command: &Command,
    requested: Option<&str>,
    reason: &str,
    live_sessions: &HashSet<String>,
    now: i64,
) -> rusqlite::Result<Interrupt> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) if !thread.deleted() => thread,
        Ok(_) => return Ok(Interrupt::Decided(Err(Refusal::Missing))),
        Err(refusal) => return Ok(Interrupt::Decided(Err(refusal))),
    };
    let records = runs(transaction, &command.thread_id)?;
    let run = match stop::select_interrupt(&command.thread_id, &records, requested) {
        stop::Selected::Run(run) => run,
        stop::Selected::Queued => {
            let id = requested.unwrap_or_default();
            return queued_cancel(transaction, command, id, now).map(Interrupt::Decided);
        }
        stop::Selected::Unchanged { run_id, status } => {
            return Ok(Interrupt::Unchanged { run_id, status });
        }
        stop::Selected::Refused(refusal) => return Ok(Interrupt::Decided(Err(refusal))),
    };
    interrupt_target(
        transaction,
        Interruption {
            command,
            thread: &thread,
            runs: &records,
            run,
            reason,
            live_sessions,
            now: &iso(now),
            events: Vec::new(),
            background: false,
            stop: false,
        },
    )
    .map(Interrupt::Decided)
}

fn stop_thread(
    transaction: &Transaction<'_>,
    command: &Command,
    reason: Option<&str>,
    live_sessions: &HashSet<String>,
    now: i64,
) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if thread.deleted() {
        return Ok(Ok(Plan::default()));
    }
    let thread_id = command.thread_id.as_str();
    let runs = runs(transaction, thread_id)?;
    let now_iso = iso(now);
    let reason = reason.unwrap_or(STOPPED_BY_USER);
    let mut events = Vec::new();
    let running = stop::running(&runs);
    // Work that outlives its turn: tool calls of other runs still open, or tasks a provider
    // thread reports. The run Stop interrupts takes its own tool calls down with it.
    let background: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
               WHERE thread_id = ?1 AND run_id IS NOT ?2 \
                 AND type IN ('command_execution', 'dynamic_tool', 'subagent') \
                 AND status IN ('pending', 'running', 'waiting')) \
             OR EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_threads \
               WHERE thread_id = ?1 \
                 AND json_array_length(payload_json, '$.pendingBackgroundTasks') > 0)",
        )?
        .query_row(
            rusqlite::params![thread_id, running.and_then(|run| text(run, "id"))],
            |row| row.get(0),
        )?;
    // A run under way is interrupted and its background work settled after it. With nothing
    // running, Stop reaches the work through the latest run that ran, as a background subagent
    // that outlived its turn.
    let Some(run) = stop::stop_target(&runs, running, background) else {
        // Stop reached the thread's last run even though nothing runs.
        if let Some(executed) = stop::last_to_mark(&runs)
            && !stop_reached(
                transaction,
                thread_id,
                text(executed, "id").unwrap_or_default(),
            )?
        {
            events.push(stop::stop_mark(
                ids::run_signal_item,
                thread_id,
                text(executed, "id"),
                executed,
                reason,
                &now_iso,
            ));
        }
        // Native subagents left running with no item to end them: their records, nodes and
        // child threads end here.
        let stale = payloads(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_subagents \
             WHERE thread_id = ?1 AND origin = 'provider_native' AND run_id IS NOT NULL \
               AND status IN ('pending', 'running', 'waiting') \
             ORDER BY COALESCE(started_at, ''), subagent_id",
            [thread_id],
        )?;
        let dying = stale
            .iter()
            .map(crate::turns::subagents::Dying::of_record)
            .collect();
        crate::turns::subagents::end_trees(
            transaction,
            dying,
            &mut HashSet::new(),
            &now_iso,
            &mut events,
        )?;
        if let Err(refusal) = hold_stopped(
            transaction,
            &thread,
            &command.command_id,
            &runs,
            reason,
            &now_iso,
            &mut events,
        )? {
            return Ok(Err(refusal));
        }
        return Ok(Ok(Plan {
            events,
            ..Plan::default()
        }));
    };
    if let Err(refusal) = stop::stoppable(run) {
        return Ok(Err(refusal));
    }
    interrupt_target(
        transaction,
        Interruption {
            command,
            thread: &thread,
            runs: &runs,
            run,
            reason,
            live_sessions,
            now: &now_iso,
            events,
            background,
            stop: true,
        },
    )
}

struct Interruption<'a> {
    command: &'a Command,
    thread: &'a Thread,
    runs: &'a [Map<String, Value>],
    run: &'a Map<String, Value>,
    reason: &'a str,
    live_sessions: &'a HashSet<String>,
    now: &'a str,
    events: Vec<Event>,
    background: bool,
    stop: bool,
}

fn interrupt_target(
    transaction: &Transaction<'_>,
    target: Interruption<'_>,
) -> rusqlite::Result<Decided> {
    let Interruption {
        command,
        thread,
        runs,
        run,
        reason,
        live_sessions,
        now: now_iso,
        mut events,
        background,
        stop,
    } = target;
    let thread_id = command.thread_id.as_str();
    let run_id = text(run, "id").unwrap_or_default();
    let root = match text(run, "rootNodeId") {
        Some(id) => node(transaction, id)?,
        None => None,
    };
    let provider_thread = match text(run, "providerThreadId") {
        Some(id) => provider_thread(transaction, id)?,
        None => None,
    };
    let (Some(root), Some(provider_thread)) = (root, provider_thread) else {
        return Ok(Err(stop::unreachable(run_id, stop)));
    };
    let has_background = stop::has_background(runs, run, background);
    // A failed start has no provider turn; background work still belongs to the provider
    // thread, so Stop reaches its latest turn.
    let turns = payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
         WHERE thread_id = ?1 AND run_attempt_id = ?2 ORDER BY ordinal ASC",
        [thread_id, text(run, "activeAttemptId").unwrap_or_default()],
    )?;
    let provider_turn = match stop::current_turn(turns, run, has_background) {
        Some(turn) => Some(turn),
        None if has_background => payloads(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND provider_thread_id = ?2 ORDER BY ordinal ASC",
            [thread_id, text(run, "providerThreadId").unwrap_or_default()],
        )?
        .pop(),
        None => None,
    };
    let target = stop::Target {
        signal: ids::run_signal_item,
        thread_id,
        run,
        root: &root,
        provider_thread: &provider_thread,
        now: now_iso,
    };
    let request = target.request(provider_turn.as_ref(), reason);
    let stop_remaining = |events: &mut Vec<Event>| {
        if stop {
            return hold_stopped(
                transaction,
                thread,
                &command.command_id,
                runs,
                reason,
                now_iso,
                events,
            );
        }
        let source = match text(run, "userMessageId") {
            Some(id) => message(transaction, thread_id, id)?,
            None => None,
        };
        let parent_run_id = source
            .as_ref()
            .and_then(|source| source.get("delegatedCompletion"))
            .and_then(|completion| completion["parentRunId"].as_str());
        let runs = super::delegation::completion::runs_after(transaction, thread_id, events)?;
        super::delegation::completion::dispose_cohorts(
            transaction,
            thread_id,
            &runs,
            super::delegation::completion::Disposal::Interrupt {
                run_id,
                parent_run_id,
            },
            now_iso,
            events,
        )?;
        Ok(Ok(()))
    };
    let Some(provider_turn) = provider_turn else {
        if let Err(refusal) = target.interruptible() {
            return Ok(Err(refusal));
        }
        // Interrupted before its provider turn started.
        let attempt = attempt(
            transaction,
            text(run, "activeAttemptId").unwrap_or_default(),
        )?;
        match target.before_start(attempt.as_ref(), request) {
            Ok(interrupted) => events.extend(interrupted),
            Err(refusal) => return Ok(Err(refusal)),
        }
        if let Err(refusal) = stop_remaining(&mut events)? {
            return Ok(Err(refusal));
        }
        return Ok(Ok(target.before_start_plan(events)));
    };
    let session_id = match target.session(stop, live_sessions) {
        Ok(session_id) => session_id,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let Some(session_id) = session_id else {
        // Nothing is left to stop, and no terminal will come: the run settles here.
        let reason = text(&request, "message").unwrap_or_default().to_owned();
        events.push(target.event("turn-item.updated", request));
        if let Err(refusal) = stop_remaining(&mut events)? {
            return Ok(Err(refusal));
        }
        let mut effects = Vec::new();
        settle_interrupted(
            transaction,
            &stop::Settling {
                signal: ids::run_signal_item,
                thread_id,
                run,
                root: &root,
                provider_turn: &provider_turn,
                provider_thread: &provider_thread,
                reason: &reason,
                now: now_iso,
            },
            &mut events,
            &mut effects,
        )?;
        settle_background_work(
            transaction,
            thread_id,
            runs,
            text(&provider_thread, "id"),
            run.get("ordinal").and_then(Value::as_i64).unwrap_or(0),
            live_sessions,
            now_iso,
            &mut events,
        )?;
        return Ok(Ok(Plan {
            events,
            effects,
            ..Plan::default()
        }));
    };
    events.push(target.event("turn-item.updated", request));
    if let Err(refusal) = stop_remaining(&mut events)? {
        return Ok(Err(refusal));
    }
    Ok(Ok(Plan {
        events,
        effects: vec![target.interrupt_effect(
            &command.command_id,
            session_id,
            &provider_turn,
            stop,
        )],
        ..Plan::default()
    }))
}

/// A queued run of the command's thread, or why it is not one.
fn queued_run(
    transaction: &Transaction<'_>,
    command: &Command,
    run_id: &str,
) -> rusqlite::Result<Result<Map<String, Value>, Refusal>> {
    if let Err(refusal) = load(transaction, &command.thread_id)? {
        return Ok(Err(refusal));
    }
    Ok(model::queued_run(
        runs(transaction, &command.thread_id)?,
        run_id,
    ))
}

/// `dispatchQueuedRunCancel`: the run, its attempt and its root node cancelled.
pub fn queued_cancel(
    transaction: &Transaction<'_>,
    command: &Command,
    run_id: &str,
    now: i64,
) -> rusqlite::Result<Decided> {
    let run = match queued_run(transaction, command, run_id)? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let thread_id = command.thread_id.as_str();
    let queued_message = match text(&run, "userMessageId") {
        Some(id) => message(transaction, thread_id, id)?,
        None => None,
    };
    let now = iso(now);
    let explicit = matches!(command.kind, Kind::QueuedRunCancel { .. });
    let mut events = Vec::new();
    if let Some(message) = &queued_message {
        match model::queued_cancel(message, explicit) {
            Err(refusal) => return Ok(Err(refusal)),
            Ok(model::Cancel::Run) => {}
            Ok(model::Cancel::Wake) => {
                let Some(disposal) = super::delegation::completion::dispose_queued_wake(
                    transaction,
                    thread_id,
                    &run,
                    message,
                    &now,
                )?
                else {
                    return Ok(Err(model::stale_wake(run_id)));
                };
                events = disposal;
            }
        }
    }
    events.extend(cancellation(transaction, thread_id, &run, &now)?);
    Ok(Ok(Plan {
        events,
        ..Plan::default()
    }))
}

/// `queuedRunCancellationEvents`.
pub(crate) fn cancellation(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Map<String, Value>,
    now: &str,
) -> rusqlite::Result<Vec<Event>> {
    let root = match text(run, "rootNodeId") {
        Some(id) => node(transaction, id)?,
        None => None,
    };
    let attempt = match text(run, "activeAttemptId") {
        Some(id) => attempt(transaction, id)?,
        None => None,
    };
    Ok(model::cancellation(
        thread_id,
        run,
        root.as_ref(),
        attempt.as_ref(),
        now,
    ))
}

/// What settling a thread ends ahead of its own event (`thread.settle`): the open questions, which
/// `decide` lets through only when they take their answer as a message, and the `automatic` queued
/// runs, each with the delegated results its wake carries.
pub(crate) fn settle_cancellation(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread: &Thread,
    automatic: &[&str],
    now: i64,
) -> rusqlite::Result<Result<Vec<Event>, Refusal>> {
    let thread_id = thread.id();
    let now_iso = iso(now);
    let mut events = Vec::new();
    let questions = payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
         WHERE thread_id = ?1 AND status = 'pending' \
         ORDER BY created_at ASC, runtime_request_id ASC",
        [thread_id],
    )?;
    for question in &questions {
        let request_id = text(question, "id").unwrap_or_default();
        let node_id = text(question, "nodeId").unwrap_or_default();
        match respond::respond(respond::Respond {
            thread_id,
            thread,
            command_id,
            request_id,
            request: question,
            delivery: None,
            decision: Some("cancel"),
            answers: None,
            node: node(transaction, node_id)?,
            item: request_item(transaction, thread_id, node_id, request_id)?,
            now,
        }) {
            Ok(cancelled) => events.extend(cancelled.events),
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    for run in runs(transaction, thread_id)?
        .iter()
        .filter(|run| text(run, "id").is_some_and(|id| automatic.contains(&id)))
    {
        let queued_message = match text(run, "userMessageId") {
            Some(id) => message(transaction, thread_id, id)?,
            None => None,
        };
        if let Some(message) = &queued_message {
            if let Err(refusal) = model::queued_cancel(message, true) {
                return Ok(Err(refusal));
            }
            if let Some(parent_run_id) = message
                .get("delegatedCompletion")
                .and_then(|completion| completion["parentRunId"].as_str())
            {
                let runs =
                    super::delegation::completion::runs_after(transaction, thread_id, &events)?;
                super::delegation::completion::dispose_cohorts(
                    transaction,
                    thread_id,
                    &runs,
                    super::delegation::completion::Disposal::Settle { parent_run_id },
                    &now_iso,
                    &mut events,
                )?;
            }
        }
        events.extend(cancellation(transaction, thread_id, run, &now_iso)?);
    }
    Ok(Ok(events))
}

/// What archiving a thread cancels (`thread.archive`): its queued and preparing runs, the
/// workspace preparation still running for one, and their attempts and nodes under way.
pub(crate) fn archive_cancellation(
    transaction: &Transaction<'_>,
    thread_id: &str,
    now: &str,
) -> rusqlite::Result<Vec<Event>> {
    cancel_runs(transaction, thread_id, &["queued", "preparing"], true, now)
}

/// What deleting a thread cancels (`planThreadDeletion`): its runs that have not ended, their
/// attempts and nodes under way, and the questions nobody answered.
pub(crate) fn deletion_cancellation(
    transaction: &Transaction<'_>,
    thread_id: &str,
    now: &str,
) -> rusqlite::Result<Vec<Event>> {
    let mut events = cancel_runs(
        transaction,
        thread_id,
        &["preparing", "queued", "starting", "running", "waiting"],
        false,
        now,
    )?;
    let requests: Vec<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = ?1 AND status = 'pending' \
             ORDER BY created_at ASC, runtime_request_id ASC",
        )?
        .query_map([thread_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let requests = requests
        .iter()
        .map(|request| serde_json::from_str(request).unwrap_or_default())
        .collect();
    events.extend(model::deleted_requests(thread_id, requests, now));
    Ok(events)
}

/// The runs of `statuses` cancelled, with the workspace preparation of a preparing one when
/// `preparation`, and their attempts and nodes under way.
fn cancel_runs(
    transaction: &Transaction<'_>,
    thread_id: &str,
    statuses: &[&str],
    preparation: bool,
    now: &str,
) -> rusqlite::Result<Vec<Event>> {
    let runs = runs(transaction, thread_id)?;
    let cancelled = model::cancelled_runs(&runs, statuses);
    let ids: Vec<&str> = cancelled.iter().filter_map(|run| text(run, "id")).collect();
    let listed = json!(ids).to_string();
    let rows = |sql: &str| -> rusqlite::Result<Vec<Map<String, Value>>> {
        transaction
            .prepare_cached(sql)?
            .query_map(rusqlite::params![thread_id, listed], |row| {
                row.get::<_, String>(0)
            })?
            .map(|row| row.map(|payload| serde_json::from_str(&payload).unwrap_or_default()))
            .collect()
    };
    let underway = model::Underway {
        commands: if model::cancels_preparation(&cancelled, preparation) {
            rows(
                "SELECT payload_json FROM orchestration_v2_projection_turn_items \
                 WHERE thread_id = ?1 AND run_id IN (SELECT value FROM json_each(?2)) \
                   AND type = 'command_execution' ORDER BY ordinal ASC, turn_item_id ASC",
            )?
        } else {
            Vec::new()
        },
        attempts: rows(
            "SELECT payload_json FROM orchestration_v2_projection_run_attempts \
             WHERE thread_id = ?1 AND run_id IN (SELECT value FROM json_each(?2)) \
               AND status IN ('pending', 'running') ORDER BY run_id ASC, attempt_ordinal ASC",
        )?,
        nodes: rows(
            "SELECT payload_json FROM orchestration_v2_projection_nodes \
             WHERE thread_id = ?1 AND run_id IN (SELECT value FROM json_each(?2)) \
               AND status IN ('pending', 'running', 'waiting') \
             ORDER BY COALESCE(started_at, ''), node_id ASC",
        )?,
    };
    Ok(model::cancel_runs(
        thread_id,
        &cancelled,
        preparation,
        underway,
        now,
    ))
}

/// `dispatchQueuedRunEdit` of the text, and of the composer context when one is sent.
pub fn queued_edit(
    transaction: &Transaction<'_>,
    command: &Command,
    run_id: &str,
    new_text: &str,
    context: Option<&Value>,
    now: i64,
) -> rusqlite::Result<Decided> {
    if let Err(refusal) = model::edit_text(run_id, new_text) {
        return Ok(Err(refusal));
    }
    let run = match queued_run(transaction, command, run_id)? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let thread_id = command.thread_id.as_str();
    let queued_message = match text(&run, "userMessageId") {
        Some(id) => message(transaction, thread_id, id)?,
        None => None,
    };
    let item = match &queued_message {
        Some(queued_message) => payload(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND type = 'user_message' \
               AND json_extract(payload_json, '$.messageId') = ?2 LIMIT 1",
            [thread_id, text(queued_message, "id").unwrap_or_default()],
        )?,
        None => None,
    };
    let now = iso(now);
    Ok(model::queued_edit(
        model::Edit {
            thread_id,
            run_id,
            new_text,
            context,
            now: &now,
        },
        &run,
        queued_message.as_ref(),
        item,
    ))
}

/// `queue.resume` and `queued-run.start`: every queued run released. The run starts after the
/// command commits (`turns::queue`).
pub fn queue_resume(
    transaction: &Transaction<'_>,
    command: &Command,
    selected: Option<&str>,
    now: i64,
) -> rusqlite::Result<Decided> {
    let thread = match load(transaction, &command.thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let thread_id = command.thread_id.as_str();
    let runs = runs(transaction, thread_id)?;
    let selected_message = match selected
        .and_then(|selected| model::selected_run(&runs, selected))
        .and_then(|run| text(run, "userMessageId"))
    {
        Some(id) => message(transaction, thread_id, id)?,
        None => None,
    };
    let usage_limited = usage_limited(transaction, &runs)?;
    let now = iso(now);
    Ok(model::queue_resume(
        &thread,
        &model::Resume {
            thread_id,
            runs: &runs,
            selected: selected.map(|_| selected_message.as_ref()),
            usage_limited,
            now: &now,
        },
    ))
}

/// `settleInterruptedRun`'s reads: the run's attempt the provider turn ran, and what the run
/// leaves open, settled by `stop::settle_interrupted` when the Stop settles the run itself.
fn settle_interrupted(
    transaction: &Transaction<'_>,
    settling: &stop::Settling<'_>,
    events: &mut Vec<Event>,
    effects: &mut Vec<Effect>,
) -> rusqlite::Result<()> {
    let stop::Settling {
        thread_id,
        run,
        provider_turn,
        ..
    } = *settling;
    let Some(attempt) = attempt(
        transaction,
        text(provider_turn, "runAttemptId").unwrap_or_default(),
    )?
    else {
        return Ok(());
    };
    if !stop::settles(run, &attempt) {
        return Ok(());
    }
    let run_id = text(run, "id").unwrap_or_default();
    let open = stop::Open {
        messages: payloads(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_messages \
             WHERE thread_id = ?1 AND run_id = ?2 AND json_extract(payload_json, '$.streaming') = 1",
            [thread_id, run_id],
        )?,
        subagents: payloads(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_subagents \
             WHERE thread_id = ?1 AND run_id = ?2 AND origin <> 'app_owned' \
             ORDER BY COALESCE(started_at, ''), subagent_id",
            [thread_id, run_id],
        )?,
        delegated: payloads(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_subagents \
             WHERE thread_id = ?1 AND run_id = ?2 AND origin = 'app_owned'",
            [thread_id, run_id],
        )?
        .iter()
        .filter_map(|task| text(task, "id").map(str::to_owned))
        .collect(),
        nodes: payloads(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_nodes \
             WHERE thread_id = ?1 AND run_id = ?2 AND status IN ('pending', 'running', 'waiting')",
            [thread_id, run_id],
        )?,
        items: payloads(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 \
               AND ((type IN ('assistant_message', 'reasoning') \
                     AND status IN ('pending', 'running', 'waiting')) \
                 OR (type IN ('approval_request', 'user_input_request') AND status = 'waiting'))",
            [thread_id, run_id],
        )?,
        requests: payloads(
            transaction,
            "SELECT request.payload_json FROM orchestration_v2_projection_runtime_requests AS request \
             JOIN orchestration_v2_projection_nodes AS node ON node.node_id = request.node_id \
             WHERE request.thread_id = ?1 AND node.run_id = ?2 AND request.status = 'pending'",
            [thread_id, run_id],
        )?,
    };
    stop::settle_interrupted(settling, &attempt, open, events, effects);
    Ok(())
}

/// `settleBackgroundWork` after a Stop: the background work of the runs up to the stopped one
/// is interrupted, and its provider threads' task lists cleared, unless a live session still
/// runs it. A subagent's item ends its native tree with it.
#[allow(clippy::too_many_arguments)]
fn settle_background_work(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Map<String, Value>],
    stopped_provider_thread: Option<&str>,
    through_ordinal: i64,
    live_sessions: &HashSet<String>,
    now: &str,
    events: &mut Vec<Event>,
) -> rusqlite::Result<()> {
    let provider_threads = payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE thread_id = ?1",
        [thread_id],
    )?;
    let background = stop::Background {
        thread_id,
        runs,
        provider_threads: &provider_threads,
        stopped_provider_thread,
        through_ordinal,
        live_sessions,
        now,
    };
    let items = payloads(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND type IN ('command_execution', 'dynamic_tool', 'subagent') \
           AND status IN ('pending', 'running', 'waiting')",
        [thread_id],
    )?;
    let mut child_threads = HashSet::new();
    for interrupted in stop::interrupted_work(&background, items) {
        let dying = (text(&interrupted.payload, "type") == Some("subagent"))
            .then(|| crate::turns::subagents::Dying::of_item(&interrupted.payload));
        events.push(interrupted);
        // A native subagent died with the process too.
        if let Some(dying) = dying {
            crate::turns::subagents::end_trees(
                transaction,
                vec![dying],
                &mut child_threads,
                now,
                events,
            )?;
        }
    }
    events.extend(stop::cleared_tasks(&background));
    Ok(())
}

/// `thread.background-work.settle` after an interrupt (`dispatchBackgroundWorkSettle`): a run
/// the interrupt did not settle through its stream settles here, then the background work of
/// the runs up to the one Stop reached (`stopped_run_id`, or the settled run itself) is
/// interrupted, unless a newer run started since. A single subagent's Stop
/// (`subagent.stop`), whose settle names it, is not sent by tern. A stopped provider thread's task list is
/// cleared without asking its session whether work is left, since Stop asked it to restart its
/// runtime.
pub fn background_settle(
    transaction: &Transaction<'_>,
    command: &Command,
    provider_thread_id: &str,
    provider_turn_id: &str,
    stopped_run_id: Option<&str>,
    live_sessions: &HashSet<String>,
    now: i64,
) -> rusqlite::Result<Decided> {
    if let Err(refusal) = load(transaction, &command.thread_id)? {
        return Ok(Err(refusal));
    }
    let thread_id = command.thread_id.as_str();
    let provider_turn = payload(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
         WHERE thread_id = ?1 AND provider_turn_id = ?2",
        [thread_id, provider_turn_id],
    )?;
    let attempt_id = provider_turn
        .as_ref()
        .and_then(|turn| text(turn, "runAttemptId"))
        .unwrap_or_default();
    let turn_run_id = attempt(transaction, attempt_id)?
        .and_then(|attempt| text(&attempt, "runId").map(str::to_owned));
    let runs = runs(transaction, thread_id)?;
    let Some(stopped) = stop::stopped_run(&runs, turn_run_id.as_deref(), attempt_id) else {
        return Ok(Ok(Plan::default()));
    };
    let now_iso = iso(now);
    let mut events = Vec::new();
    let mut effects = Vec::new();
    if let Some(provider_turn) = &provider_turn
        && text(stopped, "status") == Some("running")
    {
        let root = match text(stopped, "rootNodeId") {
            Some(id) => node(transaction, id)?,
            None => None,
        };
        let provider_thread = match text(stopped, "providerThreadId") {
            Some(id) => provider_thread(transaction, id)?,
            None => None,
        };
        if let (Some(root), Some(provider_thread)) = (root, provider_thread) {
            // `runInterruptReason`: the reason Stop gave.
            let reason: Option<String> = transaction
                .prepare_cached(
                    "SELECT json_extract(payload_json, '$.message') \
                     FROM orchestration_v2_projection_turn_items \
                     WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request' \
                     ORDER BY ordinal DESC LIMIT 1",
                )?
                .query_row(
                    [thread_id, text(stopped, "id").unwrap_or_default()],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            settle_interrupted(
                transaction,
                &stop::Settling {
                    signal: ids::run_signal_item,
                    thread_id,
                    run: stopped,
                    root: &root,
                    provider_turn,
                    provider_thread: &provider_thread,
                    reason: reason.as_deref().unwrap_or(STOPPED_BY_USER),
                    now: &now_iso,
                },
                &mut events,
                &mut effects,
            )?;
        }
    }
    // A new turn may have started since Stop; its work is not this Stop's.
    let reached = stop::reached_run(&runs, stopped_run_id, stopped);
    if !stop::newer_started(&runs, reached) {
        settle_background_work(
            transaction,
            thread_id,
            &runs,
            Some(provider_thread_id),
            reached.get("ordinal").and_then(Value::as_i64).unwrap_or(0),
            live_sessions,
            &now_iso,
            &mut events,
        )?;
    }
    Ok(Ok(Plan {
        events,
        effects,
        ..Plan::default()
    }))
}
