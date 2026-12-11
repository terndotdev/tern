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
//! Not ported: delegated tasks, waiting runs, and resends of scheduled and agent prompts. A
//! thread holding any of it is left as it is, with a warning.

use std::collections::HashSet;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use super::ids;
use super::restart_note::{self, never_started, ran_after};
use super::schemas::{self, RUN};
use super::subagents;
use crate::db::Database;
use crate::threads::decide::{Effect, Event, Plan};
use crate::threads::thread::iso;

/// `PROCESS_BOUND_EFFECT_TYPES`: effects only the process that queued them could finish.
pub const PROCESS_BOUND: &[&str] = &[
    "provider-session.apply-model-selection",
    "provider-session.apply-thread-title",
    "provider-turn.start",
    "provider-turn.interrupt",
    "provider-turn.steer",
    "provider-turn.restart",
    "runtime-request.respond",
];

/// `REPLAY_SAFE_EFFECT_TYPES_AFTER_PROCESS_LOSS`.
const REPLAY_SAFE: &[&str] = &[
    "provider-runtime.continue",
    "provider-session.detach",
    "provider-thread.rollback",
    "checkpoint.capture",
    "scheduled-tasks.cleanup",
    "terminal.cleanup",
    "preview.cleanup",
    "attachment.cleanup",
    "thread-content.purge",
    "thread-title.generate",
    "delegated-tasks.stop",
];

/// What ended the provider work: a restart, found when own mode starts, or a shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Startup,
    Shutdown,
}

impl Trigger {
    fn name(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Shutdown => "shutdown",
        }
    }

    fn past(self) -> &'static str {
        match self {
            Self::Startup => "restarted",
            Self::Shutdown => "shut down",
        }
    }
}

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

/// `getRuntimeRecoveryProjection`, the records recovery decides on.
#[derive(Default)]
struct Projection {
    thread: Record,
    runs: Vec<Record>,
    attempts: Vec<Record>,
    nodes: Vec<Record>,
    subagents: Vec<Record>,
    sessions: Vec<Record>,
    provider_threads: Vec<Record>,
    provider_turns: Vec<Record>,
    requests: Vec<Record>,
    messages: Vec<Record>,
    items: Vec<Record>,
}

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

fn nonterminal_item(status: &str) -> bool {
    matches!(status, "pending" | "running" | "waiting")
}

fn background_capable(kind: &str) -> bool {
    matches!(kind, "command_execution" | "dynamic_tool" | "subagent")
}

/// Why own mode leaves the thread as it is, when it holds work recovery does not port.
fn unported(projection: &Projection, live: &[&Record]) -> Option<&'static str> {
    if projection
        .subagents
        .iter()
        .any(|subagent| text(subagent, "origin") != Some("provider_native"))
    {
        return Some("delegated tasks");
    }
    if live.iter().any(|run| status(run) == "waiting") {
        return Some("a run waiting on background work");
    }
    if projection.thread["lineage"]["relationshipToParent"] == "subagent"
        && !is_native_subagent(&projection.thread)
    {
        return Some("a delegated subagent thread");
    }
    None
}

/// `isProviderNativeSubagentThread`.
fn is_native_subagent(thread: &Record) -> bool {
    thread["lineage"]["relationshipToParent"] == "subagent"
        && thread.get("creationSource") == Some(&json!("provider"))
}

/// `isAppOwnedDelegation`, for a subagent record or item.
fn app_owned_delegation(task: &Record) -> bool {
    text(task, "origin") == Some("app_owned")
        && (task.get("childThreadId").is_some_and(|id| !id.is_null())
            || task.contains_key("remoteChild"))
}

/// `awaitingProviderThreadId`.
fn awaiting_provider_thread<'a>(item: &'a Record, runs: &'a [Record]) -> Option<&'a str> {
    let run_thread = runs
        .iter()
        .find(|run| run.get("id") == item.get("runId"))
        .and_then(|run| text(run, "providerThreadId"));
    if text(item, "type") == Some("subagent") && text(item, "origin") == Some("provider_native") {
        run_thread.or_else(|| text(item, "providerThreadId"))
    } else {
        text(item, "providerThreadId").or(run_thread)
    }
}

/// The background work the reconcile cancels, by the provider thread that awaited it, in the
/// order upstream's map keeps (`recordCancelledBackgroundWork`).
#[derive(Default)]
struct LostWork {
    by_thread: Vec<(String, Vec<restart_note::Work>)>,
    native_ids: Vec<String>,
}

impl LostWork {
    fn record(&mut self, provider_thread_id: Option<&str>, work: restart_note::Work) {
        let Some(id) = provider_thread_id else {
            return;
        };
        match self.by_thread.iter_mut().find(|(thread, _)| thread == id) {
            Some((_, list)) => list.push(work),
            None => self.by_thread.push((id.to_owned(), vec![work])),
        }
    }

