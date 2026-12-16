//! What the thread commands read besides the thread itself: its runs, runtime requests, provider
//! sessions, delegated tasks and the like, from the projection tables, as much of each as the
//! decisions own mode makes read (`ProjectionStoreV2.getThreadRecords`).

use rusqlite::{OptionalExtension, Transaction};
use serde_json::Value;
use tern_server_projection::reads::rendered_attachment_id;

use crate::assets;

/// A run, as much as the decisions read.
#[derive(Debug, Clone)]
pub struct Run {
    pub id: String,
    pub ordinal: i64,
    pub status: String,
    pub user_message_id: Option<String>,
    pub delegated_completion: bool,
}

/// `isActiveRun`'s complement: a run that ended.
pub fn is_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
    )
}

/// A pending runtime request.
#[derive(Debug, Clone)]
pub struct Request {
    pub kind: String,
    pub capability: Option<String>,
}

/// A thread's records for the decisions.
#[derive(Debug, Default)]
pub struct Work {
    pub runs: Vec<Run>,
    pub pending_requests: Vec<Request>,
    /// App-owned delegated tasks whose child thread still works.
    pub running_delegated_tasks: bool,
    /// App-owned delegated tasks that belong to a run, whose cohort a delete or archive disposes.
    pub cohort_tasks: bool,
    /// Link requests still waiting for an answer.
    pub pending_link_requests: bool,
    /// Turn items and provider threads that can hold background work.
    pub background_work: bool,
}

impl Work {
    pub fn latest_run(&self) -> Option<&Run> {
        self.runs.iter().max_by_key(|run| run.ordinal)
    }

    /// `threadHasUnfinishedWork`.
    pub fn unfinished(&self) -> bool {
        self.runs.iter().any(|run| !is_terminal(&run.status)) || !self.pending_requests.is_empty()
    }

    /// Runs with a delegated completion cohort.
    pub fn cohorts(&self) -> bool {
        self.cohort_tasks || self.runs.iter().any(|run| run.delegated_completion)
    }
}

fn exists(transaction: &Transaction<'_>, sql: &str, thread_id: &str) -> rusqlite::Result<bool> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_row([thread_id], |_| Ok(()))
        .optional()?
        .is_some())
}

