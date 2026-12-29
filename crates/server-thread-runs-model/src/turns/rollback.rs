//! What rewinding a thread to a checkpoint decides, ported from `Orchestrator.ts`
//! (`dispatchCheckpointRollback`, `dispatchCheckpointRollbackFail`), `CheckpointRollbackService.ts`
//! (`execute`, `repositoryRewindCheckpoint`) and `nativeSessionMissesKeptTurns`, from the records
//! `tern-server-threads`' `rollback` reads and hands in: which checkpoints a rewind can restore,
//! what `checkpoint.rollback` refuses and records, what `checkpoint.rollback.fail` shows, which
//! provider turn a rewind goes back to and which turns the provider keeps, which tracked
//! repositories go back with the files and which are left as they are, and the events a finished
//! rewind writes.
//!
//! It also decides which other threads count when a restore needs a worktree no other thread
//! works in (`sharing`, `overlaps`). What reads the store or the file system stays there: the
//! thread's records, the other threads' folders and how the file system names them
//! (`restore_isolated`), whether a worktree is gone,
//! the session a rewind opens, the provider's rollback, the restore and the refs it deletes.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::domain::Domain;
use super::schemas::ordered;
use crate::threads::decide::thread_event;
use crate::threads::plan::{Effect, Event, Plan, Refusal};

/// `ROLLBACK_FAILED_MESSAGE`.
pub const ROLLBACK_FAILED_MESSAGE: &str = "The provider could not roll back this conversation. Try again; if it keeps failing, check the provider and server logs.";

/// `SHARED_WORKSPACE_RESTORE_MESSAGE`.
pub const SHARED_WORKSPACE_RESTORE_MESSAGE: &str = "File restore requires an isolated worktree. This workspace may contain changes from another thread or a side chat. Rewind the conversation without restoring files instead, or delete side chats you no longer need.";

/// Why a rollback did not run, and the message the thread shows for it
/// (`rollbackFailureClientMessage`): the restore's own when it has one, such as Git's index lock,
/// anything else the generic one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub cause: String,
    pub message: String,
}

impl Failed {
    /// A restore that failed, as the restore tells it.
    pub fn restore(cause: Option<String>, message: Option<String>) -> Self {
        Self {
            cause: cause.unwrap_or_else(|| "the restore failed".to_owned()),
            message: message.unwrap_or_else(|| ROLLBACK_FAILED_MESSAGE.to_owned()),
        }
    }

    /// A rollback the server itself broke off, which `why` tells the user.
    pub fn panicked(why: &str) -> Self {
        Self {
            cause: why.to_owned(),
            message: why.to_owned(),
        }
    }
}

impl From<String> for Failed {
    fn from(cause: String) -> Self {
        Self {
            cause,
            message: ROLLBACK_FAILED_MESSAGE.to_owned(),
        }
    }
}

/// A stored record's payload.
pub type Record = Map<String, Value>;

/// An attempt a delivered provider turn ran, with its run's ordinal and status.
pub type Accepted = (Record, i64, String);

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal_within_scope(checkpoint: &Record) -> i64 {
    checkpoint["ordinalWithinScope"].as_i64().unwrap_or(0)
}

/// Whether a checkpoint is a run's own, rather than a baseline taken before one.
fn has_run(checkpoint: &Record) -> bool {
    !checkpoint.get("runId").is_none_or(Value::is_null)
}

/// `repositoryRewindCheckpoint`: the checkpoint a file rewind to run `target` restores a tracked
/// repository to, given that scope's checkpoints. Its records are sparse: the first snapshot at
/// or after the target is the target's own, or the baseline taken before the first later run that
/// changed it. `None` when no later run changed it, or when that state was never snapshotted.
pub fn repository_rewind_checkpoint<'a>(
    checkpoints: impl Iterator<Item = &'a Record> + Clone,
    target: i64,
) -> Option<&'a Record> {
    let first = checkpoints
        .clone()
        .filter(|checkpoint| {
            text(checkpoint, "status") == Some("ready")
                && ordinal_within_scope(checkpoint) >= target
        })
        .min_by_key(|checkpoint| ordinal_within_scope(checkpoint))?;
    // A later run's own checkpoint holds that run's changes, not the state before them.
    if ordinal_within_scope(first) != target && has_run(first) {
        return None;
    }
    // A run whose snapshot failed in between may have changed the repository unrecorded.
    let end = ordinal_within_scope(first);
    let unrecorded = checkpoints.into_iter().any(|checkpoint| {
        has_run(checkpoint)
            && matches!(text(checkpoint, "status"), Some("error" | "missing"))
            && ordinal_within_scope(checkpoint) > target
            && ordinal_within_scope(checkpoint) < end
    });
    (!unrecorded).then_some(first)
}

