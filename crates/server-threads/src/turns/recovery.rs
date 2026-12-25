//! Recovery (`ProviderRuntimeRecoveryService.reconcile`): no provider process outlives the
//! server, so when own mode starts (`Trigger::Startup`) or shuts down (`Trigger::Shutdown`),
//! every run that was under way is cancelled with a "Server restarted" or "Server shut down" notice, a message the provider never accepted goes back to the held queue,
//! unanswered requests expire (a question becomes answerable by message), live sessions stop and
//! active provider threads go idle. The effects only a live process could finish are cancelled
//! and the others requeued (`EffectOutbox.reconcileAfterProcessLoss`).
//!
//! A turn a restart cut short is continued (`restartContinuationRun`,
//! `continueThreadsAfterServerUpdate`): the reconcile queues `provider-runtime.continue`, whose
//! effect sends the continuation message (`continuation`).
//!
//! Provider-native subagents end with the provider: each open one is cancelled with its node and
//! item, and a native subagent's own thread has its runless root turns, their items and provider
//! turns cancelled, with the background work left running there.
//!
//! Background work a restart cuts (a native subagent cut with its run, a tool call another run
//! left open, a task a provider thread's roster lists) is recorded on the latest run that started
//! on the provider thread that awaited it (`run.background-work-cancelled`), for the
//! continuation and the next turn to mention (`restart_note`). A run that completed continues
//! when such work was what it waited on.
//!
//! Local delegations keep their task rows and completion wakes. Unrecognized child
//! lineages and unsent scheduled or agent prompts keep the conservative recovery path: the
//! thread stays as it is, but the background tasks its provider threads list are dropped, since
//! the processes that ran them are gone and the list would keep the thread waiting for good. A
//! pull request watch is not in such a list (the shell reads it from the thread's links), so it
//! goes on.
//!
//! Each thread is reconciled in a write of its own. One that fails is logged and left for the
//! next restart, and the others still recover.
//!
//! What recovery decides of the records it reads (the runs it rewinds, what it leaves, the held
//! queue's order, how items end, the cut work it notes and the run that continues) is
//! `tern-server-threads-model`'s `turns::recovery`, and the reconcile's events built from them
//! its `turns::recovery::reconcile`; this module reads the records in upstream's order, ends the
//! native subagents and commits the events.

use std::collections::HashSet;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};
use tern_server_threads_model::turns::recovery::reconcile::{
    self, Prompts, Reconcile, left_queued, under_way, unsent_resume_runs,
};
use tern_server_threads_model::turns::recovery::{
    LostWork, Projection, REPLAY_SAFE, continuation_effect, continuation_run, delegation_owns,
    local_delegation, may_be_local_child, may_rewind, replaced_continuation, rewind, unported,
};

use super::ids;
use super::schemas;
use super::subagents;
use crate::db::Database;
use crate::threads::decide::{Event, Plan};
use crate::threads::thread::iso;

pub use tern_server_threads_model::turns::recovery::{PROCESS_BOUND, Trigger};

const NONTERMINAL_RUNS: &str = "('queued', 'preparing', 'starting', 'running', 'waiting')";

