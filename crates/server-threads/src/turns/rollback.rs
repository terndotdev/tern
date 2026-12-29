//! Rewinding a thread to a checkpoint (`checkpoint.rollback`), ported from `Orchestrator.ts`
//! (`dispatchCheckpointRollback`, `dispatchCheckpointRollbackFail`), `CheckpointRollbackService.ts`
//! (`execute`), the `provider-thread.rollback` case of `EffectWorker.ts`,
//! `ProjectionStore.getCheckpointRollbackContext` and `CheckpointRestoreSafety.ts`.
//!
//! The command records the request on the thread and queues `provider-thread.rollback`, which
//! rolls the provider's conversation back through the bridge (`rollbackThread`), restores the
//! thread's files to the checkpoint unless asked not to, drops the checkpoints after the target,
//! and marks the runs after it `rolled_back`. A rollback that fails sends
//! `checkpoint.rollback.fail`, which shows the failure on the thread.
//!
//! Files are restored only in a worktree no other thread works in (`restore_isolated`), as
//! upstream restores them; a thread in its project's folder rewinds its conversation alone. A
//! thread in a task folder restores the folder's repositories with it, each to its own snapshot
//! (`repository_rewind_checkpoint`), and a repository a discarded run changed without one is left
//! as it is and named on the thread. Every rewind drops the snapshots the thread's tracked
//! repositories took at the discarded runs (`discardRepositorySnapshots`).
//!
//! A provider that cannot truncate its conversation (ACP's) rolls back into a fresh native
//! session; the next turn hands it the kept conversation (`native_session_misses_kept_turns`,
//! `start`).
//!
//! What a rollback decides of the records read here is in `tern-server-thread-runs-model`'s
//! `turns::rollback`: which checkpoints it can restore, what the command refuses and records,
//! which other threads count when a restore needs a worktree of its own, which provider turn it
//! goes back to, which repositories go back with the files, and the events a finished rewind
//! writes.

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value};
use tern_server_threads_model::turns::rollback::{
    Accepted, Request, SHARED_WORKSPACE_RESTORE_MESSAGE, Sharing, any_repository_rewinds,
    capability_refusal, checkouts, checkpoint_refusal, discarded_ordinals, failed, invalid_message,
    kept_provider_turns, kept_turns_replaced, linked_project_folder, overlaps, provider_changed,
    provider_changed_message, provider_turn_target, repository_name, requested, restores,
    rewind_repositories, rewinds_natively, rewound, rollback_input, rollback_session,
    rolled_thread, runtime_policy, scope_refusal, sharing, stale_in_scope, target_turn,
    task_repositories, thread_start_target, truncates_conversation, turn_refusal,
    turn_unavailable_message, unrestored, valid_target,
};

use super::Turns;
use super::batch::Batch;
use super::broken;
use super::start::{session_id, write_events};
use super::write::Writer;
use crate::threads::decide::{Plan, Refusal, load, not_applied};
use crate::threads::thread::{Thread, iso};
use crate::unwind::{Panicked, blocking, caught};

pub use tern_server_threads_model::turns::rollback::{Failed, ROLLBACK_FAILED_MESSAGE};

type Record = Map<String, Value>;
type Decided = Result<Plan, Refusal>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

pub(super) fn records(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Record>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_map(params, |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect())
}

pub(super) fn record(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Option<Record>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_row(params, |row| row.get::<_, String>(0))
        .optional()?
        .and_then(|text| serde_json::from_str(&text).ok()))
}

fn checkpoint(
    transaction: &Transaction<'_>,
    thread_id: &str,
    checkpoint_id: &str,
) -> rusqlite::Result<Option<Record>> {
    record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_checkpoints \
         WHERE thread_id = ?1 AND checkpoint_id = ?2",
        [thread_id, checkpoint_id],
    )
}

fn scope(
    transaction: &Transaction<'_>,
    thread_id: &str,
    scope_id: &str,
) -> rusqlite::Result<Option<Record>> {
    record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_checkpoint_scopes \
         WHERE thread_id = ?1 AND scope_id = ?2",
        [thread_id, scope_id],
    )
}