    /// `recordCancelledBackgroundItem`.
    fn record_item(&mut self, item: &Record, projection: &Projection) {
        if !background_capable(text(item, "type").unwrap_or_default()) {
            return;
        }
        let awaiting = awaiting_provider_thread(item, &projection.runs);
        let own_thread = if text(item, "providerThreadId") == awaiting {
            None
        } else {
            projection
                .provider_threads
                .iter()
                .find(|thread| thread.get("id") == item.get("providerThreadId"))
        };
        let resume = own_thread.and_then(|thread| {
            thread.get("nativeThreadRef").unwrap_or(&Value::Null)["nativeId"].as_str()
        });
        let Some(mut work) = restart_note::cancelled_turn_item_work(item, resume) else {
            return;
        };
        let native_id = item.get("nativeItemRef").unwrap_or(&Value::Null)["nativeId"].as_str();
        // The roster lists this shell too, by its own id or the item's: record it once, keeping
        // its wait.
        let roster_task = match native_id {
            Some(native) if text(item, "type") == Some("command_execution") => projection
                .provider_threads
                .iter()
                .find(|thread| text(thread, "id") == awaiting)
                .and_then(|thread| {
                    thread
                        .get("pendingBackgroundTasks")
                        .and_then(Value::as_array)
                })
                .and_then(|tasks| {
                    tasks.iter().filter_map(Value::as_object).find(|task| {
                        text(task, "taskId") == Some(native)
                            || text(task, "nativeItemId") == Some(native)
                    })
                }),
            _ => None,
        };
        if roster_task.is_some_and(|task| task.get("awaited") == Some(&json!(true))) {
            work.insert("awaited".into(), json!(true));
        }
        self.record(awaiting, work);
        if let Some(native) = native_id {
            self.native_ids.push(native.to_owned());
        }
        if let Some(task_id) = roster_task.and_then(|task| text(task, "taskId")) {
            self.native_ids.push(task_id.to_owned());
        }
    }
}

/// `hasOpenAwaitedWork`: work the run's provider thread waits on that a restart cuts. App-owned
/// delegations continue in their own threads and report back.
fn has_open_awaited_work(projection: &Projection, provider_thread: &Record) -> bool {
    let open_item = projection.items.iter().any(|item| {
        nonterminal_item(status(item))
            && !(text(item, "type") == Some("subagent") && app_owned_delegation(item))
            && restart_note::cancelled_turn_item_work(item, None)
                .is_some_and(|work| restart_note::is_awaited(&work))
            && awaiting_provider_thread(item, &projection.runs) == text(provider_thread, "id")
    });
    open_item
        || (provider_thread
            .get("ownerNodeId")
            .is_none_or(Value::is_null)
            && provider_thread
                .get("pendingBackgroundTasks")
                .and_then(Value::as_array)
                .is_some_and(|tasks| {
                    tasks.iter().filter_map(Value::as_object).any(|task| {
                        restart_note::is_awaited(&restart_note::cancelled_roster_task_work(task))
                    })
                }))
}