/// `getRecoveryThreadIds("runtime")`.
const RUNTIME_THREADS: &str = "
WITH pending_provider_threads AS MATERIALIZED (
  SELECT provider_thread_id, thread_id, owner_node_id
  FROM orchestration_v2_projection_provider_threads
  WHERE status = 'active'
    OR CASE WHEN json_valid(payload_json)
      THEN json_array_length(payload_json, '$.pendingBackgroundTasks') > 0
      ELSE 0 END
)
SELECT thread_id FROM orchestration_v2_projection_threads
WHERE deleted_at IS NULL AND thread_id IN (
  SELECT thread_id FROM orchestration_v2_projection_runs
  WHERE status IN ('preparing', 'starting', 'running', 'waiting')
  UNION
  SELECT thread_id FROM orchestration_v2_projection_runs
  WHERE status = 'queued'
    AND CASE WHEN json_valid(payload_json)
      THEN json_extract(payload_json, '$.queueHeld') IS NOT 1
      ELSE 1 END
  UNION
  SELECT thread_id FROM orchestration_v2_projection_runtime_requests WHERE status = 'pending'
  UNION
  SELECT (
    SELECT bindings.thread_id
    FROM orchestration_v2_projection_provider_session_bindings AS bindings
    JOIN orchestration_v2_projection_threads AS threads ON threads.thread_id = bindings.thread_id
    WHERE bindings.provider_session_id = sessions.provider_session_id
      AND threads.deleted_at IS NULL
    ORDER BY bindings.thread_id LIMIT 1
  )
  FROM orchestration_v2_projection_provider_sessions AS sessions
  WHERE sessions.status NOT IN ('stopped', 'error')
    OR (sessions.status = 'error' AND CASE WHEN json_valid(sessions.payload_json)
      THEN json_array_length(sessions.payload_json, '$.extensionStatuses') > 0
      ELSE 0 END)
  UNION
  SELECT sessions.thread_id
  FROM orchestration_v2_projection_provider_sessions AS sessions
  WHERE sessions.status NOT IN ('stopped', 'error')
    AND sessions.thread_id IS NOT NULL
    AND NOT EXISTS (
      SELECT 1 FROM orchestration_v2_projection_provider_session_bindings AS bindings
      WHERE bindings.provider_session_id = sessions.provider_session_id
    )
  UNION
  SELECT thread_id FROM pending_provider_threads
  UNION
  SELECT nodes.thread_id FROM pending_provider_threads
  CROSS JOIN orchestration_v2_projection_nodes AS nodes
    ON nodes.node_id = pending_provider_threads.owner_node_id
  UNION
  SELECT subagents.thread_id FROM pending_provider_threads
  CROSS JOIN orchestration_v2_projection_subagents AS subagents
    ON subagents.provider_thread_id = pending_provider_threads.provider_thread_id
  WHERE subagents.origin = 'provider_native'
  UNION
  SELECT subagents.child_thread_id FROM orchestration_v2_projection_subagents AS subagents
  WHERE subagents.child_thread_id IS NOT NULL
    AND EXISTS (
      SELECT 1 FROM orchestration_v2_projection_nodes AS node
      WHERE node.thread_id = subagents.child_thread_id
        AND node.status IN ('pending', 'starting', 'running', 'waiting')
        AND node.run_id IS NULL
        AND node.kind = 'root_turn'
    )
  UNION
  SELECT thread_id FROM orchestration_v2_projection_subagents
  WHERE origin = 'provider_native' AND status IN ('pending', 'running', 'waiting')
  UNION
  SELECT item.thread_id FROM orchestration_v2_projection_turn_items AS item
  WHERE NOT EXISTS (
      SELECT 1 FROM orchestration_v2_projection_runs AS run
      WHERE run.run_id = item.run_id AND run.status = 'rolled_back'
    )
    AND type IN ('command_execution', 'dynamic_tool', 'subagent')
    AND status IN ('pending', 'running', 'waiting')
  UNION
  SELECT thread_id FROM orchestration_v2_effect_outbox WHERE status IN ('pending', 'running')
)
ORDER BY updated_at ASC, thread_id ASC";

type Record = Map<String, Value>;

fn rows(
    transaction: &Transaction<'_>,
    sql: &str,
    thread_id: &str,
) -> rusqlite::Result<Vec<Record>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_map([thread_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect())
}