/// Whether a rewind to run `target` restores any of the thread's tracked repositories, given
/// their scopes' checkpoints in scope order.
pub fn any_repository_rewinds(checkpoints: &[Record], target: i64) -> bool {
    let mut scopes: Vec<&str> = checkpoints
        .iter()
        .filter_map(|checkpoint| text(checkpoint, "scopeId"))
        .collect();
    scopes.dedup();
    scopes.into_iter().any(|scope| {
        repository_rewind_checkpoint(
            checkpoints
                .iter()
                .filter(|checkpoint| text(checkpoint, "scopeId") == Some(scope)),
            target,
        )
        .is_some()
    })
}

/// Whether the thread's task folder links its project folder rather than a worktree of it. A
/// linked project folder is not a repository: it has no snapshot, by design, while its
/// repositories can still restore.
pub fn linked_project_folder(task_folder: Option<&Value>) -> bool {
    task_folder.is_some_and(|folder| folder["projectIsWorktree"] == false)
}

/// The repository worktrees a task folder's file restore reaches.
pub fn task_repositories(task_folder: Option<&Value>) -> Vec<String> {
    task_folder
        .and_then(|folder| folder["repositories"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|repository| repository["worktreePath"].as_str().map(str::to_owned))
        .collect()
}

/// What a restore's isolation check (`isCheckpointRestoreIsolated`) makes of another thread
/// before it reads that thread's folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sharing {
    /// A deleted thread shares nothing.
    Ignored,
    /// An idle side chat in the restored worktree shares it only once it ran a command, changed a
    /// file or called a tool, which is read only then.
    IfItWorked,
    /// Its worktree, checkpoint folders and open sessions' folders count.
    Counts,
}

/// What a restore of `worktree` makes of another thread: a deleted one is left out, and an idle
/// side chat in the same worktree counts only once it worked.
///
/// Upstream also leaves out a finished subagent's thread in the same worktree; own mode runs
/// none, so one from a copied database counts as sharing it.
pub fn sharing(other: &Record, worktree: &str) -> Sharing {
    if !other.get("deletedAt").is_none_or(Value::is_null) {
        return Sharing::Ignored;
    }
    if other["lineage"]["sideChat"] == true
        && other.get("activeRunId").is_none_or(Value::is_null)
        && text(other, "worktreePath") == Some(worktree)
    {
        return Sharing::IfItWorked;
    }
    Sharing::Counts
}

/// Whether another thread's folder, as the file system names it, is inside a folder a restore
/// reaches (`restored`) or holds one.
pub fn overlaps(restored: &[PathBuf], other: &Path) -> bool {
    restored
        .iter()
        .any(|folder| other.starts_with(folder) || folder.starts_with(other))
}

/// `commandPolicy.ensureRollback`: the capability a provider session lacks for a rollback, and
/// why.
pub fn ensure_rollback(capabilities: &Value) -> Option<(&'static str, &'static str)> {
    if capabilities["threads"]["canRollbackThread"] != true
        || (capabilities["checkpointing"]["providerCanRollbackConversation"] != true
            && capabilities["context"]["canConsumeHandoffSummaries"] != true)
    {
        return Some((
            "rollback",
            "providerInstanceId conversation rollback is unavailable",
        ));
    }
    if capabilities["checkpointing"]["providerRollbackReturnsSnapshot"] != true {
        return Some((
            "rollback_snapshot",
            "rollback must return a providerInstanceId thread snapshot",
        ));
    }
    None
}

/// Whether a provider session with these capabilities truncates its conversation on a rollback,
/// rather than rolling back into a fresh native session (ACP's). One that left no record counts
/// as truncating, so its conversation is not replaced.
pub fn truncates_conversation(capabilities: Option<&Value>) -> bool {
    capabilities.is_none_or(|capabilities| {
        capabilities["checkpointing"]["providerCanRollbackConversation"] == true
    })
}