/// The thread's repository scopes' checkpoints.
fn repository_checkpoints(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Vec<Record>> {
    records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_checkpoints \
         WHERE thread_id = ?1 AND scope_id IN (SELECT scope_id \
           FROM orchestration_v2_projection_checkpoint_scopes \
           WHERE thread_id = ?1 AND json_type(payload_json, '$.repositoryPath') = 'text') \
         ORDER BY scope_id ASC, ordinal_within_scope ASC",
        [thread_id],
    )
}

/// The task folder the thread's worktree is in (`TaskFolderStore.findContaining`).
fn task_folder(transaction: &Transaction<'_>, thread: &Thread) -> rusqlite::Result<Option<Value>> {
    match thread.text("worktreePath") {
        Some(worktree) => super::stores::containing(transaction, worktree),
        None => Ok(None),
    }
}

/// The capabilities the provider session reported, which are its adapter's.
fn session_capabilities(
    transaction: &Transaction<'_>,
    provider_session_id: &str,
) -> rusqlite::Result<Option<Value>> {
    let stored: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.capabilities') \
             FROM orchestration_v2_projection_provider_sessions WHERE provider_session_id = ?1",
        )?
        .query_row([provider_session_id], |row| row.get(0))
        .optional()?
        .flatten();
    Ok(stored.and_then(|stored| serde_json::from_str(&stored).ok()))
}

/// `providerTurnForRun`: the latest provider turn of the run's active attempt, or the one the
/// attempt names.
pub(crate) fn provider_turn_for_run(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
) -> rusqlite::Result<Option<Record>> {
    let Some(attempt_id) = text(run, "activeAttemptId") else {
        return Ok(None);
    };
    let latest = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
         WHERE thread_id = ?1 AND run_attempt_id = ?2 ORDER BY ordinal DESC LIMIT 1",
        [thread_id, attempt_id],
    )?;
    if latest.is_some() {
        return Ok(latest);
    }
    let named: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.providerTurnId') \
             FROM orchestration_v2_projection_run_attempts WHERE thread_id = ?1 AND attempt_id = ?2",
        )?
        .query_row([thread_id, attempt_id], |row| row.get(0))
        .optional()?
        .flatten();
    match named {
        Some(id) => record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND provider_turn_id = ?2",
            [thread_id, id.as_str()],
        ),
        None => Ok(None),
    }
}

/// `path.resolve` after `realPath`: the folder as the file system names it, or as written when
/// it is gone.
fn resolved(path: &str) -> std::path::PathBuf {
    tern_server_paths::canonicalize(path).unwrap_or_else(|_| std::path::PathBuf::from(path))
}

/// The folders of `thread_id`'s query, each once.
fn folders(
    transaction: &Transaction<'_>,
    sql: &str,
    thread_id: &str,
) -> rusqlite::Result<Vec<String>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_map([thread_id], |row| row.get::<_, Option<String>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect())
}