fn read(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Option<Projection>> {
    let thread: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .optional()?;
    let Some(thread) = thread.and_then(|text| serde_json::from_str(&text).ok()) else {
        return Ok(None);
    };
    let live_runs = format!(
        "SELECT run_id FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND status IN {NONTERMINAL_RUNS}"
    );
    let runs = rows(
        transaction,
        &format!(
            "SELECT payload_json FROM orchestration_v2_projection_runs AS run
             WHERE run.thread_id = ?1 AND (
               run.status IN {NONTERMINAL_RUNS}
               OR run.run_id = (SELECT latest.run_id FROM orchestration_v2_projection_runs AS latest
                 WHERE latest.thread_id = ?1 ORDER BY latest.ordinal DESC LIMIT 1)
               OR run.run_id IN (SELECT item.run_id FROM orchestration_v2_projection_turn_items AS item
                 WHERE item.thread_id = ?1 AND item.type IN ('command_execution', 'dynamic_tool', 'subagent')
                   AND item.status IN ('pending', 'running', 'waiting') AND item.run_id IS NOT NULL))
             ORDER BY run.ordinal ASC"
        ),
        thread_id,
    )?;
    let attempts = rows(
        transaction,
        &format!(
            "SELECT payload_json FROM orchestration_v2_projection_run_attempts
             WHERE thread_id = ?1 AND run_id IN ({live_runs})
             ORDER BY run_id ASC, attempt_ordinal ASC"
        ),
        thread_id,
    )?;
    let nodes = rows(
        transaction,
        &format!(
            "SELECT node.payload_json FROM orchestration_v2_projection_nodes AS node
             WHERE node.thread_id = ?1 AND node.status IN ('pending', 'starting', 'running', 'waiting')
               AND ((node.run_id IS NULL AND node.kind = 'root_turn')
                 OR node.node_id IN (SELECT node_id FROM orchestration_v2_projection_runtime_requests
                   WHERE thread_id = ?1 AND status = 'pending' AND kind = 'user_input')
                 OR node.run_id IN ({live_runs})
                 OR node.node_id IN (SELECT item.node_id FROM orchestration_v2_projection_turn_items AS item
                   WHERE item.thread_id = ?1 AND item.type IN ('command_execution', 'dynamic_tool', 'subagent')
                     AND item.status IN ('pending', 'running', 'waiting')))
             ORDER BY COALESCE(node.started_at, ''), node.node_id ASC"
        ),
        thread_id,
    )?;
    let subagents = rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_subagents
         WHERE thread_id = ?1 AND status IN ('pending', 'starting', 'running', 'waiting')",
        thread_id,
    )?;
    let sessions = rows(
        transaction,
        &format!(
            "SELECT session.payload_json FROM orchestration_v2_projection_provider_sessions AS session
             WHERE (session.provider_session_id IN (SELECT binding.provider_session_id
                 FROM orchestration_v2_projection_provider_session_bindings AS binding
                 WHERE binding.thread_id = ?1)
               AND (session.status NOT IN ('stopped', 'error')
                 OR (session.status = 'error' AND CASE WHEN json_valid(session.payload_json)
                   THEN json_array_length(session.payload_json, '$.extensionStatuses') > 0 ELSE 0 END)
                 OR session.provider_session_id IN (SELECT provider_thread.provider_session_id
                   FROM orchestration_v2_projection_provider_threads AS provider_thread
                   WHERE provider_thread.provider_thread_id IN (SELECT run.provider_thread_id
                     FROM orchestration_v2_projection_runs AS run
                     WHERE run.thread_id = ?1 AND run.status IN {NONTERMINAL_RUNS}))))
               OR (session.thread_id = ?1 AND session.status NOT IN ('stopped', 'error')
                 AND NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_session_bindings AS binding
                   WHERE binding.provider_session_id = session.provider_session_id))
             ORDER BY session.updated_at ASC, session.provider_session_id ASC"
        ),
        thread_id,
    )?
    .iter()
    .map(schemas::provider_session)
    .collect();
    let provider_threads = rows(
        transaction,
        &format!(
            "SELECT provider_thread.payload_json FROM orchestration_v2_projection_provider_threads AS provider_thread
             WHERE provider_thread.provider_thread_id IN (
                 SELECT provider_thread_id FROM orchestration_v2_projection_provider_threads WHERE thread_id = ?1
                 UNION
                 SELECT owned.provider_thread_id FROM orchestration_v2_projection_provider_threads AS owned
                 CROSS JOIN orchestration_v2_projection_nodes AS owner ON owner.node_id = owned.owner_node_id
                 WHERE owned.owner_node_id IS NOT NULL AND owner.thread_id = ?1
                 UNION
                 SELECT provider_thread_id FROM orchestration_v2_projection_subagents
                 WHERE thread_id = ?1 AND provider_thread_id IS NOT NULL AND origin = 'provider_native')
               AND (provider_thread.status = 'active'
                 OR CASE WHEN json_valid(provider_thread.payload_json)
                   THEN json_array_length(provider_thread.payload_json, '$.pendingBackgroundTasks') > 0 ELSE 0 END
                 OR provider_thread.provider_thread_id IN (SELECT run.provider_thread_id
                   FROM orchestration_v2_projection_runs AS run WHERE run.thread_id = ?1 AND run.status IN {NONTERMINAL_RUNS})
                 OR provider_thread.provider_thread_id IN (SELECT item.provider_thread_id
                   FROM orchestration_v2_projection_turn_items AS item
                   WHERE item.thread_id = ?1 AND item.status IN ('pending', 'running', 'waiting'))
                 OR provider_thread.provider_thread_id IN (SELECT run.provider_thread_id
                   FROM orchestration_v2_projection_turn_items AS item
                   JOIN orchestration_v2_projection_runs AS run ON run.run_id = item.run_id
                   WHERE item.thread_id = ?1 AND item.status IN ('pending', 'running', 'waiting')))
             ORDER BY COALESCE(provider_thread.first_run_ordinal, 0), provider_thread.provider_thread_id ASC"
        ),
        thread_id,
    )?
    .iter()
    .map(|stored| schemas::provider_thread(stored).unwrap_or_else(|| stored.clone()))
    .collect();
    let provider_turns = rows(
        transaction,
        &format!(
            "SELECT provider_turn.payload_json FROM orchestration_v2_projection_provider_turns AS provider_turn
             WHERE provider_turn.thread_id = ?1
               AND provider_turn.status IN ('pending', 'starting', 'running', 'waiting')
               AND (provider_turn.run_attempt_id IN (SELECT attempt_id FROM orchestration_v2_projection_run_attempts
                   WHERE thread_id = ?1 AND run_id IN ({live_runs}))
                 OR (provider_turn.run_attempt_id IS NULL AND provider_turn.node_id IN (
                   SELECT node_id FROM orchestration_v2_projection_nodes WHERE thread_id = ?1
                     AND run_id IS NULL AND kind = 'root_turn' AND status IN ('pending', 'running', 'waiting'))))
             ORDER BY provider_turn.provider_thread_id ASC, provider_turn.ordinal ASC"
        ),
        thread_id,
    )?;
    let requests = rows(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runtime_requests
         WHERE thread_id = ?1 AND status = 'pending' ORDER BY created_at ASC, runtime_request_id ASC",
        thread_id,
    )?;
    let messages = rows(
        transaction,
        &format!(
            "SELECT message.payload_json FROM orchestration_v2_projection_runs AS message_run
             CROSS JOIN orchestration_v2_projection_messages AS message ON message.run_id = message_run.run_id
             WHERE message_run.thread_id = ?1 AND message_run.status IN {NONTERMINAL_RUNS}
               AND message.thread_id = ?1 AND message.streaming = 1
             ORDER BY message.created_at ASC, message.message_id ASC"
        ),
        thread_id,
    )?;
    let items = rows(
        transaction,
        &format!(
            "SELECT item.payload_json FROM orchestration_v2_projection_turn_items AS item
             WHERE item.thread_id = ?1 AND item.status IN ('pending', 'running', 'waiting')
               AND (item.run_id IN ({live_runs})
                 OR item.type IN ('command_execution', 'dynamic_tool', 'subagent')
                 OR (item.type = 'user_input_request' AND json_extract(item.payload_json, '$.requestId') IN (
                   SELECT runtime_request_id FROM orchestration_v2_projection_runtime_requests
                   WHERE thread_id = ?1 AND status = 'pending' AND kind = 'user_input'))
                 OR (item.run_id IS NULL AND item.node_id IN (SELECT node_id FROM orchestration_v2_projection_nodes
                   WHERE thread_id = ?1 AND run_id IS NULL AND kind = 'root_turn'
                     AND status IN ('pending', 'running', 'waiting'))))
             ORDER BY item.ordinal ASC, item.turn_item_id ASC"
        ),
        thread_id,
    )?;
    Ok(Some(Projection {
        thread,
        runs,
        attempts,
        nodes,
        subagents,
        sessions,
        provider_threads,
        provider_turns,
        requests,
        messages,
        items,
    }))
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn status(record: &Record) -> &str {
    text(record, "status").unwrap_or_default()
}