/// Whether a checkpoint with `status` can be rewound to. A ready one always can; a missing or
/// failed snapshot otherwise supports a conversation rewind only, and a missing one also a
/// restore that `missing_restores` (the task folder's repositories) on its own.
pub fn restorable(status: &str, restore_files: bool, missing_restores: bool) -> bool {
    status == "ready"
        || (status == "error" && !restore_files)
        || (status == "missing" && (!restore_files || missing_restores))
}

/// The active provider thread a rollback goes back in and its session, or why there is none.
pub fn rollback_session(provider_thread: Option<&Record>) -> Result<(&str, &str), String> {
    let Some(provider_thread) = provider_thread else {
        return Err("No active provider thread exists for rollback.".to_owned());
    };
    let id = text(provider_thread, "id").unwrap_or_default();
    match text(provider_thread, "providerSessionId") {
        Some(session) => Ok((id, session)),
        None => Err(format!("Provider thread {id} has no provider session.")),
    }
}

/// What `checkpoint.rollback` refuses of the session's capabilities ([`ensure_rollback`]).
pub fn capability_refusal(
    capabilities: &Value,
    instance_id: &str,
    command_id: &str,
) -> Option<String> {
    ensure_rollback(capabilities).map(|(capability, detail)| {
        format!("{instance_id} cannot satisfy {capability} for command {command_id}: {detail}")
    })
}

/// What `checkpoint.rollback` refuses of the target checkpoint's snapshot: one that cannot be
/// restored as asked ([`restorable`]). Missing or failed snapshots otherwise support a
/// conversation rewind only.
pub fn checkpoint_refusal(
    checkpoint_id: &str,
    target: &Record,
    restore_files: bool,
    restores_repositories: bool,
) -> Option<String> {
    let status = text(target, "status").unwrap_or_default();
    (!restorable(status, restore_files, restores_repositories))
        .then(|| format!("Checkpoint {checkpoint_id} is {status} and cannot be restored."))
}

/// What `checkpoint.rollback` refuses of the target checkpoint's scope: one the command did not
/// name, or a tracked repository's.
pub fn scope_refusal(
    checkpoint_id: &str,
    target_scope_id: &str,
    scope_id: &str,
    target_scope: &Record,
) -> Option<String> {
    if target_scope_id != scope_id {
        return Some(format!(
            "Checkpoint {checkpoint_id} belongs to scope {target_scope_id}, not {scope_id}."
        ));
    }
    if target_scope
        .get("repositoryPath")
        .is_some_and(Value::is_string)
    {
        return Some(format!(
            "Checkpoint {checkpoint_id} belongs to a tracked repository; roll back to the thread's own checkpoint instead."
        ));
    }
    None
}

/// What `checkpoint.rollback` refuses of the target run's provider turn (`turn`, read when the
/// run was not rolled back already): none, or one on another provider thread.
pub fn turn_refusal(
    checkpoint_id: &str,
    provider_thread_id: &str,
    turn: Option<&Record>,
) -> Option<String> {
    let Some(turn) = turn else {
        return Some(format!(
            "Cannot roll back to checkpoint {checkpoint_id}: its provider turn is unavailable."
        ));
    };
    let turn_thread = text(turn, "providerThreadId").unwrap_or_default();
    (turn_thread != provider_thread_id).then(|| {
        format!(
            "Cannot roll back provider thread {provider_thread_id} to checkpoint {checkpoint_id}: target provider turn {} belongs to provider thread {turn_thread}.",
            text(turn, "id").unwrap_or_default()
        )
    })
}