/// `isCheckpointRestoreIsolated`: the thread works in a worktree that is the checkpoint's folder,
/// and no other thread's worktree, checkpoint folder or open session's folder is inside it or
/// holds it, nor inside or around the task folder's repository worktrees (`repositories`) a file
/// restore reaches too. Which other threads count is the model's `sharing`, and whether a folder
/// is inside or around another its `overlaps`.
fn restore_isolated(
    transaction: &Transaction<'_>,
    thread: &Thread,
    scope_cwd: &str,
    repositories: &[String],
) -> rusqlite::Result<bool> {
    let Some(worktree) = thread.text("worktreePath") else {
        return Ok(false);
    };
    let cwd = resolved(scope_cwd);
    if cwd != resolved(worktree) {
        return Ok(false);
    }
    let restored: Vec<std::path::PathBuf> = std::iter::once(cwd.clone())
        .chain(repositories.iter().map(|path| resolved(path)))
        .collect();
    let others = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id != ?1",
        [thread.id()],
    )?;
    let mut checked = std::collections::HashSet::new();
    for other in &others {
        let sharing = sharing(other, worktree);
        if sharing == Sharing::Ignored {
            continue;
        }
        let other_id = text(other, "id").unwrap_or_default();
        if sharing == Sharing::IfItWorked {
            let worked: bool = transaction
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
                     WHERE thread_id = ?1 \
                       AND type IN ('command_execution', 'file_change', 'dynamic_tool'))",
                )?
                .query_row([other_id], |row| row.get(0))?;
            if !worked {
                continue;
            }
        }
        let mut paths: Vec<String> = text(other, "worktreePath")
            .map(str::to_owned)
            .into_iter()
            .collect();
        paths.extend(folders(
            transaction,
            "SELECT json_extract(payload_json, '$.cwd') \
             FROM orchestration_v2_projection_checkpoint_scopes WHERE thread_id = ?1",
            other_id,
        )?);
        // Errored sessions can still stream, and a shared session keeps another thread's folder.
        paths.extend(folders(
            transaction,
            "SELECT json_extract(session.payload_json, '$.cwd') \
             FROM orchestration_v2_projection_provider_sessions AS session \
             JOIN orchestration_v2_projection_provider_session_bindings AS binding \
               ON binding.provider_session_id = session.provider_session_id \
             WHERE binding.thread_id = ?1 \
               AND json_extract(session.payload_json, '$.status') != 'stopped' \
               AND json_extract(session.payload_json, \
                 '$.capabilities.sessions.supportsMultipleProviderThreadsPerSession') IS NOT 1",
            other_id,
        )?);
        for path in paths {
            if !checked.insert(path.clone()) {
                continue;
            }
            let Ok(other_cwd) = tern_server_paths::canonicalize(&path) else {
                continue;
            };
            if overlaps(&restored, &other_cwd) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// `dispatchCheckpointRollback`.
pub fn dispatch(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    restore_files: Option<bool>,
    scope_id: &str,
    checkpoint_id: &str,
    now: i64,
) -> rusqlite::Result<Decided> {
    let dispatch = |cause: String| Ok(Err(Refusal::Dispatch(cause)));
    let thread = match load(transaction, thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if thread.deleted() {
        return dispatch(format!("Thread {thread_id} is deleted."));
    }
    let provider_thread = match thread.text("activeProviderThreadId") {
        Some(id) => record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE thread_id = ?1 AND provider_thread_id = ?2",
            [thread_id, id],
        )?,
        None => None,
    };
    let (provider_thread_id, provider_session_id) = match rollback_session(provider_thread.as_ref())
    {
        Ok(session) => session,
        Err(refusal) => return dispatch(refusal),
    };
    let model_selection = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
    let instance_id = model_selection["instanceId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let Some(capabilities) = session_capabilities(transaction, provider_session_id)? else {
        return Ok(Err(not_applied(
            "a rollback whose provider session left no record",
            "not ported",
        )));
    };
    if let Some(refusal) = capability_refusal(&capabilities, &instance_id, command_id) {
        return dispatch(refusal);
    }
    let Some(target) = checkpoint(transaction, thread_id, checkpoint_id)? else {
        return dispatch(format!("Checkpoint {checkpoint_id} was not found."));
    };
    let keeps_files = restore_files == Some(false);
    let task_folder = if keeps_files {
        None
    } else {
        task_folder(transaction, &thread)?
    };
    // A task folder's linked project folder has no snapshot; its repositories can still restore.
    let restores_repositories = linked_project_folder(task_folder.as_ref()) && {
        let checkpoints = repository_checkpoints(transaction, thread_id)?;
        any_repository_rewinds(&checkpoints, target["appRunOrdinal"].as_i64().unwrap_or(0))
    };
    if let Some(refusal) =
        checkpoint_refusal(checkpoint_id, &target, !keeps_files, restores_repositories)
    {
        return dispatch(refusal);
    }
    let target_scope_id = text(&target, "scopeId").unwrap_or_default();
    let Some(target_scope) = scope(transaction, thread_id, target_scope_id)? else {
        return dispatch(format!("Checkpoint scope {target_scope_id} was not found."));
    };
    if let Some(refusal) = scope_refusal(checkpoint_id, target_scope_id, scope_id, &target_scope) {
        return dispatch(refusal);
    }
    if !keeps_files
        && !restore_isolated(
            transaction,
            &thread,
            text(&target_scope, "cwd").unwrap_or_default(),
            &task_repositories(task_folder.as_ref()),
        )?
    {
        return dispatch(SHARED_WORKSPACE_RESTORE_MESSAGE.to_owned());
    }
    let target_ordinal = target["appRunOrdinal"].as_i64().unwrap_or(0);
    if target_ordinal > 0 {
        let run = record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_runs \
             WHERE thread_id = ?1 AND ordinal = ?2",
            rusqlite::params![thread_id, target_ordinal],
        )?;
        let turn = match &run {
            Some(run) if text(run, "status") != Some("rolled_back") => {
                provider_turn_for_run(transaction, thread_id, run)?
            }
            _ => None,
        };
        if let Some(refusal) = turn_refusal(checkpoint_id, provider_thread_id, turn.as_ref()) {
            return dispatch(refusal);
        }
    }
    Ok(requested(
        thread,
        thread_id,
        command_id,
        instance_id,
        restore_files,
        provider_thread_id,
        scope_id,
        checkpoint_id,
        now,
    ))
}