pub fn read(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Work> {
    let runs = transaction
        .prepare_cached(
            "SELECT run_id, ordinal, status, json_extract(payload_json, '$.userMessageId'), \
             json_type(payload_json, '$.delegatedCompletion') IS NOT NULL \
             FROM orchestration_v2_projection_runs WHERE thread_id = ?1 ORDER BY ordinal ASC",
        )?
        .query_map([thread_id], |row| {
            Ok(Run {
                id: row.get(0)?,
                ordinal: row.get(1)?,
                status: row.get(2)?,
                user_message_id: row.get(3)?,
                delegated_completion: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let pending_requests = transaction
        .prepare_cached(
            "SELECT kind, json_extract(payload_json, '$.responseCapability.type') \
             FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = ?1 AND status = 'pending'",
        )?
        .query_map([thread_id], |row| {
            Ok(Request {
                kind: row.get(0)?,
                capability: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Work {
        runs,
        pending_requests,
        running_delegated_tasks: exists(
            transaction,
            "SELECT 1 FROM orchestration_v2_projection_subagents WHERE thread_id = ?1 \
             AND origin = 'app_owned' AND child_thread_id IS NOT NULL \
             AND status IN ('pending', 'running', 'waiting') LIMIT 1",
            thread_id,
        )?,
        cohort_tasks: exists(
            transaction,
            "SELECT 1 FROM orchestration_v2_projection_subagents WHERE thread_id = ?1 \
             AND origin = 'app_owned' AND run_id IS NOT NULL LIMIT 1",
            thread_id,
        )?,
        pending_link_requests: exists(
            transaction,
            "SELECT 1 FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
             AND type = 'link_request' AND status = 'waiting' LIMIT 1",
            thread_id,
        )?,
        background_work: exists(
            transaction,
            "SELECT 1 FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
             AND type IN ('command_execution', 'dynamic_tool', 'subagent') \
             AND status IN ('pending', 'running', 'waiting') \
             UNION ALL SELECT 1 FROM orchestration_v2_projection_provider_threads \
             WHERE thread_id = ?1 AND json_array_length(payload_json, '$.pendingBackgroundTasks') > 0 \
             LIMIT 1",
            thread_id,
        )?,
    })
}

/// Whether detaching `sessions` would end background work of the thread, as
/// `sessionHasBackgroundWork` asks each session. Work whose session is not recorded counts, since
/// nothing confirms it survives. App-owned delegated tasks run in their own thread and do.
pub fn ends_background_work<'a>(
    transaction: &Transaction<'_>,
    thread_id: &str,
    sessions: impl Iterator<Item = &'a str>,
) -> rusqlite::Result<bool> {
    let sessions: Vec<&str> = sessions.collect();
    if sessions.is_empty() {
        return Ok(false);
    }
    let running = transaction
        .prepare_cached(
            "SELECT provider_thread.provider_session_id \
             FROM orchestration_v2_projection_turn_items AS item \
             LEFT JOIN orchestration_v2_projection_provider_threads AS provider_thread \
               ON provider_thread.provider_thread_id = item.provider_thread_id \
             WHERE item.thread_id = ?1 \
               AND item.type IN ('command_execution', 'dynamic_tool', 'subagent') \
               AND item.status IN ('pending', 'running', 'waiting') \
               AND NOT (item.type = 'subagent' \
                 AND json_extract(item.payload_json, '$.origin') IS 'app_owned') \
             UNION SELECT provider_session_id \
             FROM orchestration_v2_projection_provider_threads \
             WHERE thread_id = ?1 \
               AND json_array_length(payload_json, '$.pendingBackgroundTasks') > 0",
        )?
        .query_map([thread_id], |row| row.get::<_, Option<String>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(running.iter().any(|session| {
        session
            .as_deref()
            .is_none_or(|session| sessions.contains(&session))
    }))
}

/// The settle check's `awaitedSessionWork`: whether the background work
/// `derivePendingBackgroundWork` finds holds completion (`backgroundWorkHoldsCompletion`), the
/// work a settle would end. Subagents and other background tasks hold; commands and monitors
/// only when the agent awaits them. Delegated tasks run in their own thread and survive, so
/// app-owned subagents do not count.
pub fn awaited_background_work(
    transaction: &Transaction<'_>,
    thread_id: &str,
    active_provider_thread_id: Option<&str>,
    runs: &[Run],
) -> rusqlite::Result<bool> {
    if runs
        .iter()
        .any(|run| matches!(run.status.as_str(), "preparing" | "starting" | "running"))
    {
        return Ok(false);
    }
    let latest = runs
        .iter()
        .filter(|run| run.status != "queued")
        .max_by_key(|run| run.ordinal);
    if !latest.is_some_and(|run| {
        matches!(
            run.status.as_str(),
            "cancelled" | "completed" | "failed" | "interrupted" | "waiting"
        )
    }) {
        return Ok(false);
    }
    let decode = |stored: String| serde_json::from_str::<Value>(&stored).ok();
    let mut listed = std::collections::HashSet::new();
    let provider_threads: Vec<Value> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE thread_id = ?1 AND (?2 IS NULL OR provider_thread_id = ?2)",
        )?
        .query_map(
            rusqlite::params![thread_id, active_provider_thread_id],
            |row| row.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(decode)
        .collect();
    for task in provider_threads
        .iter()
        .filter_map(|thread| thread["pendingBackgroundTasks"].as_array())
        .flatten()
    {
        let Some(id) = task["taskId"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        if !listed.insert(id.to_owned()) {
            continue;
        }
        // A kind upstream does not know decodes as a background task.
        let command = matches!(task["kind"].as_str(), Some("command" | "monitor"));
        if task["awaited"] == true || !command {
            return Ok(true);
        }
    }
    let rolled_back: Vec<&str> = runs
        .iter()
        .filter(|run| run.status == "rolled_back")
        .map(|run| run.id.as_str())
        .collect();
    let items: Vec<Value> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND type IN ('command_execution', 'dynamic_tool', 'subagent') \
               AND status IN ('pending', 'running', 'waiting') \
             ORDER BY ordinal ASC, turn_item_id ASC",
        )?
        .query_map([thread_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(decode)
        .collect();
    for item in &items {
        let kind = item["type"].as_str().unwrap_or_default();
        if (kind == "subagent" && item["origin"] == "app_owned")
            || (kind == "dynamic_tool" && item["input"]["persistent"] == true)
            || item["runId"]
                .as_str()
                .is_some_and(|run| rolled_back.contains(&run))
        {
            continue;
        }
        let id = item["nativeItemRef"]["nativeId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .or_else(|| item["id"].as_str())
            .unwrap_or_default();
        if !listed.insert(id.to_owned()) {
            continue;
        }
        // Commands, monitors among them, never hold from an item.
        if kind != "command_execution" {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A provider session bound to a thread, as the detach decisions read it
/// (`getThreadProviderContext`'s `providerSessions`).
#[derive(Debug, Clone)]
pub struct BoundSession {
    pub id: String,
    pub driver: String,
    pub provider_instance_id: String,
    pub status: String,
    /// `capabilities.sessions.supportsRuntimeModeSwitchInSession`.
    pub switches_runtime_mode: bool,
    /// `capabilities.sessions.supportsMultipleProviderThreadsPerSession`.
    pub hosts_many_threads: bool,
}

/// The thread's bound provider sessions, by `updated_at` then id.
pub fn bound_sessions(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Vec<BoundSession>> {
    transaction
        .prepare_cached(
            "SELECT session.provider_session_id, session.driver, session.provider_instance_id, \
             session.status, \
             json_extract(session.payload_json, \
               '$.capabilities.sessions.supportsRuntimeModeSwitchInSession') IS 1, \
             json_extract(session.payload_json, \
               '$.capabilities.sessions.supportsMultipleProviderThreadsPerSession') IS 1 \
             FROM orchestration_v2_projection_provider_sessions AS session \
             JOIN orchestration_v2_projection_provider_session_bindings AS binding \
               ON binding.provider_session_id = session.provider_session_id \
             WHERE binding.thread_id = ?1 \
             ORDER BY session.updated_at ASC, session.provider_session_id ASC",
        )?
        .query_map([thread_id], |row| {
            Ok(BoundSession {
                id: row.get(0)?,
                driver: row.get(1)?,
                provider_instance_id: row.get(2)?,
                status: row.get(3)?,
                switches_runtime_mode: row.get(4)?,
                hosts_many_threads: row.get(5)?,
            })
        })?
        .collect()
}

/// What deleting the thread frees of the attachments folder, or what own mode cannot read yet.
pub enum Attachments {
    Ids(Vec<String>),
    NotApplied(&'static str, &'static str),
}

/// `getThreadAttachmentIds` for a thread without a guest share: the files its messages and
/// answered questions carry, and the HTML renders, MCP apps and preview recordings its agent
/// tools stored for it, that no live run fork still shows, and the files of its deleted fork
/// sources that only it showed, each id once.
pub fn attachment_ids(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Attachments> {
    let guest = exists(
        transaction,
        "SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1 \
           AND json_type(payload_json, '$.guestShare') = 'object'",
        thread_id,
    )?;
    if guest {
        return Ok(Attachments::NotApplied(
            "deleting the files a guest share holds",
            "guest links are not ported",
        ));
    }
    // Deleting a fork also frees what its deleted sources kept only for it.
    let deleted_sources: Vec<String> = transaction
        .prepare_cached(
            "WITH RECURSIVE source(thread_id) AS ( \
               SELECT json_extract(thread.payload_json, '$.forkedFrom.threadId') \
               FROM orchestration_v2_projection_threads AS thread \
               WHERE thread.thread_id = ?1 \
                 AND json_extract(thread.payload_json, '$.forkedFrom.type') = 'run' \
                 AND json_extract(thread.payload_json, '$.lineage.sideChat') IS NOT 1 \
               UNION \
               SELECT json_extract(thread.payload_json, '$.forkedFrom.threadId') \
               FROM orchestration_v2_projection_threads AS thread \
               JOIN source USING (thread_id) \
               WHERE thread.deleted_at IS NOT NULL \
                 AND json_extract(thread.payload_json, '$.forkedFrom.type') = 'run' \
                 AND json_extract(thread.payload_json, '$.lineage.sideChat') IS NOT 1 \
             ) \
             SELECT thread.thread_id FROM source \
             JOIN orchestration_v2_projection_threads AS thread USING (thread_id) \
             WHERE thread.deleted_at IS NOT NULL",
        )?
        .query_map([thread_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let after = |ordinal: Option<i64>| ordinal.map_or(-1, |ordinal| ordinal + 1);
    let own = last_runs_shown_by_live_forks(transaction, thread_id, thread_id)?;
    let mut ids = unshown_run_attachment_ids(transaction, thread_id, after(own.0), i64::MAX)?;
    for source in &deleted_sources {
        let (with_fork, without_fork) =
            last_runs_shown_by_live_forks(transaction, source, thread_id)?;
        if let Some(with_fork) = with_fork {
            ids.extend(unshown_run_attachment_ids(
                transaction,
                source,
                after(without_fork),
                with_fork,
            )?);
        }
    }
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    Ok(Attachments::Ids(ids))
}

/// `lastRunsShownByLiveForks`: a run fork shows its source's history through the fork run
/// without copying it, and every run fork below it shows that history too. The last source run
/// live forks show, with and without `leaving_fork_id`.
fn last_runs_shown_by_live_forks(
    transaction: &Transaction<'_>,
    thread_id: &str,
    leaving_fork_id: &str,
) -> rusqlite::Result<(Option<i64>, Option<i64>)> {
    transaction
        .prepare_cached(
            "WITH RECURSIVE showing(thread_id, deleted_at, through) AS ( \
               SELECT fork.thread_id, fork.deleted_at, fork_run.ordinal \
               FROM orchestration_v2_projection_context_transfers AS transfer \
               JOIN orchestration_v2_projection_threads AS fork \
                 ON fork.thread_id = transfer.target_thread_id \
               JOIN orchestration_v2_projection_runs AS fork_run \
                 ON fork_run.run_id = json_extract(fork.payload_json, '$.forkedFrom.runId') \
               WHERE transfer.source_thread_id = ?1 \
                 AND transfer.type = 'fork' \
                 AND fork_run.thread_id = ?1 \
                 AND json_extract(fork.payload_json, '$.forkedFrom.type') = 'run' \
                 AND json_extract(fork.payload_json, '$.forkedFrom.threadId') = ?1 \
                 AND json_extract(fork.payload_json, '$.lineage.sideChat') IS NOT 1 \
               UNION \
               SELECT child.thread_id, child.deleted_at, showing.through \
               FROM showing \
               JOIN orchestration_v2_projection_context_transfers AS transfer \
                 ON transfer.source_thread_id = showing.thread_id AND transfer.type = 'fork' \
               JOIN orchestration_v2_projection_threads AS child \
                 ON child.thread_id = transfer.target_thread_id \
               WHERE json_extract(child.payload_json, '$.forkedFrom.type') = 'run' \
                 AND json_extract(child.payload_json, '$.forkedFrom.threadId') = showing.thread_id \
                 AND json_extract(child.payload_json, '$.lineage.sideChat') IS NOT 1 \
             ) \
             SELECT MAX(through), MAX(CASE WHEN thread_id <> ?2 THEN through END) \
             FROM showing WHERE deleted_at IS NULL",
        )?
        .query_row([thread_id, leaving_fork_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
}

/// `runAttachmentIds`: the files of the thread's messages, answered questions and rendering tool
/// calls whose runs' ordinals lie in `from..=through`; a row with no run predates every run (-1).
/// A tool call counts only the files stored for this thread, so a fork keeps its source's.
fn run_attachment_ids(
    transaction: &Transaction<'_>,
    thread_id: &str,
    from: i64,
    through: i64,
) -> rusqlite::Result<Vec<String>> {
    let mut ids = Vec::new();
    for sql in [
        "SELECT DISTINCT json_extract(attachment.value, '$.id') \
         FROM orchestration_v2_projection_messages AS message, \
           json_each(message.payload_json, '$.attachments') AS attachment \
         WHERE message.thread_id = ?1 \
           AND COALESCE((SELECT run.ordinal FROM orchestration_v2_projection_runs AS run \
             WHERE run.run_id = message.run_id), -1) BETWEEN ?2 AND ?3",
        "SELECT DISTINCT json_extract(attachment.value, '$.id') \
         FROM orchestration_v2_projection_turn_items AS item, \
           json_each(item.payload_json, '$.questionAnswer.attachmentsByQuestionId') AS question, \
           json_each(question.value) AS attachment \
         WHERE item.thread_id = ?1 AND item.type = 'user_input_request' \
           AND COALESCE((SELECT run.ordinal FROM orchestration_v2_projection_runs AS run \
             WHERE run.run_id = item.run_id), -1) BETWEEN ?2 AND ?3",
    ] {
        let found = transaction
            .prepare_cached(sql)?
            .query_map(rusqlite::params![thread_id, from, through], |row| {
                row.get::<_, Option<String>>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.extend(found.into_iter().flatten());
    }
    // `threadHtmlRenderAttachmentIds`.
    let Some(segment) = assets::names::thread_segment(thread_id) else {
        return Ok(ids);
    };
    let renders = transaction
        .prepare_cached(
            "SELECT item.payload_json FROM orchestration_v2_projection_turn_items AS item \
             WHERE item.thread_id = ?1 AND item.type = 'dynamic_tool' \
               AND (item.payload_json LIKE '%htmlRender%' OR item.payload_json LIKE '%ternMcpApp%' \
                 OR item.payload_json LIKE '%t3McpApp%' \
                 OR item.payload_json LIKE '%preview_recording_stop%') \
               AND COALESCE((SELECT run.ordinal FROM orchestration_v2_projection_runs AS run \
                 WHERE run.run_id = item.run_id), -1) BETWEEN ?2 AND ?3",
        )?
        .query_map(rusqlite::params![thread_id, from, through], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ids.extend(renders.into_iter().filter_map(|payload| {
        let item: Value = serde_json::from_str(&payload).ok()?;
        let id = rendered_attachment_id(item["toolName"].as_str(), item.get("output"))?;
        assets::names::parse(&id)
            .is_some_and(|parsed| parsed.segment == segment)
            .then_some(id)
    }));
    Ok(ids)
}

/// `unshownRunAttachmentIds`: those of `from..=through` that no earlier run's rows carry too.
fn unshown_run_attachment_ids(
    transaction: &Transaction<'_>,
    thread_id: &str,
    from: i64,
    through: i64,
) -> rusqlite::Result<Vec<String>> {
    let candidates = run_attachment_ids(transaction, thread_id, from, through)?;
    if from <= -1 || candidates.is_empty() {
        return Ok(candidates);
    }
    let retained: std::collections::HashSet<String> =
        run_attachment_ids(transaction, thread_id, -1, from - 1)?
            .into_iter()
            .collect();
    Ok(candidates
        .into_iter()
        .filter(|id| !retained.contains(id))
        .collect())
}

/// A queued run's message, as the settle and snooze decisions read it.
#[derive(Debug, Clone)]
pub struct QueuedMessage {
    pub user: bool,
    pub created_by_user: bool,
    /// `notification`, `delegatedCompletion` or `scheduledTaskId` is set.
    pub automatic: bool,
}

pub fn message(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_id: &str,
) -> rusqlite::Result<Option<QueuedMessage>> {
    transaction
        .prepare_cached(
            "SELECT role, json_extract(payload_json, '$.createdBy'), \
             json_type(payload_json, '$.notification') IS NOT NULL \
               OR json_type(payload_json, '$.delegatedCompletion') IS NOT NULL \
               OR json_type(payload_json, '$.scheduledTaskId') IS NOT NULL \
             FROM orchestration_v2_projection_messages WHERE thread_id = ?1 AND message_id = ?2",
        )?
        .query_row([thread_id, message_id], |row| {
            Ok(QueuedMessage {
                user: row.get::<_, String>(0)? == "user",
                created_by_user: row.get::<_, Option<String>>(1)?.as_deref() == Some("user"),
                automatic: row.get(2)?,
            })
        })
        .optional()
}

/// `liveSideChatIds`: side chats forked from the thread that are not deleted, in the order of
/// their fork transfers.
pub fn live_side_chats(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Vec<String>> {
    transaction
        .prepare_cached(
            "SELECT child.thread_id FROM orchestration_v2_projection_context_transfers AS transfer \
             JOIN orchestration_v2_projection_threads AS child \
               ON child.thread_id = transfer.target_thread_id \
             WHERE transfer.source_thread_id = ?1 AND transfer.type = 'fork' \
               AND json_extract(child.payload_json, '$.lineage.sideChat') = 1 \
               AND child.deleted_at IS NULL \
             ORDER BY transfer.rowid ASC",
        )?
        .query_map([thread_id], |row| row.get(0))?
        .collect()
}

/// `eventStore.latestSequence({ threadId })`: the thread's last event, or 0.
pub fn latest_sequence(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(sequence), 0) FROM orchestration_events \
             INDEXED BY idx_orchestration_events_agent_stream_sequence \
             WHERE application_event_version = 2 AND aggregate_kind = 'thread' \
               AND stream_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
}

/// `getRunningTurnContext`: the session and provider thread of the thread's running turn.
pub fn running_turn_session(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Option<(String, String)>> {
    transaction
        .prepare_cached(
            "SELECT json_extract(thread.payload_json, '$.providerSessionId'), \
                    thread.provider_thread_id \
             FROM (SELECT payload_json FROM orchestration_v2_projection_runs \
                   WHERE thread_id = ?1 AND status = 'running' ORDER BY ordinal ASC LIMIT 1) AS run \
             JOIN orchestration_v2_projection_provider_threads AS thread \
               ON thread.provider_thread_id = json_extract(run.payload_json, '$.providerThreadId') \
             WHERE EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns AS turn \
                 WHERE turn.provider_thread_id = thread.provider_thread_id \
                   AND turn.run_attempt_id = json_extract(run.payload_json, '$.activeAttemptId') \
                   AND turn.node_id = json_extract(run.payload_json, '$.rootNodeId') \
                   AND turn.status = 'running')",
        )?
        .query_row([thread_id], |row| {
            Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?))
        })
        .optional()
        .map(|found| found.and_then(|(session, thread)| Some((session?, thread))))
}