/// What a rollback to a checkpoint the command checked records: the request on the thread, the
/// last failure and unrestored repositories cleared, `checkpoint.rollback-requested`, and the
/// `provider-thread.rollback` effect that carries it out.
#[allow(clippy::too_many_arguments)]
pub fn requested(
    mut thread: Thread,
    thread_id: &str,
    command_id: &str,
    instance_id: String,
    restore_files: Option<bool>,
    provider_thread_id: &str,
    scope_id: &str,
    checkpoint_id: &str,
    now: i64,
) -> Result<Plan, Refusal> {
    let now = iso(now);
    thread.set("rollbackRequestId", json!(command_id));
    thread.set("rollbackFailure", Value::Null);
    thread.set("rollbackUnrestored", Value::Null);
    thread.set("updatedAt", json!(now));
    let metadata = thread_event("thread.metadata-updated", &thread, &now)?;
    let requested = Event {
        kind: "checkpoint.rollback-requested",
        thread_id: thread_id.to_owned(),
        provider_instance_id: Some(instance_id),
        occurred_at: now.clone(),
        payload: ordered(&[
            ("scopeId", json!(scope_id)),
            ("checkpointId", json!(checkpoint_id)),
            ("requestedAt", json!(now)),
        ]),
        ..Event::default()
    };
    let mut request = vec![("type", json!("provider-thread.rollback"))];
    if let Some(restore_files) = restore_files {
        request.push(("restoreFiles", json!(restore_files)));
    }
    request.extend([
        ("providerThreadId", json!(provider_thread_id)),
        ("checkpointId", json!(checkpoint_id)),
        ("scopeId", json!(scope_id)),
    ]);
    Ok(Plan {
        events: vec![metadata, requested],
        effects: vec![Effect {
            id: format!(
                "effect:{command_id}:provider-thread.rollback:{provider_thread_id}:{checkpoint_id}"
            ),
            request: Value::Object(ordered(&request)),
        }],
        ..Plan::default()
    })
}

/// `dispatchCheckpointRollbackFail`: the failure shows on the thread, unless another rollback
/// replaced the one that failed. A deleted thread records nothing.
pub fn failed(
    mut thread: Thread,
    request_id: &str,
    message: &str,
    now: i64,
) -> Result<Plan, Refusal> {
    if thread.deleted() {
        return Ok(Plan::default());
    }
    if thread.text("rollbackRequestId") != Some(request_id) {
        return Err(Refusal::Dispatch(format!(
            "Rollback {request_id} is no longer the thread's current rollback."
        )));
    }
    let now = iso(now);
    thread.set(
        "rollbackFailure",
        json!({ "requestId": request_id, "message": message }),
    );
    thread.set("updatedAt", json!(now));
    thread_event("thread.metadata-updated", &thread, &now).map(|event| Plan {
        events: vec![event],
        ..Plan::default()
    })
}

/// The part of `nativeSessionMissesKeptTurns` the accepted attempts decide, for a provider that
/// cannot truncate its conversation: the newest attempt accepted on `provider_thread_id` was
/// rolled back or ran in another native session than `native_id`, and the thread keeps a
/// conversation before the run at `run_ordinal` (an earlier run that was not rolled back, or a
/// fork from a run outside a side chat). The kept conversation is then missing unless a handoff
/// already delivered it to `native_id`.
pub fn kept_turns_replaced(
    thread: &Record,
    provider_thread_id: &str,
    native_id: &str,
    accepted: &[Accepted],
    run_ordinal: i64,
) -> bool {
    let newest = accepted
        .iter()
        .filter(|(attempt, ..)| text(attempt, "providerThreadId") == Some(provider_thread_id))
        .max_by_key(|(attempt, ordinal, _)| (*ordinal, attempt["attemptOrdinal"].as_i64()));
    let Some((newest, _, newest_status)) = newest else {
        return false;
    };
    let forked_from_run = thread.get("forkedFrom").is_some_and(|forked| {
        forked["type"] == "run"
            && thread
                .get("lineage")
                .is_none_or(|lineage| lineage["sideChat"] != true)
    });
    let keeps_history = forked_from_run
        || accepted
            .iter()
            .any(|(_, ordinal, status)| *ordinal < run_ordinal && status != "rolled_back");
    let replaced = newest_status == "rolled_back"
        || text(newest, "nativeThreadId").is_some_and(|id| id != native_id);
    keeps_history && replaced
}

/// The checkpoint a `provider-thread.rollback` effect goes back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    pub provider_thread_id: &'a str,
    pub checkpoint_id: &'a str,
    pub scope_id: &'a str,
    /// Files go back too unless the request says not to.
    pub restore_files: bool,
}

impl<'a> Request<'a> {
    pub fn of(request: &'a Value) -> Self {
        let field = |key: &str| request[key].as_str().unwrap_or_default();
        Self {
            provider_thread_id: field("providerThreadId"),
            checkpoint_id: field("checkpointId"),
            scope_id: field("scopeId"),
            restore_files: request["restoreFiles"] != false,
        }
    }
}