/// Whether a provider turn of the run's attempts proves the provider accepted its prompt.
fn accepted(transaction: &Transaction<'_>, run: &Record) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns
               WHERE run_attempt_id = ?2 OR run_attempt_id IN (
                 SELECT attempt_id FROM orchestration_v2_projection_run_attempts WHERE run_id = ?1))",
        )?
        .query_row(
            params![text(run, "id"), text(run, "activeAttemptId")],
            |row| row.get(0),
        )
}

fn message(transaction: &Transaction<'_>, id: &str) -> rusqlite::Result<Option<Record>> {
    let stored: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_messages WHERE message_id = ?1",
        )?
        .query_row([id], |row| row.get(0))
        .optional()?;
    Ok(stored.and_then(|text| serde_json::from_str(&text).ok()))
}

/// The user message items of the given runs, in their order.
fn user_messages(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_ids: &Value,
) -> rusqlite::Result<Vec<Record>> {
    let items = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items
             WHERE thread_id = ?1 AND type = 'user_message' AND run_id IN (SELECT value FROM json_each(?2))
             ORDER BY ordinal ASC, turn_item_id ASC",
        )?
        .query_map(params![thread_id, run_ids.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(items
        .into_iter()
        .filter_map(|text| serde_json::from_str::<Record>(&text).ok())
        .collect())
}

/// The command for a thread recovery leaves as it is: the background tasks its provider threads
/// list ended with their processes, so the lists are cleared and the runs that waited on them
/// note what was cut.
fn left_as_it_is(decide: &Reconcile<'_>, projection: &Projection) -> Option<(String, Plan)> {
    let mut lost = LostWork::default();
    let mut events = decide.ended_tasks(projection, &mut lost);
    if events.is_empty() {
        return None;
    }
    events.extend(decide.notes(&lost, &projection.runs));
    let plan = Plan {
        events,
        ..Plan::default()
    };
    Some((decide.command_id(), plan))
}

/// `reconcileProjection` for one thread: the command it commits, or `None` when nothing changes.
fn reconcile(
    transaction: &Transaction<'_>,
    thread_id: &str,
    trigger: Trigger,
    continue_after_restart: bool,
    now_millis: i64,
) -> rusqlite::Result<Option<(String, Plan)>> {
    let Some(mut projection) = read(transaction, thread_id)? else {
        return Ok(None);
    };
    let now = iso(now_millis);
    // `rewindUnacceptedRuns`: a run marked running before its provider accepted the prompt.
    for run in &mut projection.runs {
        if may_rewind(run) && !accepted(transaction, run)? {
            rewind(run);
        }
    }
    let mut runs: Vec<Record> = Vec::new();
    for run in projection.runs.iter().filter(|run| under_way(run)) {
        if status(run) == "waiting" {
            let replayable: bool = transaction
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM orchestration_v2_effect_outbox WHERE command_id = ?1
                       AND effect_type = 'checkpoint.capture' AND status IN ('pending', 'running'))",
                )?
                .query_row([format!("command:effect:checkpoint.capture:{}", text(run, "id").unwrap_or_default())], |row| row.get(0))?;
            if replayable {
                continue;
            }
        }
        runs.push(run.clone());
    }
    let live: Vec<&Record> = runs.iter().collect();
    // Only recover local app-owned tasks. A provider-native child or an
    // incomplete imported lineage must keep its existing recovery rules.
    let local_child = may_be_local_child(&projection.thread)
        && transaction
            .prepare_cached(
                "SELECT 1 FROM orchestration_v2_projection_subagents
            WHERE thread_id=?1 AND child_thread_id=?2 AND subagent_id=?3 AND origin='app_owned'",
            )?
            .exists(rusqlite::params![
                projection.thread["lineage"]["parentThreadId"].as_str(),
                thread_id,
                projection.thread["forkedFrom"]["nodeId"].as_str()
            ])?;
    let local = local_delegation(&projection, local_child);
    let decide = Reconcile {
        thread_id,
        trigger,
        now: now.clone(),
        signal: ids::run_signal_item,
    };
    if !local && let Some(what) = unported(&projection, &live) {
        tracing::warn!(
            thread = thread_id,
            "recovery leaves a thread holding {what} as it is"
        );
        return Ok(left_as_it_is(&decide, &projection));
    }
    let requests = reconcile::requests(&projection);
    let detail = decide.detail();
    let detail = detail.as_str();
    let command_id = decide.command_id();
    let mut events: Vec<Event> = Vec::new();
    let mut lost = LostWork::default();
    let unstarted = reconcile::unstarted(&runs, &projection);
    let mut queued = reconcile::queued(&projection);
    let mut queued_messages: Vec<Record> = Vec::new();
    for run in unstarted.iter().chain(&queued) {
        if let Some(found) = message(transaction, text(run, "userMessageId").unwrap_or_default())? {
            queued_messages.push(found);
        }
    }
    let prompts = Prompts::new(&queued_messages);
    // The delegation follower owns queued completions. Leave their position and
    // delivery intact while reconciling the interrupted provider turn.
    if local {
        queued.retain(|run| !delegation_owns(run, &queued_messages));
    }
    if let Some(what) = left_queued(
        trigger,
        continue_after_restart,
        &queued,
        &unstarted,
        prompts,
    ) {
        tracing::warn!(
            thread = thread_id,
            "recovery leaves a thread with {what} as it is"
        );
        return Ok(left_as_it_is(&decide, &projection));
    }
    let retryable_runs = reconcile::retryable_runs(&unstarted, prompts);
    events.extend(decide.retried(&retryable_runs, &projection));
    if !retryable_runs.is_empty() {
        let ids: Vec<&str> = retryable_runs
            .iter()
            .filter_map(|run| text(run, "id"))
            .collect();
        let items = user_messages(transaction, thread_id, &json!(ids))?;
        events.extend(decide.retried_prompts(&items, &retryable_runs, prompts));
    }
    events.extend(decide.requeue(&mut runs, &retryable_runs, &queued, prompts));
    let unsent_resume_run_ids = unsent_resume_runs(&runs);
    events.extend(decide.limit_recovery(&projection.thread, &unsent_resume_run_ids, &command_id));
    let mut unsent_resume_prompt_ids = HashSet::new();
    if !unsent_resume_run_ids.is_empty() {
        let items = user_messages(transaction, thread_id, &json!(unsent_resume_run_ids))?;
        let (resumed, ids) = decide.resume_prompts(&items);
        events.extend(resumed);
        unsent_resume_prompt_ids = ids;
    }
    events.extend(decide.request_events(&requests));
    events.extend(decide.ended_runs(
        &runs,
        &projection,
        &requests.message_nodes,
        &unsent_resume_run_ids,
        &unsent_resume_prompt_ids,
        &mut lost,
    ));
    events.extend(decide.stale_items(&runs, &projection, &mut lost));
    // No provider process survives the server: open native subagents never report, and a native
    // subagent's thread has no runs to end its runless root turns.
    for subagent in &projection.subagents {
        let ended = subagents::end_orphaned(
            transaction,
            text(subagent, "id").unwrap_or_default(),
            "cancelled",
            &now,
            &events,
        )?;
        events.extend(ended);
    }
    let ended = subagents::end_runless_root_turns(
        transaction,
        thread_id,
        text(&projection.thread, "providerInstanceId"),
        "cancelled",
        &now,
        &events,
    )?;
    events.extend(ended);
    events.extend(decide.provider_threads(&projection, &mut lost));
    events.extend(decide.sessions(&projection));
    events.extend(decide.notes(&lost, &projection.runs));
    let mut effects = Vec::new();
    if trigger == Trigger::Startup
        && continue_after_restart
        && let Some(run) = continuation_run(&projection, now_millis)
    {
        let mut previous = None;
        if let Some(effect_id) = replaced_continuation(&run) {
            let request: Option<String> = transaction
                .prepare_cached(
                    "SELECT payload_json FROM orchestration_v2_effect_outbox WHERE effect_id = ?1",
                )?
                .query_row([effect_id], |row| row.get(0))
                .optional()?;
            previous = request.and_then(|text| serde_json::from_str::<Value>(&text).ok());
        }
        effects.push(continuation_effect(&run, previous.as_ref()));
    }
    if events.is_empty() {
        crate::threads::effects::cancel_unsettled(transaction, thread_id, PROCESS_BOUND, detail)?;
        return Ok(None);
    }
    Ok(Some((
        command_id,
        Plan {
            events,
            effects,
            cancel_unsettled: Some((PROCESS_BOUND, detail.to_owned())),
            ..Plan::default()
        },
    )))
}