/// `dispatchCheckpointRollbackFail`: the failure shows on the thread, unless another rollback
/// replaced the one that failed.
pub fn fail(
    transaction: &Transaction<'_>,
    thread_id: &str,
    request_id: &str,
    message: &str,
    now: i64,
) -> rusqlite::Result<Decided> {
    Ok(match load(transaction, thread_id)? {
        Ok(thread) => failed(thread, request_id, message, now),
        Err(refusal) => Err(refusal),
    })
}

/// `nativeSessionMissesKeptTurns`, for a provider that cannot truncate its conversation: the
/// native session lost the conversation kept before the run at `run_ordinal`, as a rollback
/// leaves it. The turn then moves to a fresh session with the kept conversation handed over.
pub(crate) fn native_session_misses_kept_turns(
    transaction: &Transaction<'_>,
    thread: &Record,
    provider_thread: &Record,
    run_ordinal: i64,
) -> rusqlite::Result<bool> {
    let Some(native_id) = provider_thread["nativeThreadRef"]["nativeId"].as_str() else {
        return Ok(false);
    };
    let capabilities = match text(provider_thread, "providerSessionId") {
        Some(id) => session_capabilities(transaction, id)?,
        None => None,
    };
    if truncates_conversation(capabilities.as_ref()) {
        return Ok(false);
    }
    let thread_id = text(thread, "id").unwrap_or_default();
    let provider_thread_id = text(provider_thread, "id").unwrap_or_default();
    // Accepted attempts: those a delivered provider turn ran, with their run's ordinal and status.
    let accepted: Vec<Accepted> = transaction
        .prepare_cached(
            "SELECT attempt.payload_json, run.ordinal, run.status \
             FROM orchestration_v2_projection_run_attempts AS attempt \
             JOIN orchestration_v2_projection_runs AS run ON run.run_id = attempt.run_id \
             WHERE attempt.thread_id = ?1 AND attempt.attempt_id IN ( \
               SELECT run_attempt_id FROM orchestration_v2_projection_provider_turns \
               WHERE thread_id = ?1 AND run_attempt_id IS NOT NULL \
                 AND json_extract(payload_json, '$.promptDropped') IS NOT 1)",
        )?
        .query_map([thread_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|(attempt, ordinal, status)| {
            serde_json::from_str(&attempt)
                .ok()
                .map(|attempt| (attempt, ordinal, status))
        })
        .collect();
    if !kept_turns_replaced(
        thread,
        provider_thread_id,
        native_id,
        &accepted,
        run_ordinal,
    ) {
        return Ok(false);
    }
    let delivered: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_context_handoffs \
             WHERE thread_id = ?1 AND to_provider_thread_id = ?2 \
               AND json_extract(payload_json, '$.delivery.nativeThreadId') = ?3 \
               AND json_extract(payload_json, '$.delivery.status') != 'pending')",
        )?
        .query_row([thread_id, provider_thread_id, native_id], |row| row.get(0))?;
    Ok(!delivered)
}