/// A folder a file restore writes to, which must still be there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkout<'a> {
    pub path: &'a str,
    /// It is a Git checkout, so it must hold a `.git`.
    pub repository: bool,
}

/// The folders a file restore writes to, in the order they are checked: the thread's worktree,
/// which is no repository when it is a linked project folder, then its task folder's
/// repositories.
pub fn checkouts<'a>(
    worktree: &'a str,
    repositories: &'a [String],
    linked_project_folder: bool,
) -> Vec<Checkout<'a>> {
    let worktree = Checkout {
        path: worktree,
        repository: !linked_project_folder,
    };
    std::iter::once(worktree)
        .chain(repositories.iter().map(|path| Checkout {
            path,
            repository: true,
        }))
        .collect()
}

/// What a rewind restores beside the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restores {
    /// The thread's own files go back to the checkpoint, which has a snapshot of them.
    pub files: bool,
    /// The task folder's repositories go back with them.
    pub repositories: bool,
}

/// What a rewind to `checkpoint` restores, or `None` when it was asked to restore files and there
/// is nothing to restore, which is refused before the conversation changes. A task folder's
/// repositories are read first.
pub fn restores(restore_files: bool, checkpoint: &Record, task_folder: bool) -> Option<Restores> {
    let restores = Restores {
        files: restore_files && text(checkpoint, "status") == Some("ready"),
        repositories: restore_files && task_folder,
    };
    (!restore_files || restores.files || restores.repositories).then_some(restores)
}

/// What the session is sent to roll its conversation back (`rollbackThread`).
pub fn rollback_input(provider_thread: &Record, target: &Value, turns: &[Record]) -> Value {
    json!({
        "providerThread": provider_thread,
        "target": target,
        "providerThreadTurns": turns,
    })
}

/// Whether a rewind has the provider drop the `discarded` runs from its native conversation. One
/// that broke, or that a backup file brought from another computer, stays as it is: the next turn
/// hands the kept runs to a fresh one.
pub fn rewinds_natively(provider_thread: &Record, discarded: &[Record]) -> bool {
    !discarded.is_empty() && provider_thread["status"] != "error"
}

/// The provider thread a rollback's snapshot returned.
pub fn rolled_thread(snapshot: &Value) -> Record {
    snapshot["providerThread"]
        .as_object()
        .cloned()
        .unwrap_or_default()
}

/// Why `provider-thread.rollback` refuses a target it cannot rewind to.
pub fn invalid_message(checkpoint_id: &str, provider_thread_id: &str, thread_id: &str) -> String {
    format!(
        "Rollback target {checkpoint_id} for provider thread {provider_thread_id} on thread {thread_id} is incomplete or invalid."
    )
}

/// Whether `provider-thread.rollback`'s records still make a target it can rewind to, as
/// `execute` checks them: the provider thread has a session, the scope is the thread's own and
/// holds the checkpoint, and the checkpoint is `restorable`.
pub fn valid_target(
    provider_thread: &Record,
    checkpoint: &Record,
    scope: &Record,
    restore_files: bool,
    linked_project_folder: bool,
) -> bool {
    let status = text(checkpoint, "status").unwrap_or_default();
    !(provider_thread["providerSessionId"].is_null()
        || scope.get("repositoryPath").is_some_and(Value::is_string)
        || text(checkpoint, "scopeId") != text(scope, "id")
        || !restorable(status, restore_files, linked_project_folder))
}

/// Whether the thread moved to another provider thread or instance after the rollback was
/// requested.
pub fn provider_changed(
    thread: &Thread,
    provider_thread_id: &str,
    provider_thread: &Record,
) -> bool {
    thread.text("activeProviderThreadId") != Some(provider_thread_id)
        || provider_thread["providerInstanceId"]
            != thread.get("modelSelection").cloned().unwrap_or(Value::Null)["instanceId"]
}

/// Why a rewind stops when [`provider_changed`].
pub fn provider_changed_message(checkpoint_id: &str, thread_id: &str) -> String {
    format!(
        "Active provider changed before rollback target {checkpoint_id} could execute on thread {thread_id}."
    )
}

/// Why a rewind stops when the target run's provider turn is gone ([`target_turn`]).
pub fn turn_unavailable_message(checkpoint_id: &str, provider_thread_id: &str) -> String {
    format!(
        "Provider turn for rollback target {checkpoint_id} is unavailable on provider thread {provider_thread_id}."
    )
}