/// `resolveStaleBackgroundItemProviderInstanceId`.
fn stale_item_instance(item: &Record, projection: &Projection) -> Option<String> {
    if let Some(run) = projection.runs.iter().find(|run| {
        item.get("runId").is_some_and(|id| !id.is_null()) && run.get("id") == item.get("runId")
    }) {
        return text(run, "providerInstanceId").map(str::to_owned);
    }
    if text(item, "type") == Some("subagent") {
        return text(item, "providerInstanceId").map(str::to_owned);
    }
    if let Some(provider_thread) = text(item, "providerThreadId").and_then(|id| {
        projection
            .provider_threads
            .iter()
            .find(|thread| text(thread, "id") == Some(id))
    }) {
        return text(provider_thread, "providerInstanceId").map(str::to_owned);
    }
    projection
        .provider_threads
        .first()
        .map_or(&projection.thread, |thread| thread)
        .get("providerInstanceId")
        .and_then(Value::as_str)
        .map(str::to_owned)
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

/// `queuedRunsInDeliveryOrder`, for runs none of whose messages is a delegated completion.
fn delivery_order(queued: &[Record]) -> Vec<Record> {
    let mut queued = queued.to_vec();
    let position = |run: &Record| {
        run.get("queuePosition")
            .and_then(Value::as_i64)
            .unwrap_or_else(|| run["ordinal"].as_i64().unwrap_or_default())
    };
    queued.sort_by(|left, right| {
        position(left)
            .cmp(&position(right))
            .then(left["ordinal"].as_i64().cmp(&right["ordinal"].as_i64()))
    });
    queued
}

/// `restartContinuationBlocked`, for the records own mode keeps.
fn continuation_blocked(projection: &Projection, source: &Record, now: i64, settled: bool) -> bool {
    let thread = &projection.thread;
    let snoozed = thread
        .get("snoozedUntil")
        .and_then(Value::as_str)
        .and_then(|until| until.parse::<Timestamp>().ok())
        .is_some_and(|until| until.as_millisecond() > now);
    if !thread.get("archivedAt").is_none_or(Value::is_null)
        || !thread.get("deletedAt").is_none_or(Value::is_null)
        || thread.get("settledOverride") == Some(&json!("settled"))
        || snoozed
    {
        return true;
    }
    let attempt = text(source, "activeAttemptId");
    let turn = projection
        .provider_turns
        .iter()
        .filter(|turn| text(turn, "runAttemptId") == attempt)
        .max_by_key(|turn| turn["ordinal"].as_i64().unwrap_or_default());
    if !settled
        && turn.is_some_and(|turn| matches!(status(turn), "completed" | "failed" | "interrupted"))
    {
        return true;
    }
    projection.requests.iter().any(|request| {
        !matches!(
            text(request, "kind"),
            Some("dynamic_tool_call" | "auth_refresh")
        ) && request["responseCapability"]["type"] != "message"
            && status(request) == "pending"
    })
}

/// `restartContinuationRun`: the run a restart cut short that should continue, if any.
fn continuation_run(projection: &Projection, now: i64) -> Option<Record> {
    let run = projection
        .runs
        .iter()
        .filter(|run| status(run) != "queued" && !never_started(run))
        .fold(None::<&Record>, |latest, run| match latest {
            Some(latest) if !ran_after(run, latest) => Some(latest),
            _ => Some(run),
        })?;
    let prepared = status(run) == "starting" && run.contains_key("restartContinuationOfRunId");
    let settled = matches!(status(run), "completed" | "waiting");
    if status(run) != "running" && !prepared && !settled {
        return None;
    }
    if continuation_blocked(projection, run, now, settled) {
        return None;
    }
    let live_turn_required = !prepared && !settled;
    if projection.thread.get("providerInstanceId") != run.get("providerInstanceId") {
        return None;
    }
    let provider_thread = projection
        .provider_threads
        .iter()
        .find(|thread| thread.get("id") == run.get("providerThreadId"))?;
    let native = &provider_thread["nativeThreadRef"];
    if provider_thread.get("appThreadId") != projection.thread.get("id")
        || !provider_thread
            .get("ownerNodeId")
            .is_none_or(Value::is_null)
        || provider_thread.get("providerInstanceId") != run.get("providerInstanceId")
        || native["nativeId"].is_null()
        || native["strength"] != "strong"
        || native["driver"] != provider_thread["driver"]
        || (live_turn_required && status(provider_thread) != "active")
        || matches!(status(provider_thread), "closed" | "archived")
    {
        return None;
    }
    let session = projection
        .sessions
        .iter()
        .find(|session| session.get("id") == provider_thread.get("providerSessionId"))?;
    if session.get("providerInstanceId") != run.get("providerInstanceId")
        || session.get("driver") != provider_thread.get("driver")
        || (!prepared && matches!(status(session), "stopped" | "error"))
    {
        return None;
    }
    // Settled runs continue only for work they wait on, and need a live session so stale
    // crash records cannot wake them.
    if settled {
        return has_open_awaited_work(projection, provider_thread).then(|| run.clone());
    }
    if live_turn_required
        && !projection.provider_turns.iter().any(|turn| {
            turn.get("providerThreadId") == provider_thread.get("id")
                && turn.get("runAttemptId") == run.get("activeAttemptId")
                && status(turn) == "running"
        })
    {
        return None;
    }
    Some(run.clone())
}

/// `cancelledItem`.
fn cancelled_item(item: &Record, now: &str) -> Record {
    let mut out = item.clone();
    if text(item, "type") == Some("secret_request") && text(item, "secretStatus") == Some("pending")
    {
        out.insert("status".into(), json!("cancelled"));
        out.insert("secretStatus".into(), json!("cancelled"));
    } else {
        if out.contains_key("streaming") {
            out.insert("streaming".into(), json!(false));
        }
        out.insert("status".into(), json!("cancelled"));
    }
    out.insert("completedAt".into(), json!(now));
    out.insert("updatedAt".into(), json!(now));
    out
}

fn with(record: &Record, changes: &[(&str, Value)]) -> Record {
    let mut out = record.clone();
    for (key, value) in changes {
        out.insert((*key).to_owned(), value.clone());
    }
    out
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
        let rewinds = status(run) == "running"
            || (status(run) == "starting" && !run.get("startedAt").is_none_or(Value::is_null));
        if rewinds
            && run.get("activeAttemptId").is_some_and(|id| !id.is_null())
            && !accepted(transaction, run)?
        {
            run.insert("status".into(), json!("starting"));
            run.insert("startedAt".into(), Value::Null);
        }
    }
    let mut runs: Vec<Record> = Vec::new();
    for run in projection.runs.iter().filter(|run| {
        matches!(
            status(run),
            "preparing" | "starting" | "running" | "waiting"
        )
    }) {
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
    if let Some(what) = unported(&projection, &live) {
        tracing::warn!(
            thread = thread_id,
            "recovery leaves a thread holding {what} as it is"
        );
        return Ok(None);
    }
    let pending: Vec<&Record> = projection
        .requests
        .iter()
        .filter(|request| status(request) == "pending")
        .collect();
    let questions: Vec<&Record> = pending
        .iter()
        .copied()
        .filter(|request| {
            text(request, "kind") == Some("user_input")
                && request["responseCapability"]["type"] == "live"
                && projection.items.iter().any(|item| {
                    text(item, "type") == Some("user_input_request")
                        && item.get("requestId") == request.get("id")
                        && item.get("nodeId") == request.get("nodeId")
                        && item["questions"].as_array().is_some_and(|questions| {
                            !questions.is_empty()
                                && questions.iter().all(|question| {
                                    !question["question"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .trim()
                                        .is_empty()
                                })
                        })
                })
                && !is_native_subagent(&projection.thread)
        })
        .collect();
    let question_ids: Vec<&Value> = questions.iter().map(|request| &request["id"]).collect();
    let message_request_nodes: Vec<&Value> = pending
        .iter()
        .filter(|request| {
            request["responseCapability"]["type"] == "message"
                || question_ids.contains(&&request["id"])
        })
        .map(|request| &request["nodeId"])
        .collect();
    let requests: Vec<&Record> = pending
        .iter()
        .copied()
        .filter(|request| {
            request["responseCapability"]["type"] != "message"
                && !question_ids.contains(&&request["id"])
        })
        .collect();
    let detail = format!(
        "Cancelled because the server {} before the provider work completed.",
        trigger.past()
    );
    let detail = detail.as_str();
    let command_id = format!(
        "command:runtime-reconcile:{}:{thread_id}:{now}",
        trigger.name()
    );
    let mut events: Vec<Event> = Vec::new();
    let mut lost = LostWork::default();
    let instance = |record: &Record| text(record, "providerInstanceId").map(str::to_owned);
    let event = |kind: &'static str,
                 run: Option<&str>,
                 node: Option<&str>,
                 provider_instance_id: Option<String>,
                 payload: Record| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run.map(str::to_owned),
        node_id: node.map(str::to_owned),
        provider_instance_id,
        occurred_at: now.clone(),
        payload,
        ..Event::default()
    };
    let unstarted: Vec<Record> = runs
        .iter()
        .filter(|run| {
            status(run) == "starting"
                && never_started(run)
                && !projection
                    .provider_turns
                    .iter()
                    .any(|turn| turn.get("runAttemptId") == run.get("activeAttemptId"))
                && !projection.requests.iter().any(|request| {
                    status(request) == "pending"
                        && projection.nodes.iter().any(|node| {
                            node.get("id") == request.get("nodeId")
                                && node.get("runId") == run.get("id")
                        })
                })
        })
        .cloned()
        .collect();
    let queued: Vec<Record> = projection
        .runs
        .iter()
        .filter(|run| status(run) == "queued")
        .cloned()
        .collect();
    let mut queued_messages: Vec<Record> = Vec::new();
    for run in unstarted.iter().chain(&queued) {
        if let Some(found) = message(transaction, text(run, "userMessageId").unwrap_or_default())? {
            queued_messages.push(found);
        }
    }
    let message_of = |run: &Record| {
        queued_messages
            .iter()
            .find(|message| message.get("id") == run.get("userMessageId"))
    };
    let buffered = |run: &Record| {
        message_of(run).is_some_and(|message| {
            text(message, "createdBy") == Some("agent")
                && text(message, "creationSource") == Some("provider")
                && message.contains_key("notification")
                && !message.contains_key("delegatedCompletion")
        })
    };
    let retryable = |run: &Record| {
        message_of(run).is_some_and(|message| {
            text(message, "createdBy") == Some("user")
                && !message.contains_key("scheduledTaskId")
                && !message.contains_key("notification")
                && !message.contains_key("delegatedCompletion")
        })
    };
    if queued.iter().any(|run| {
        message_of(run).is_some_and(|message| message.contains_key("delegatedCompletion"))
    }) {
        tracing::warn!(
            thread = thread_id,
            "recovery leaves a thread with a queued delegated completion as it is"
        );
        return Ok(None);
    }
    let retryable_runs: Vec<Record> = unstarted
        .iter()
        .filter(|run| retryable(run))
        .cloned()
        .collect();
    if trigger == Trigger::Startup
        && continue_after_restart
        && unstarted.iter().any(|run| {
            !retryable(run)
                && message_of(run).is_some_and(|message| {
                    !message.contains_key("notification")
                        && !message.contains_key("delegatedCompletion")
                        && (message.contains_key("scheduledTaskId")
                            || text(message, "creationSource") == Some("mcp"))
                })
        })
    {
        tracing::warn!(
            thread = thread_id,
            "recovery leaves a thread with an unsent scheduled or agent prompt as it is"
        );
        return Ok(None);
    }
    for run in &retryable_runs {
        let run_id = text(run, "id");
        for attempt in projection.attempts.iter().filter(|attempt| {
            attempt.get("id") == run.get("activeAttemptId") && status(attempt) == "running"
        }) {
            events.push(event(
                "run-attempt.updated",
                run_id,
                text(attempt, "rootNodeId"),
                instance(run),
                with(
                    attempt,
                    &[("status", json!("pending")), ("startedAt", Value::Null)],
                ),
            ));
        }
        for node in projection
            .nodes
            .iter()
            .filter(|node| node.get("id") == run.get("rootNodeId") && status(node) == "running")
        {
            events.push(event(
                "node.updated",
                run_id,
                text(node, "id"),
                instance(run),
                with(
                    node,
                    &[("status", json!("pending")), ("startedAt", Value::Null)],
                ),
            ));
        }
    }
    if !retryable_runs.is_empty() {
        let ids: Vec<&str> = retryable_runs
            .iter()
            .filter_map(|run| text(run, "id"))
            .collect();
        let items = transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_turn_items
                 WHERE thread_id = ?1 AND type = 'user_message' AND run_id IN (SELECT value FROM json_each(?2))
                 ORDER BY ordinal ASC, turn_item_id ASC",
            )?
            .query_map(params![thread_id, json!(ids).to_string()], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for item in items
            .into_iter()
            .filter_map(|text| serde_json::from_str::<Record>(&text).ok())
        {
            let retried = retryable_runs
                .iter()
                .any(|run| run.get("userMessageId") == item.get("messageId") && retryable(run));
            if !retried {
                continue;
            }
            events.push(event(
                "turn-item.updated",
                text(&item, "runId"),
                None,
                None,
                with(
                    &item,
                    &[
                        ("inputIntent", json!("queued_turn")),
                        ("status", json!("pending")),
                        ("startedAt", Value::Null),
                        ("completedAt", Value::Null),
                        ("updatedAt", json!(now)),
                    ],
                ),
            ));
        }
    }
    runs.retain(|run| {
        !retryable_runs
            .iter()
            .any(|kept| kept.get("id") == run.get("id"))
    });
    let held: Vec<Record> = retryable_runs
        .iter()
        .cloned()
        .chain(delivery_order(&queued))
        .collect();
    for (index, run) in held.iter().enumerate() {
        if buffered(run) {
            runs.push(run.clone());
            continue;
        }
        if run.get("queueHeld") == Some(&json!(true)) && retryable_runs.is_empty() {
            continue;
        }
        let mut changes = vec![("status", json!("queued")), ("queueHeld", json!(true))];
        if !retryable_runs.is_empty() {
            changes.push(("queuePosition", json!(index + 1)));
        }
        events.push(event(
            "run.updated",
            text(run, "id"),
            None,
            instance(run),
            schemas::with(run, &changes, RUN),
        ));
    }
    let unsent_resume_run_ids: Vec<String> = runs
        .iter()
        .filter(|run| {
            run.get("startedAt").is_none_or(Value::is_null)
                && run.contains_key("usageLimitContinuationOfRunId")
        })
        .filter_map(|run| text(run, "id").map(str::to_owned))
        .collect();
    if !unsent_resume_run_ids.is_empty()
        && let Some(recovery) = projection
            .thread
            .get("limitRecovery")
            .filter(|recovery| recovery.get("autoResume") == Some(&json!(true)))
        && let Ok(updated_recovery) = crate::threads::decide::limit_recovery_with(
            recovery,
            &[("requestId", json!(command_id))],
        )
    {
        let mut updated_thread = crate::threads::thread::Thread(projection.thread.clone());
        updated_thread.set("limitRecovery", updated_recovery);
        updated_thread.set("updatedAt", json!(now));
        if let Ok(payload) = updated_thread.encode() {
            events.push(Event {
                kind: "thread.metadata-updated",
                thread_id: thread_id.to_owned(),
                provider_instance_id: None,
                occurred_at: now.clone(),
                thread: Some(payload.clone()),
                payload,
                ..Event::default()
            });
        }
    }
    let mut unsent_resume_prompt_ids: HashSet<String> = HashSet::new();
    if !unsent_resume_run_ids.is_empty() {
        let items = transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_turn_items \
                 WHERE thread_id = ?1 AND type = 'user_message' \
                   AND run_id IN (SELECT value FROM json_each(?2)) \
                 ORDER BY ordinal ASC, turn_item_id ASC",
            )?
            .query_map(
                params![thread_id, json!(unsent_resume_run_ids).to_string()],
                |row| row.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for item in items
            .into_iter()
            .filter_map(|text| serde_json::from_str::<Record>(&text).ok())
        {
            if let Some(id) = text(&item, "id") {
                unsent_resume_prompt_ids.insert(id.to_owned());
            }
            let active = nonterminal_item(status(&item));
            let mut changes = vec![
                ("inputIntent", json!("queued_turn")),
                ("updatedAt", json!(now)),
            ];
            if active {
                changes.push(("status", json!("cancelled")));
                changes.push(("completedAt", json!(now)));
            }
            events.push(event(
                "turn-item.updated",
                text(&item, "runId"),
                None,
                None,
                with(&item, &changes),
            ));
        }
    }
    for question in &questions {
        events.push(event(
            "runtime-request.updated",
            None,
            text(question, "nodeId"),
            None,
            with(
                question,
                &[("responseCapability", json!({ "type": "message" }))],
            ),
        ));
    }
    for request in &requests {
        events.push(event(
            "runtime-request.updated",
            None,
            text(request, "nodeId"),
            None,
            with(
                request,
                &[
                    (
                        "status",
                        json!(match trigger {
                            Trigger::Startup => "expired",
                            Trigger::Shutdown => "cancelled",
                        }),
                    ),
                    (
                        "responseCapability",
                        json!({
                            "type": "not_resumable",
                            "reason": format!(
                                "The server {} before this runtime request was resolved.",
                                trigger.past()
                            ),
                        }),
                    ),
                    ("resolvedAt", json!(now)),
                ],
            ),
        ));
    }
    for run in &runs {
        let run_id = text(run, "id");
        events.push(event(
            "run.updated",
            run_id,
            None,
            instance(run),
            schemas::with(
                run,
                &[
                    ("status", json!("cancelled")),
                    ("queuePosition", Value::Null),
                    ("completedAt", json!(now)),
                ],
                RUN,
            ),
        ));
        let attempts: Vec<&Record> = projection
            .attempts
            .iter()
            .filter(|attempt| attempt.get("runId") == run.get("id"))
            .collect();
        for attempt in attempts
            .iter()
            .filter(|attempt| matches!(status(attempt), "pending" | "running"))
        {
            events.push(event(
                "run-attempt.updated",
                run_id,
                text(attempt, "rootNodeId"),
                instance(run),
                with(
                    attempt,
                    &[("status", json!("cancelled")), ("completedAt", json!(now))],
                ),
            ));
        }
        for node in projection.nodes.iter().filter(|node| {
            node.get("runId") == run.get("id")
                && !message_request_nodes.contains(&&node["id"])
                && nonterminal_item(status(node))
        }) {
            events.push(event(
                "node.updated",
                run_id,
                text(node, "id"),
                instance(run),
                with(
                    node,
                    &[("status", json!("cancelled")), ("completedAt", json!(now))],
                ),
            ));
        }
        for turn in projection.provider_turns.iter().filter(|turn| {
            attempts
                .iter()
                .any(|attempt| attempt.get("id") == turn.get("runAttemptId"))
                && matches!(status(turn), "pending" | "running")
        }) {
            events.push(event(
                "provider-turn.updated",
                run_id,
                text(turn, "nodeId"),
                instance(run),
                with(
                    turn,
                    &[("status", json!("cancelled")), ("completedAt", json!(now))],
                ),
            ));
        }
        for streaming in projection
            .messages
            .iter()
            .filter(|message| message.get("runId") == run.get("id"))
        {
            events.push(event(
                "message.updated",
                run_id,
                text(streaming, "nodeId"),
                instance(run),
                with(
                    streaming,
                    &[("streaming", json!(false)), ("updatedAt", json!(now))],
                ),
            ));
        }
        for item in projection.items.iter().filter(|item| {
            let kind = text(item, "type").unwrap_or_default();
            item.get("runId") == run.get("id")
                && !text(item, "id").is_some_and(|id| unsent_resume_prompt_ids.contains(id))
                && text(item, "nodeId").is_none_or(|node| {
                    !message_request_nodes
                        .iter()
                        .any(|id| id.as_str() == Some(node))
                })
                && kind != "link_request"
                && kind != "feedback_request"
                && !(kind == "user_message"
                    && status(item) == "pending"
                    && matches!(
                        text(item, "inputIntent"),
                        Some("steer" | "promoted_queued_to_steer")
                    ))
                && nonterminal_item(status(item))
        }) {
            // Cut native subagents do not resume; record them for the continuation to restart.
            if text(item, "type") == Some("subagent")
                && text(item, "origin") == Some("provider_native")
            {
                lost.record_item(item, &projection);
            }
            events.push(event(
                "turn-item.updated",
                run_id,
                text(item, "nodeId"),
                instance(run),
                cancelled_item(item, &now),
            ));
        }
        if status(run) == "queued"
            || run_id.is_some_and(|id| unsent_resume_run_ids.iter().any(|unsent| unsent == id))
        {
            continue;
        }
        let run_id_text = run_id.unwrap_or_default();
        events.push(event(
            "turn-item.updated",
            run_id,
            text(run, "rootNodeId"),
            instance(run),
            schemas::ordered(&[
                (
                    "id",
                    json!(ids::run_signal_item(run_id_text, "server-recovery")),
                ),
                ("threadId", json!(thread_id)),
                ("runId", json!(run_id_text)),
                ("nodeId", run["rootNodeId"].clone()),
                ("providerThreadId", run["providerThreadId"].clone()),
                ("providerTurnId", Value::Null),
                ("nativeItemRef", Value::Null),
                ("parentItemId", Value::Null),
                ("ordinal", json!(0)),
                ("status", json!("completed")),
                (
                    "title",
                    json!(match trigger {
                        Trigger::Startup => "Server restarted",
                        Trigger::Shutdown => "Server shut down",
                    }),
                ),
                ("startedAt", json!(now)),
                ("completedAt", json!(now)),
                ("updatedAt", json!(now)),
                ("type", json!("system_notice")),
                ("message", json!(detail)),
            ]),
        ));
    }
    let live_ids: Vec<&Value> = runs.iter().map(|run| &run["id"]).collect();
    let mut stale_nodes: Vec<&str> = Vec::new();
    for item in &projection.items {
        if item
            .get("runId")
            .is_some_and(|id| !id.is_null() && live_ids.contains(&id))
            || !background_capable(text(item, "type").unwrap_or_default())
            || !nonterminal_item(status(item))
            || app_owned_delegation(item)
        {
            continue;
        }
        let provider_instance_id = stale_item_instance(item, &projection);
        lost.record_item(item, &projection);
        let run_id = text(item, "runId");
        events.push(event(
            "turn-item.updated",
            run_id,
            text(item, "nodeId"),
            provider_instance_id.clone(),
            cancelled_item(item, &now),
        ));
        let Some(node) = text(item, "nodeId").and_then(|id| {
            projection
                .nodes
                .iter()
                .find(|node| text(node, "id") == Some(id) && nonterminal_item(status(node)))
        }) else {
            continue;
        };
        let node_id = text(node, "id").unwrap_or_default();
        if stale_nodes.contains(&node_id) {
            continue;
        }
        stale_nodes.push(node_id);
        events.push(event(
            "node.updated",
            run_id,
            Some(node_id),
            provider_instance_id,
            with(
                node,
                &[("status", json!("cancelled")), ("completedAt", json!(now))],
            ),
        ));
    }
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
    for provider_thread in &projection.provider_threads {
        let idle = status(provider_thread) == "active";
        let roster = provider_thread
            .get("pendingBackgroundTasks")
            .and_then(Value::as_array)
            .is_some_and(|tasks| !tasks.is_empty());
        if !idle && !roster {
            continue;
        }
        if provider_thread
            .get("ownerNodeId")
            .is_none_or(Value::is_null)
        {
            for task in provider_thread
                .get("pendingBackgroundTasks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
            {
                let task_id = text(task, "taskId").unwrap_or_default();
                // A subagent already recorded covers the shells it started.
                if lost.native_ids.iter().any(|id| id == task_id)
                    || text(task, "parentTaskId")
                        .is_some_and(|parent| lost.native_ids.iter().any(|id| id == parent))
                {
                    continue;
                }
                lost.native_ids.push(task_id.to_owned());
                lost.record(
                    text(provider_thread, "id"),
                    restart_note::cancelled_roster_task_work(task),
                );
            }
        }
        let mut payload = with(
            provider_thread,
            &[
                (
                    "status",
                    if idle {
                        json!("idle")
                    } else {
                        provider_thread["status"].clone()
                    },
                ),
                ("pendingBackgroundTasks", json!([])),
                ("updatedAt", json!(now)),
            ],
        );
        payload = schemas::provider_thread(&payload).unwrap_or(payload);
        events.push(Event {
            driver: text(provider_thread, "driver").map(str::to_owned),
            ..event(
                "provider-thread.updated",
                None,
                None,
                instance(provider_thread),
                payload,
            )
        });
    }
    for session in &projection.sessions {
        let errored = status(session) == "error";
        let extensions = session["extensionStatuses"]
            .as_array()
            .is_some_and(|list| !list.is_empty());
        if matches!(status(session), "stopped" | "error") && !(errored && extensions) {
            continue;
        }
        let mut changes = vec![("status", json!(if errored { "error" } else { "stopped" }))];
        if session.contains_key("extensionStatuses") {
            changes.push(("extensionStatuses", json!([])));
        }
        changes.push(("updatedAt", json!(now)));
        changes.push((
            "lastError",
            if errored {
                session["lastError"].clone()
            } else {
                Value::Null
            },
        ));
        events.push(Event {
            driver: text(session, "driver").map(str::to_owned),
            ..event(
                "provider-session.updated",
                None,
                None,
                instance(session),
                with(session, &changes),
            )
        });
    }
    for (provider_thread_id, work) in &lost.by_thread {
        let Some(note_run) = restart_note::latest_started_run(&projection.runs, provider_thread_id)
        else {
            continue;
        };
        // A separate event, so a stale run snapshot never overwrites a later lifecycle change.
        let mut payload = Map::new();
        payload.insert(
            "runId".into(),
            note_run.get("id").cloned().unwrap_or(Value::Null),
        );
        payload.insert(
            "restartCancelledBackgroundWork".into(),
            Value::Array(
                restart_note::merge(&restart_note::work_of(note_run), work)
                    .into_iter()
                    .map(Value::Object)
                    .collect(),
            ),
        );
        events.push(event(
            "run.background-work-cancelled",
            text(note_run, "id"),
            None,
            instance(note_run),
            payload,
        ));
    }
    let mut effects = Vec::new();
    if trigger == Trigger::Startup
        && continue_after_restart
        && let Some(run) = continuation_run(&projection, now_millis)
    {
        let run_id = text(&run, "id").unwrap_or_default().to_owned();
        let mut process_loss_count = 1;
        if let Some(previous) = text(&run, "restartContinuationOfRunId")
            && !matches!(status(&run), "completed" | "waiting")
        {
            let request: Option<String> = transaction
                .prepare_cached(
                    "SELECT payload_json FROM orchestration_v2_effect_outbox WHERE effect_id = ?1",
                )?
                .query_row([format!("effect:restart-continuation:{previous}")], |row| {
                    row.get(0)
                })
                .optional()?;
            if let Some(request) =
                request.and_then(|text| serde_json::from_str::<Value>(&text).ok())
                && request["type"] == "provider-runtime.continue"
            {
                process_loss_count += request["processLossCount"].as_i64().unwrap_or(0);
            }
        }
        effects.push(Effect {
            id: format!("effect:restart-continuation:{run_id}"),
            request: json!({
                "type": "provider-runtime.continue",
                "sourceRunId": run_id,
                "processLossCount": process_loss_count,
            }),
        });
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
        db.write(|transaction| {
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
        })?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn record(value: Value) -> Record {
        value.as_object().unwrap().clone()
    }

    fn projection(thread: Value, runs: Vec<Value>, items: Vec<Value>) -> Projection {
        Projection {
            thread: record(thread),
            runs: runs.into_iter().map(record).collect(),
            attempts: Vec::new(),
            nodes: Vec::new(),
            subagents: Vec::new(),
            sessions: Vec::new(),
            provider_threads: Vec::new(),
            provider_turns: Vec::new(),
            requests: Vec::new(),
            messages: Vec::new(),
            items: items.into_iter().map(record).collect(),
        }
    }

    fn native_subagent_item(run: Value) -> Value {
        json!({ "type": "subagent", "origin": "provider_native", "status": "running", "runId": run, "providerThreadId": "pt-child" })
    }

    #[test]
    fn a_native_subagent_cut_with_its_run_is_noted_on_that_run() {
        let run = json!({ "id": "run-1", "ordinal": 1, "status": "running", "providerThreadId": "pt-1", "startedAt": "2026-12-01T00:00:00.000Z" });
        let mut item = native_subagent_item(json!("run-1"));
        item["id"] = json!("item-1");
        item["title"] = json!("Survey");
        let projection = projection(
            json!({ "lineage": { "relationshipToParent": null } }),
            vec![run],
            vec![item],
        );
        let mut lost = LostWork::default();
        lost.record_item(&projection.items[0], &projection);
        assert_eq!(lost.by_thread.len(), 1);
        let (provider_thread, work) = &lost.by_thread[0];
        assert_eq!(provider_thread, "pt-1");
        assert_eq!(work[0]["label"], "Survey");
        let noted = restart_note::latest_started_run(&projection.runs, provider_thread);
        assert_eq!(noted.map(|run| &run["id"]), Some(&json!("run-1")));
    }

    #[test]
    fn a_completed_run_continues_only_for_work_it_waited_on() {
        let mut projection = projection(
            json!({ "lineage": { "relationshipToParent": null } }),
            Vec::new(),
            Vec::new(),
        );
        let mut provider_thread = record(json!({
            "id": "pt-1", "ownerNodeId": null,
            "pendingBackgroundTasks": [{ "taskId": "b2u", "kind": "command", "description": "cargo build" }],
        }));
        projection.provider_threads.push(provider_thread.clone());
        assert!(!has_open_awaited_work(&projection, &provider_thread));
        provider_thread["pendingBackgroundTasks"][0]["awaited"] = json!(true);
        assert!(has_open_awaited_work(&projection, &provider_thread));
    }

    #[test]
    fn a_native_subagents_thread_is_recovered() {
        // Its work runs under runless root turns, so no run of the thread records it.
        let projection = projection(
            json!({ "lineage": { "relationshipToParent": "subagent" }, "creationSource": "provider" }),
            Vec::new(),
            vec![
                json!({ "type": "command_execution", "status": "running", "runId": null, "providerThreadId": "pt-child" }),
            ],
        );
        assert_eq!(unported(&projection, &[]), None);
    }

    #[test]
    fn a_delegated_child_thread_is_left_as_it_is() {
        let projection = projection(
            json!({ "lineage": { "relationshipToParent": "subagent" }, "creationSource": "mcp" }),
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(
            unported(&projection, &[]),
            Some("a delegated subagent thread")
        );
    }
}