/// What `provider-thread.rollback` reads (`getCheckpointRollbackContext`), checked as
/// `execute` checks it.
struct Context {
    provider_thread: Record,
    instance_id: String,
    model_selection: Value,
    runtime_policy: Value,
    scope: Record,
    target: Value,
    runs: Vec<Record>,
    root_nodes: Vec<Record>,
    provider_thread_turns: Vec<Record>,
    stale: Vec<Record>,
    target_ordinal: i64,
    /// The checkpoint the files go back to, when they are restored.
    restore: Option<Record>,
    /// Whether the thread's task folder repositories are restored with its files.
    restores_repositories: bool,
    /// What the bridge's `WorkspaceFolders` reads for the thread (`stores::for_thread`).
    stores: Value,
    /// The repository scopes' checkpoints, when the repositories are restored.
    repository_checkpoints: Vec<Record>,
    /// Why a rewind with nothing to restore is refused.
    invalid_message: String,
}

fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
    request: &Value,
) -> rusqlite::Result<Result<Option<Context>, String>> {
    let Request {
        provider_thread_id,
        checkpoint_id,
        scope_id,
        restore_files,
    } = Request::of(request);
    let thread = match load(transaction, thread_id)? {
        Ok(thread) => thread,
        Err(_) => return Ok(Err(format!("thread {thread_id} is missing"))),
    };
    if thread.deleted() {
        return Ok(Ok(None));
    }
    let provider_thread = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE thread_id = ?1 AND provider_thread_id = ?2",
        [thread_id, provider_thread_id],
    )?
    .map(|stored| super::schemas::provider_thread(&stored).unwrap_or(stored));
    let checkpoint = checkpoint(transaction, thread_id, checkpoint_id)?;
    let scope = scope(transaction, thread_id, scope_id)?;
    let invalid = || {
        Ok(Err(invalid_message(
            checkpoint_id,
            provider_thread_id,
            thread_id,
        )))
    };
    let (Some(provider_thread), Some(checkpoint), Some(scope)) =
        (provider_thread, checkpoint, scope)
    else {
        return invalid();
    };
    let task_folder = task_folder(transaction, &thread)?;
    let linked_project_folder = linked_project_folder(task_folder.as_ref());
    if !valid_target(
        &provider_thread,
        &checkpoint,
        &scope,
        restore_files,
        linked_project_folder,
    ) {
        return invalid();
    }
    let model_selection = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
    if provider_changed(&thread, provider_thread_id, &provider_thread) {
        return Ok(Err(provider_changed_message(checkpoint_id, thread_id)));
    }
    let target_ordinal = checkpoint["appRunOrdinal"].as_i64().unwrap_or(0);
    let target_attempt: Option<(String, Option<String>, String)> = transaction
        .prepare_cached(
            "SELECT attempt.attempt_id, json_extract(attempt.payload_json, '$.providerTurnId'), \
               attempt.run_id \
             FROM orchestration_v2_projection_run_attempts AS attempt \
             JOIN orchestration_v2_projection_runs AS run \
               ON attempt.attempt_id = json_extract(run.payload_json, '$.activeAttemptId') \
             WHERE run.thread_id = ?1 AND run.ordinal = ?2 \
               AND run.status != 'rolled_back' AND attempt.thread_id = ?1",
        )?
        .query_row(rusqlite::params![thread_id, target_ordinal], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()?;
    let runs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs \
         WHERE thread_id = ?1 AND ordinal > ?2 \
           AND status IN ('completed', 'interrupted', 'failed', 'cancelled') \
         ORDER BY ordinal ASC",
        rusqlite::params![thread_id, target_ordinal],
    )?;
    let rolled_back: Vec<String> = transaction
        .prepare_cached(
            "SELECT attempt.attempt_id FROM orchestration_v2_projection_run_attempts AS attempt \
             JOIN orchestration_v2_projection_runs AS run ON run.run_id = attempt.run_id \
             WHERE run.thread_id = ?1 AND run.status = 'rolled_back' AND attempt.thread_id = ?1",
        )?
        .query_map([thread_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let stale = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_checkpoints \
         WHERE thread_id = ?1 AND status = 'ready' \
           AND ((scope_id = ?2 AND app_run_ordinal > ?3) \
             OR (ordinal_within_scope > ?3 AND scope_id IN ( \
               SELECT scope_id FROM orchestration_v2_projection_checkpoint_scopes \
               WHERE thread_id = ?1 AND kind = 'manual'))) \
         ORDER BY scope_id = ?2 DESC, scope_id ASC, ordinal_within_scope ASC",
        rusqlite::params![thread_id, scope_id, target_ordinal],
    )?;
    let mut root_nodes = Vec::new();
    for run in &runs {
        if let Some(node) = record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_nodes \
             WHERE thread_id = ?1 AND node_id = ?2",
            [thread_id, text(run, "rootNodeId").unwrap_or_default()],
        )? {
            root_nodes.push(node);
        }
    }
    let (attempt_id, attempt_turn_id) = target_attempt
        .as_ref()
        .map_or((None, None), |(id, turn, _)| {
            (Some(id.as_str()), turn.as_deref())
        });
    let provider_turns = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
         WHERE thread_id = ?1 AND (provider_thread_id = ?2 OR provider_turn_id = ?3 \
           OR run_attempt_id = ?4) \
         ORDER BY provider_thread_id ASC, ordinal ASC",
        rusqlite::params![thread_id, provider_thread_id, attempt_turn_id, attempt_id],
    )?;
    let target = if target_ordinal == 0 {
        thread_start_target(checkpoint_id)
    } else {
        let Some(turn) = target_turn(
            &provider_turns,
            attempt_id,
            attempt_turn_id,
            provider_thread_id,
        ) else {
            return Ok(Err(turn_unavailable_message(
                checkpoint_id,
                provider_thread_id,
            )));
        };
        let message = match &target_attempt {
            Some((_, _, run_id)) => record(
                transaction,
                "SELECT message.payload_json FROM orchestration_v2_projection_messages AS message \
                 JOIN orchestration_v2_projection_runs AS run \
                   ON message.message_id = json_extract(run.payload_json, '$.userMessageId') \
                 WHERE run.thread_id = ?1 AND run.run_id = ?2 AND message.thread_id = ?1",
                [thread_id, run_id.as_str()],
            )?,
            None => None,
        };
        provider_turn_target(checkpoint_id, target_ordinal, turn, message.as_ref())
    };
    // Upstream makes a worktree its storage cleanup removed again first, and a task folder's
    // missing checkouts; own mode does not port storage cleanup, so only a checkout removed by
    // hand is gone.
    let repositories = task_repositories(task_folder.as_ref());
    if restore_files && let Some(worktree) = thread.text("worktreePath") {
        let gone = checkouts(worktree, &repositories, linked_project_folder)
            .into_iter()
            .find(|checkout| {
                let path = std::path::Path::new(checkout.path);
                if checkout.repository {
                    !path.join(".git").exists()
                } else {
                    !path.exists()
                }
            });
        if let Some(gone) = gone {
            return Ok(Err(format!("The worktree {} is gone.", gone.path)));
        }
    }
    if restore_files
        && !restore_isolated(
            transaction,
            &thread,
            text(&scope, "cwd").unwrap_or_default(),
            &repositories,
        )?
    {
        return Ok(Err(SHARED_WORKSPACE_RESTORE_MESSAGE.to_owned()));
    }
    // A rewind with nothing to restore is refused before the conversation changes; a task
    // folder's repositories are read first (`restore_targets`).
    let Some(restores) = restores(restore_files, &checkpoint, task_folder.is_some()) else {
        return invalid();
    };
    let stores = super::stores::for_thread(
        transaction,
        thread.text("projectId").unwrap_or_default(),
        thread.text("worktreePath"),
        false,
    )?;
    let repository_checkpoints = if restores.repositories {
        repository_checkpoints(transaction, thread_id)?
    } else {
        Vec::new()
    };
    let provider_thread_turns =
        kept_provider_turns(provider_turns, provider_thread_id, &rolled_back);
    let runtime_policy = runtime_policy(&thread, &scope);
    let invalid_message = invalid_message(checkpoint_id, provider_thread_id, thread_id);
    Ok(Ok(Some(Context {
        restores_repositories: restores.repositories,
        stores,
        repository_checkpoints,
        invalid_message,
        instance_id: model_selection["instanceId"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        provider_thread,
        model_selection,
        runtime_policy,
        scope,
        target,
        runs,
        root_nodes,
        provider_thread_turns,
        stale,
        target_ordinal,
        restore: restores.files.then_some(checkpoint),
    })))
}