/// The rewind's target when it goes back to the thread's start.
pub fn thread_start_target(checkpoint_id: &str) -> Value {
    json!({ "type": "thread_start", "checkpointId": checkpoint_id, "appRunOrdinal": 0 })
}

/// The provider turn a rewind goes back to (`latestProviderTurnForAttempt`, or the turn the
/// target run's active attempt names), when it is on `provider_thread_id`.
pub fn target_turn<'a>(
    provider_turns: &'a [Record],
    attempt_id: Option<&str>,
    attempt_turn_id: Option<&str>,
    provider_thread_id: &str,
) -> Option<&'a Record> {
    provider_turns
        .iter()
        .filter(|turn| attempt_id.is_some() && text(turn, "runAttemptId") == attempt_id)
        .max_by_key(|turn| turn["ordinal"].as_i64())
        .or_else(|| {
            provider_turns
                .iter()
                .find(|turn| attempt_turn_id.is_some() && text(turn, "id") == attempt_turn_id)
        })
        .filter(|turn| text(turn, "providerThreadId") == Some(provider_thread_id))
}

/// The rewind's target when it goes back to run `ordinal`'s provider turn, with the user message
/// that started that run.
pub fn provider_turn_target(
    checkpoint_id: &str,
    ordinal: i64,
    turn: &Record,
    message: Option<&Record>,
) -> Value {
    let mut target = json!({
        "type": "provider_turn",
        "checkpointId": checkpoint_id,
        "appRunOrdinal": ordinal,
        "providerTurn": turn,
    });
    if let Some(message) = message {
        target["message"] = json!({
            "role": message["role"],
            "text": message["text"],
            "attachments": message["attachments"],
        });
    }
    target
}

/// The provider thread's turns the provider is handed, without those of rolled-back runs'
/// attempts (`rolled_back`).
pub fn kept_provider_turns(
    provider_turns: Vec<Record>,
    provider_thread_id: &str,
    rolled_back: &[String],
) -> Vec<Record> {
    provider_turns
        .into_iter()
        .filter(|turn| {
            text(turn, "providerThreadId") == Some(provider_thread_id)
                && text(turn, "runAttemptId").is_none_or(|id| !rolled_back.iter().any(|r| r == id))
        })
        .collect()
}

/// The runtime policy a rewind opens the thread's session with, in the target scope's folder.
pub fn runtime_policy(thread: &Thread, scope: &Record) -> Value {
    json!({
        "runtimeMode": thread.get("runtimeMode"),
        "interactionMode": thread.get("interactionMode"),
        "cwd": scope["cwd"],
    })
}

/// What a file rewind does with the thread's tracked repositories.
#[derive(Debug, Default)]
pub struct Repositories {
    /// Each repository that goes back, with the checkpoint it goes back to.
    pub targets: Vec<(Record, Record)>,
    /// The repositories a discarded run changed with no snapshot of how they were before: left
    /// as they are, and named on the thread.
    pub unrestorable: Vec<Record>,
}

/// Which of the repository scopes `repositories` a rewind to run `target` restores, from their
/// checkpoints (`recorded`), and which it cannot.
pub fn rewind_repositories(
    repositories: &[Record],
    recorded: &[Record],
    target: i64,
) -> Repositories {
    let of_scope = |scope: &Record| {
        let id = text(scope, "id").map(str::to_owned);
        recorded
            .iter()
            .filter(move |checkpoint| text(checkpoint, "scopeId").map(str::to_owned) == id)
    };
    let targets: Vec<(Record, Record)> = repositories
        .iter()
        .filter_map(|scope| {
            repository_rewind_checkpoint(of_scope(scope), target)
                .map(|checkpoint| (scope.clone(), checkpoint.clone()))
        })
        .collect();
    let unrestorable = repositories
        .iter()
        .filter(|scope| {
            !targets
                .iter()
                .any(|(restored, _)| text(restored, "id") == text(scope, "id"))
                && of_scope(scope).any(|checkpoint| {
                    ordinal_within_scope(checkpoint) > target
                        && (text(checkpoint, "status") == Some("ready") || has_run(checkpoint))
                })
        })
        .cloned()
        .collect();
    Repositories {
        targets,
        unrestorable,
    }
}