/// `EffectOutbox.reconcileAfterProcessLoss`.
fn reconcile_outbox(transaction: &Transaction<'_>, now: &str) -> rusqlite::Result<()> {
    let list = |types: &[&str]| json!(types).to_string();
    transaction.execute(
        "UPDATE orchestration_v2_effect_outbox SET status = 'cancelled', lease_owner = NULL,
           completed_at = ?1, updated_at = ?1,
           last_error = 'Cancelled because the server process ended before the effect completed.'
         WHERE status IN ('pending', 'running') AND effect_type IN (SELECT value FROM json_each(?2))",
        params![now, list(PROCESS_BOUND)],
    )?;
    transaction.execute(
        "UPDATE orchestration_v2_effect_outbox SET status = 'pending', lease_owner = NULL,
           available_at = ?1, updated_at = ?1,
           last_error = 'Requeued after the previous server process ended.'
         WHERE status = 'running' AND effect_type IN (SELECT value FROM json_each(?2))",
        params![now, list(REPLAY_SAFE)],
    )?;
    Ok(())
}

/// Reconciles every thread a restart or shutdown left work in, then the outbox. Returns the
/// threads with effects left to run. `continues` says whether a project's threads continue
/// after a restart (`continueThreadsAfterServerUpdate`).
pub fn recover(
    db: &Database,
    trigger: Trigger,
    continues: &dyn Fn(&str) -> bool,
) -> rusqlite::Result<Vec<String>> {
    let threads: Vec<String> = db.read(|transaction| {
        transaction
            .prepare(RUNTIME_THREADS)?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()
    })?;
    for thread_id in &threads {
        let reconciled = db.write(|transaction| {
            let project: Option<String> = transaction
                .prepare_cached(
                    "SELECT project_id FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
                )?
                .query_row([thread_id], |row| row.get(0))
                .optional()?
                .flatten();
            let continues = continues(project.as_deref().unwrap_or_default());
            let now = Timestamp::now().as_millisecond();
            if let Some((command_id, plan)) =
                reconcile(transaction, thread_id, trigger, continues, now)?
            {
                crate::threads::commit(
                    transaction,
                    &command_id,
                    thread_id,
                    "provider-runtime.reconcile",
                    &plan,
                )?;
            }
            Ok::<_, rusqlite::Error>(())
        });
        if let Err(error) = reconciled {
            tracing::error!(thread = thread_id, %error, "a thread was not recovered");
        }
    }
    db.write(|transaction| {
        reconcile_outbox(transaction, &iso(Timestamp::now().as_millisecond()))?;
        transaction
            .prepare(
                "SELECT DISTINCT thread_id FROM orchestration_v2_effect_outbox WHERE status = 'pending'",
            )?
            .query_map([], |row| row.get(0))?
            .collect()
    })
}