impl Turns {
    /// The `provider-thread.rollback` effect (`CheckpointRollbackService.execute`). `Err` says
    /// why the rollback did not happen, or that one that panicked may have happened in part.
    pub async fn rollback(
        self: &Arc<Self>,
        thread_id: &str,
        request: &Value,
        request_id: &str,
    ) -> Result<(), Failed> {
        let db = self.db.clone();
        let (thread, input) = (thread_id.to_owned(), request.clone());
        let panicked = |_: Panicked| Failed::panicked(broken::ROLLING_BACK);
        let context = caught(blocking(move || {
            db.read(|transaction| read(transaction, &thread, &input))
        }));
        let context = context
            .await
            .map_err(panicked)??
            .map_err(|error| error.to_string())??;
        let Some(context) = context else {
            return Ok(());
        };
        let session = session_id(&context.provider_thread, &context.instance_id, thread_id);
        self.on_session(
            &session,
            broken::ROLLING_BACK,
            self.roll_back(thread_id, context, request_id),
        )
        .await
        .unwrap_or_else(|why| Err(Failed::panicked(&why)))
    }

    /// Rolls the thread back to the checkpoint, as `context` was read and checked.
    async fn roll_back(
        self: &Arc<Self>,
        thread_id: &str,
        mut context: Context,
        request_id: &str,
    ) -> Result<(), Failed> {
        let thread_ref =
            crate::vcs::checkpoints::folders::ThreadRef::from_value(&context.stores["thread"]);
        let thread_stores =
            crate::vcs::checkpoints::folders::ThreadStores::from_value(&context.stores["stores"]);
        // Before the provider conversation changes: a rewind with nothing to restore is refused.
        let repositories: Vec<Record> = if context.restores_repositories {
            let checkpoints = self.checkpoints.clone();
            let scope = context.scope.clone();
            let thread = thread_ref.clone();
            let stores = thread_stores.clone();
            let read =
                blocking(move || checkpoints.repository_scopes(&scope, thread.as_ref(), &stores))
                    .await?;
            // Unknown repositories are not "none": the rewind would leave their changes unmentioned.
            let Some(read) = read else {
                return Err(String::from("The thread's repositories could not be read.").into());
            };
            read
        } else {
            Vec::new()
        };
        // Changed by a discarded run, with no snapshot of how it was before: left as it is.
        let rewound_repositories = rewind_repositories(
            &repositories,
            &context.repository_checkpoints,
            context.target_ordinal,
        );
        let (repository_targets, unrestorable) = (
            rewound_repositories.targets,
            rewound_repositories.unrestorable,
        );
        if !unrestorable.is_empty() {
            let folders: Vec<&str> = unrestorable
                .iter()
                .filter_map(|scope| text(scope, "cwd"))
                .collect();
            tracing::warn!(
                thread = thread_id,
                ?folders,
                "Edit from here cannot restore repositories without a snapshot"
            );
        }
        let unrestorable: Vec<String> = unrestorable.iter().map(repository_name).collect();
        let mut restore_targets: Vec<crate::vcs::checkpoints::RestoreTarget> = context
            .restore
            .iter()
            .map(|checkpoint| crate::vcs::checkpoints::RestoreTarget {
                scope: context.scope.clone(),
                checkpoint: checkpoint.clone(),
            })
            .collect();
        restore_targets.extend(repository_targets.iter().map(|(scope, checkpoint)| {
            crate::vcs::checkpoints::RestoreTarget {
                scope: scope.clone(),
                checkpoint: checkpoint.clone(),
            }
        }));
        if context.restores_repositories && restore_targets.is_empty() {
            return Err(context.invalid_message.clone().into());
        }
        if let Some(workspace) =
            super::start::runtime_workspace(&self.checkpoints, &context.stores).await
        {
            context.runtime_policy["workspace"] = workspace;
        }
        let session = self
            .session(
                thread_id,
                &context.provider_thread,
                &context.instance_id,
                &context.model_selection,
                &context.runtime_policy,
            )
            .await?;
        let rolled = if !rewinds_natively(&context.provider_thread, &context.runs) {
            Ok(context.provider_thread.clone())
        } else {
            session
                .runtime
                .run(
                    tern_server_provider::Operation::RollbackThread,
                    rollback_input(
                        &context.provider_thread,
                        &context.target,
                        &context.provider_thread_turns,
                    ),
                )
                .await
                .map(|snapshot| rolled_thread(&snapshot))
                .map_err(|error| error.to_string())
        };
        if session.consumers.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            self.mark_idle(thread_id, &session);
        }
        let provider_thread = rolled?;
        if !restore_targets.is_empty() {
            let mut scopes = vec![context.scope.clone()];
            scopes.extend(repositories.iter().cloned());
            let restored = self.checkpoints.restore(&restore_targets, &scopes).await;
            if !restored.restored {
                return Err(Failed::restore(restored.cause, restored.message));
            }
        }
        let scoped = stale_in_scope(&context.stale, &context.scope);
        if !scoped.is_empty() {
            self.checkpoints
                .delete_stale_refs(&context.scope, &scoped)
                .await
                .map_err(Failed::from)?;
        }
        // A rollback reuses the ordinals, and a snapshot left behind would pass for a later
        // turn's baseline; a failure is logged, not raised.
        let ordinals = discarded_ordinals(&context.runs);
        if !ordinals.is_empty() {
            self.checkpoints
                .discard_repository_snapshots(
                    &context.scope,
                    thread_ref.as_ref(),
                    &thread_stores,
                    &ordinals,
                )
                .await;
        }

        let now = iso(Timestamp::now().as_millisecond());
        let mut events = rewound(
            thread_id,
            &context.provider_thread,
            provider_thread,
            context.target_ordinal,
            &context.stale,
            &context.runs,
            &context.root_nodes,
            &now,
        );
        let db = self.db.clone();
        let (thread_id, request_id) = (thread_id.to_owned(), request_id.to_owned());
        blocking(move || {
            db.write(|transaction| {
                // First, so a client that sees the runs rolled back already knows what was left.
                if !unrestorable.is_empty()
                    && let Some(Ok(thread)) = crate::threads::thread::read(transaction, &thread_id)?
                    && let Some(event) =
                        unrestored(thread, &thread_id, &request_id, &unrestorable, &now)
                {
                    events.insert(0, event);
                }
                let writers = vec![Writer::default(); events.len()];
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, &mut events, &writers)?;
                batch.finish(transaction)
            })
        })
        .await?
        .map_err(|error: rusqlite::Error| error.to_string().into())
    }
}