/// How the thread names a repository it left as it was: its label, or its folder's name.
pub fn repository_name(scope: &Record) -> String {
    text(scope, "label").map_or_else(
        || {
            Path::new(text(scope, "cwd").unwrap_or_default())
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        },
        str::to_owned,
    )
}

/// The stale checkpoints of the target's own scope, whose refs a rewind deletes.
pub fn stale_in_scope<'a>(stale: &'a [Record], scope: &Record) -> Vec<&'a Record> {
    stale
        .iter()
        .filter(|stale| text(stale, "scopeId") == text(scope, "id"))
        .collect()
}

/// The ordinals of the runs a rewind discards, whose repository snapshots it drops.
pub fn discarded_ordinals(runs: &[Record]) -> Vec<i64> {
    runs.iter()
        .filter_map(|run| run["ordinal"].as_i64())
        .collect()
}

/// The events a finished rewind writes: the provider thread the provider returned
/// (`provider_thread`), its last run now the target's, the checkpoints after the target `stale`,
/// and the runs after it and their root nodes `rolled_back`. `source` is the provider thread as
/// the rewind read it.
#[allow(clippy::too_many_arguments)]
pub fn rewound(
    thread_id: &str,
    source: &Record,
    mut provider_thread: Record,
    target_ordinal: i64,
    stale: &[Record],
    runs: &[Record],
    root_nodes: &[Record],
    now: &str,
) -> Vec<Domain> {
    provider_thread.insert(
        "lastRunOrdinal".into(),
        match target_ordinal {
            0 => Value::Null,
            ordinal => json!(ordinal),
        },
    );
    provider_thread.insert("updatedAt".into(), json!(now));
    let mut events = vec![Domain {
        kind: "provider-thread.updated",
        thread_id: thread_id.to_owned(),
        driver: text(source, "driver").map(str::to_owned),
        provider_instance_id: text(source, "providerInstanceId").map(str::to_owned),
        occurred_at: now.to_owned(),
        payload: provider_thread,
        ..Domain::default()
    }];
    for stale in stale {
        let mut payload = stale.clone();
        payload.insert("status".into(), json!("stale"));
        events.push(Domain {
            kind: "checkpoint.captured",
            thread_id: thread_id.to_owned(),
            run_id: text(stale, "runId").map(str::to_owned),
            node_id: text(stale, "nodeId").map(str::to_owned),
            provider_instance_id: text(source, "providerInstanceId").map(str::to_owned),
            occurred_at: now.to_owned(),
            payload,
            ..Domain::default()
        });
    }
    let rolled_back = |record: &Record| {
        let mut payload = record.clone();
        payload.insert("status".into(), json!("rolled_back"));
        payload.insert("completedAt".into(), json!(now));
        payload
    };
    for run in runs {
        let root = root_nodes
            .iter()
            .find(|node| text(node, "id") == text(run, "rootNodeId"));
        let scoped = |kind, payload| Domain {
            kind,
            thread_id: thread_id.to_owned(),
            run_id: text(run, "id").map(str::to_owned),
            node_id: root.and_then(|root| text(root, "id")).map(str::to_owned),
            provider_instance_id: text(run, "providerInstanceId").map(str::to_owned),
            occurred_at: now.to_owned(),
            payload,
            ..Domain::default()
        };
        events.push(scoped("run.updated", rolled_back(run)));
        if let Some(root) = root {
            events.push(scoped("node.updated", rolled_back(root)));
        }
    }
    events
}

/// The thread's event naming the repositories a rewind left as they were (`rollbackUnrestored`),
/// for request `request_id` on `thread_id`; `None` when the thread no longer encodes.
pub fn unrestored(
    mut thread: Thread,
    thread_id: &str,
    request_id: &str,
    repositories: &[String],
    now: &str,
) -> Option<Domain> {
    thread.set(
        "rollbackUnrestored",
        json!({ "requestId": request_id, "repositories": repositories }),
    );
    thread.set("updatedAt", json!(now));
    let payload = thread.encode().ok()?;
    Some(Domain {
        kind: "thread.metadata-updated",
        thread_id: thread_id.to_owned(),
        provider_instance_id: thread.provider_instance_id().map(str::to_owned),
        occurred_at: now.to_owned(),
        payload,
        ..Domain::default()
    })
}
