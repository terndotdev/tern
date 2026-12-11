//! `orchestration.launchThread` in own mode, ported from `ws.ts` (the handler and its error
//! answer), `ThreadMessageIntake.launchThread` (claiming the first message's uploads),
//! `ThreadLaunchService` (`launch`, `prepareInBackground`) and `Orchestrator.ts`
//! (`threadCreateInitialMessage`, `dispatchPreparedRunRelease`).
//!
//! A launch commits `thread.create` with its first message, whose run waits in `preparing` with
//! a "Preparing workspace" item. The preparation then records the workspace on the thread
//! (`thread.metadata.update`, `<command id>:workspace`) and releases the run
//! (`prepared-run.release`, `<command id>:release`), which gets its checkpoint scope and starts
//! its turn. A launch the receipt already accepted answers again with `resumed`, and prepares a
//! run still waiting.
//!
//! A launch works in the project's own folder (`root`, on the branch it names or the one checked
//! out there), in a worktree another thread made (`existing_worktree`), or in a new worktree
//! (`worktree`), which the preparation makes through the bridge, with the project's setup script
//! after it (`workspace`). A launch into the No project works in a new folder of the thread's
//! own in this base dir's `scratch` (`scratch`). Tracked repositories can share a task folder
//! and branch. A first message's
//! composer context names the uploads it claims (`composer_context`). A launch that fails is
//! logged with the step and why.
//!
//! A launch that asks for a generated title queues `thread-title.generate`, as upstream does,
//! which `titles` runs.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::decide::{Event, Plan, Refusal};
use super::thread::{self, iso};
use super::{Answer, Threads, commit, insert_receipt, read_receipt, records};
use crate::assets::claims;
use crate::turns::intake::{self, Create, Message, WORKSPACE_PREPARATION_INPUT};
use tern_server_vcs::checkpoints::folders::TRACKED_FOLDERS_MAX;
use tern_server_wire::schema::js_trim;

/// The schema's literals.
const SOURCES: &[&str] = &["web", "mobile", "mcp", "provider", "server"];
const RUNTIME_MODES: &[&str] = &[
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];
const INTERACTION_MODES: &[&str] = &["default", "plan"];

/// Where a launched thread works (`OrchestrationV2ThreadLaunchWorkspaceStrategy`).
#[derive(Debug, Clone, PartialEq)]
pub enum Strategy {
    /// The project's own folder, on `branch` or the one checked out there.
    Root { branch: Option<String> },
    /// A worktree another thread made.
    ExistingWorktree {
        worktree_path: String,
        branch: Option<String>,
    },
    /// A new worktree from `base_ref`, on `branch` or a temporary one.
    Worktree {
        base_ref: String,
        branch: Option<String>,
        start_from_origin: Option<bool>,
        repositories: Option<Vec<String>>,
    },
}

impl Strategy {
    /// As the schema encodes it, which a preparing run keeps (`workspacePreparation`).
    pub fn encode(&self) -> Value {
        let mut object = Map::new();
        let branch_of = |object: &mut Map<String, Value>, branch: &Option<String>| {
            if let Some(branch) = branch {
                object.insert("branch".into(), json!(branch));
            }
        };
        match self {
            Self::Root { branch } => {
                object.insert("type".into(), json!("root"));
                branch_of(&mut object, branch);
            }
            Self::ExistingWorktree {
                worktree_path,
                branch,
            } => {
                object.insert("type".into(), json!("existing_worktree"));
                object.insert("worktreePath".into(), json!(worktree_path));
                branch_of(&mut object, branch);
            }
            Self::Worktree {
                base_ref,
                branch,
                start_from_origin,
                repositories,
            } => {
                object.insert("type".into(), json!("worktree"));
                object.insert("baseRef".into(), json!(base_ref));
                branch_of(&mut object, branch);
                if let Some(start) = start_from_origin {
                    object.insert("startFromOrigin".into(), json!(start));
                }
                if let Some(repositories) = repositories {
                    let entries: Vec<_> = repositories
                        .iter()
                        .map(|path| json!({ "path": path }))
                        .collect();
                    object.insert("repositories".into(), json!(entries));
                }
            }
        }
        Value::Object(object)
    }

    /// The branch it names.
    pub fn branch(&self) -> Option<&str> {
        match self {
            Self::Root { branch }
            | Self::ExistingWorktree { branch, .. }
            | Self::Worktree { branch, .. } => branch.as_deref(),
        }
    }
}

/// `GitRefName`: trimmed of ASCII whitespace, not blank.
fn ref_name(object: &Map<String, Value>, key: &str) -> Result<Option<String>, Undecoded> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => {
            let trimmed = text.trim_matches(|c: char| c.is_ascii_whitespace());
            if trimmed.is_empty() {
                Err(Undecoded::Invalid)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Some(_) => Err(Undecoded::Invalid),
    }
}

/// A launch own mode applies.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub command_id: String,
    pub project_id: String,
    /// The thread the launch makes or reuses. A launch that names none gets the one its receipt
    /// recorded, or a new one, before it is committed (`resolve_ids`).
    pub thread_id: String,
    /// `reuseExistingThread`: the launch claims an empty thread instead of creating one.
    pub reuse: bool,
    pub strategy: Strategy,
    pub create: Create,
    /// The first message; one that names no id gets one before it is committed.
    pub message: Option<Message>,
    /// `DispatchModeLimit` for an agent's first message to a thread it reuses: the launch's own
    /// modes.
    pub limit: Option<intake::Limit>,
}

impl Launch {
    /// Where the launch works, with the branch and worktree its thread starts with and the
    /// strategy its first message's run prepares, as `decode` sets them.
    fn set_strategy(&mut self, strategy: Strategy) {
        self.create.branch = strategy
            .branch()
            .map_or(Value::Null, |branch| json!(branch));
        self.create.worktree_path = match &strategy {
            Strategy::ExistingWorktree { worktree_path, .. } => json!(worktree_path),
            _ => Value::Null,
        };
        if let Some(message) = &mut self.message
            && message.prepare.is_some()
        {
            message.prepare = Some(strategy.encode());
        }
        self.strategy = strategy;
    }
}

/// Why a launch's input is not applied.
#[derive(Debug, PartialEq)]
pub enum Undecoded {
    /// The schema refuses it.
    Invalid,
    /// Own mode does not apply it yet.
    NotApplied {
        command_id: String,
        project_id: String,
        what: String,
    },
}

fn trimmed(object: &Map<String, Value>, key: &str) -> Option<String> {
    let text = js_trim(object.get(key)?.as_str()?);
    (!text.is_empty()).then(|| text.to_owned())
}

fn literal(object: &Map<String, Value>, key: &str, allowed: &[&str]) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| allowed.contains(value))
        .map(str::to_owned)
}

fn optional_bool(object: &Map<String, Value>, key: &str) -> Result<Option<bool>, Undecoded> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(Undecoded::Invalid),
    }
}

/// `OrchestrationV2ThreadLaunchWorkspaceStrategy`: `Err(None)` when the schema refuses it, else
/// what own mode does not apply.
pub fn decode_strategy(strategy: &Map<String, Value>) -> Result<Strategy, Option<String>> {
    let invalid = |_: Undecoded| None;
    Ok(match strategy.get("type").and_then(Value::as_str) {
        Some("root") => Strategy::Root {
            branch: ref_name(strategy, "branch").map_err(invalid)?,
        },
        Some("existing_worktree") => Strategy::ExistingWorktree {
            worktree_path: trimmed(strategy, "worktreePath").ok_or(None)?,
            branch: ref_name(strategy, "branch").map_err(invalid)?,
        },
        Some("worktree") => {
            let base_ref = ref_name(strategy, "baseRef")
                .map_err(invalid)?
                .ok_or(None)?;
            let start_from_origin = optional_bool(strategy, "startFromOrigin").map_err(invalid)?;
            let repositories = match strategy.get("repositories") {
                Some(repositories) => {
                    let entries = repositories
                        .as_array()
                        .filter(|list| list.len() <= TRACKED_FOLDERS_MAX)
                        .ok_or(None)?;
                    Some(
                        entries
                            .iter()
                            .map(|entry| trimmed(entry.as_object()?, "path"))
                            .collect::<Option<Vec<_>>>()
                            .ok_or(None)?,
                    )
                }
                None => None,
            };
            Strategy::Worktree {
                base_ref,
                branch: ref_name(strategy, "branch").map_err(invalid)?,
                start_from_origin,
                repositories,
            }
        }
        _ => return Err(None),
    })
}

/// Who launches: a client of the RPC socket (`ws.ts`, created by the user) or an agent through
/// its tools (`ThreadLaunchInput` as the thread tools build it).
#[derive(Clone, Copy, PartialEq)]
enum Caller {
    Client,
    Agent,
}

/// `OrchestrationV2ThreadLaunchInput`, as `ws.ts` passes it on: created by the user.
pub fn decode(input: &Value) -> Result<Launch, Undecoded> {
    decode_as(input, Caller::Client)
}

/// `ThreadLaunchInput` as the thread tools send it (`t3_thread_launch`): created by the agent,
/// with the fields only the server's own callers set.
pub fn decode_agent(input: &Value) -> Result<Launch, Undecoded> {
    decode_as(input, Caller::Agent)
}

/// The fields an agent's launch may send.
const AGENT_FIELDS: &[&str] = &[
    "commandId",
    "threadId",
    "reuseExistingThread",
    "projectId",
    "title",
    "generateTitle",
    "titleRenamed",
    "modelSelection",
    "runtimeMode",
    "interactionMode",
    "toolOverrides",
    "workspaceStrategy",
    "initialMessage",
    "createdBy",
    "creationSource",
    "delegatedFrom",
];

fn decode_as(input: &Value, caller: Caller) -> Result<Launch, Undecoded> {
    let object = input.as_object().ok_or(Undecoded::Invalid)?;
    let command_id = trimmed(object, "commandId").ok_or(Undecoded::Invalid)?;
    let project_id = trimmed(object, "projectId").ok_or(Undecoded::Invalid)?;
    let not_applied = |what: &str| Undecoded::NotApplied {
        command_id: command_id.clone(),
        project_id: project_id.clone(),
        what: what.to_owned(),
    };
    if caller == Caller::Agent {
        // A link's origin and a workflow run come only with linked environments and workflows,
        // which own mode does not have; `delegatedFrom` is kept only beside a link's origin.
        if let Some(key) = object
            .keys()
            .find(|key| !AGENT_FIELDS.contains(&key.as_str()))
        {
            return Err(not_applied(&format!("`{key}` of a thread launch")));
        }
    }
    let creation_source = match (caller, object.get("creationSource")) {
        (Caller::Client, None) => "web".to_owned(),
        _ => literal(object, "creationSource", SOURCES).ok_or(Undecoded::Invalid)?,
    };
    let created_by = match caller {
        Caller::Client => "user".to_owned(),
        Caller::Agent => {
            literal(object, "createdBy", &["user", "agent", "system"]).ok_or(Undecoded::Invalid)?
        }
    };
    let thread_id = match object.get("threadId") {
        None => None,
        Some(_) => Some(trimmed(object, "threadId").ok_or(Undecoded::Invalid)?),
    };
    let reuse = optional_bool(object, "reuseExistingThread")?;
    let title = trimmed(object, "title").ok_or(Undecoded::Invalid)?;
    let generate_title = optional_bool(object, "generateTitle")?;
    let title_renamed = match caller {
        Caller::Client => None,
        Caller::Agent => optional_bool(object, "titleRenamed")?,
    };
    let tool_overrides = match (caller, object.get("toolOverrides")) {
        (Caller::Agent, Some(Value::Object(overrides))) => Some(Value::Object(overrides.clone())),
        (Caller::Agent, Some(_)) => return Err(Undecoded::Invalid),
        _ => None,
    };
    let model_selection = match intake::model_selection(object.get("modelSelection")) {
        Ok(selection) => selection,
        Err(None) => return Err(Undecoded::Invalid),
        Err(Some(what)) => return Err(not_applied(&what)),
    };
    let runtime_mode = literal(object, "runtimeMode", RUNTIME_MODES).ok_or(Undecoded::Invalid)?;
    let interaction_mode =
        literal(object, "interactionMode", INTERACTION_MODES).ok_or(Undecoded::Invalid)?;
    let strategy = object
        .get("workspaceStrategy")
        .and_then(Value::as_object)
        .ok_or(Undecoded::Invalid)?;
    let strategy = match decode_strategy(strategy) {
        Ok(strategy) => strategy,
        Err(None) => return Err(Undecoded::Invalid),
        Err(Some(what)) => return Err(not_applied(&what)),
    };
    let message = match object.get("initialMessage") {
        None => None,
        Some(Value::Object(message)) => {
            let Some(Value::String(text)) = message.get("text") else {
                return Err(Undecoded::Invalid);
            };
            let Some(Value::Array(sent)) = message.get("attachments") else {
                return Err(Undecoded::Invalid);
            };
            let mut attachments = Vec::with_capacity(sent.len());
            for attachment in sent {
                match crate::legacy::attachment(attachment) {
                    crate::legacy::Decoded::Value(value) => attachments.push(value),
                    crate::legacy::Decoded::Refused => return Err(Undecoded::Invalid),
                    crate::legacy::Decoded::Unported => {
                        return Err(not_applied("an attachment with a capture source (PR 13)"));
                    }
                }
            }
            let context = match message.get("context") {
                None => None,
                Some(context) => match crate::composer_context::decode(context) {
                    Ok(context) => Some(context),
                    Err(None) => return Err(Undecoded::Invalid),
                    Err(Some(what)) => return Err(not_applied(&what)),
                },
            };
            if message.contains_key("outputSchema") {
                return Err(not_applied(
                    "a first message that asks for a result (`t3_submit_output` is not ported)",
                ));
            }
            if caller == Caller::Agent
                && let Some(key) = message.keys().find(|key| {
                    !matches!(
                        key.as_str(),
                        "messageId" | "senderThreadId" | "text" | "attachments"
                    )
                })
            {
                return Err(not_applied(&format!("`{key}` of a launch's first message")));
            }
            let message_id = match message.get("messageId") {
                None => None,
                Some(_) => Some(trimmed(message, "messageId").ok_or(Undecoded::Invalid)?),
            };
            let sender_thread_id = match message.get("senderThreadId") {
                None => None,
                Some(_) => Some(trimmed(message, "senderThreadId").ok_or(Undecoded::Invalid)?),
            };
            Some(Message {
                // A launch that names no id gets one before it is committed.
                message_id: message_id.unwrap_or_default(),
                text: text.clone(),
                attachments,
                created_by: created_by.clone(),
                creation_source: creation_source.clone(),
                prepare: Some(strategy.encode()),
                title_seed: (generate_title == Some(true)).then(|| title.clone()),
                queue: false,
                delivery_intent: None,
                notification: None,
                delegated_completion: None,
                restart_continuation_of: None,
                manual_continuation_of: None,
                usage_limit_continuation_of: None,
                usage_limit_recovery_request_id: None,
                switch: None,
                fork: None,
                import: None,
                fresh_context: false,
                scheduled_task_id: None,
                explicit_queue: false,
                steer: None,
                sender_thread_id,
                explicit_steer: None,
                context,
                limit: None,
            })
        }
        Some(_) => return Err(Undecoded::Invalid),
    };
    // `launchBranch` and the worktree a launch starts in; a root launch without a branch takes
    // the one checked out, read when it commits.
    let (branch, worktree_path) = match &strategy {
        Strategy::ExistingWorktree { worktree_path, .. } => (
            strategy.branch().map(|branch| json!(branch)),
            json!(worktree_path),
        ),
        _ => (strategy.branch().map(|branch| json!(branch)), Value::Null),
    };
    let limit = (created_by == "agent").then(|| intake::Limit {
        runtime_mode: runtime_mode.clone(),
        interaction_mode: interaction_mode.clone(),
    });
    Ok(Launch {
        command_id,
        project_id: project_id.clone(),
        thread_id: thread_id.unwrap_or_default(),
        reuse: reuse == Some(true),
        strategy,
        create: Create {
            project_id,
            title,
            title_renamed,
            model_selection,
            runtime_mode,
            interaction_mode,
            branch: branch.unwrap_or(Value::Null),
            worktree_path,
            created_by,
            creation_source,
            tool_overrides,
        },
        message,
        limit,
    })
}

/// A failed step, as `ThreadLaunchError` names it.
#[derive(Debug)]
pub(super) struct Failure {
    pub(super) operation: &'static str,
    pub(super) cause: Value,
}

impl Failure {
    pub(super) fn new(operation: &'static str, cause: impl Into<Value>) -> Self {
        Self {
            operation,
            cause: cause.into(),
        }
    }

    fn not_applied(operation: &'static str, what: &str) -> Self {
        Self::new(operation, format!("tern-server does not apply {what} yet."))
    }
}

/// Logs a launch that failed during `operation`, with why, which the answer carries only in its
/// cause.
fn log_failure(command_id: &str, operation: &str, cause: &Value) {
    let reason = match cause {
        Value::String(reason) => reason.clone(),
        _ => match cause.get("message").and_then(Value::as_str) {
            Some(message) => message.to_owned(),
            None => cause.to_string(),
        },
    };
    tracing::warn!(
        command = command_id,
        step = operation,
        reason,
        "a thread launch failed"
    );
}

/// `OrchestrationV2ThreadLaunchError` for a failed step.
fn launch_error(launch: &Launch, failure: Failure) -> Value {
    log_failure(&launch.command_id, failure.operation, &failure.cause);
    let mut cause = json!({
        "name": "ThreadLaunchError",
        "message": format!(
            "Thread launch {} failed during {}.",
            launch.command_id, failure.operation
        ),
    });
    cause["cause"] = failure.cause;
    json!({
        "_tag": "OrchestrationV2ThreadLaunchError",
        "commandId": launch.command_id,
        "projectId": launch.project_id,
        "message": "Failed to launch thread",
        "cause": cause,
    })
}

/// What the launch's commit left.
struct Launched {
    sequence: i64,
    /// The receipt existed already.
    replayed: bool,
    /// The first message's run, when it still waits on its workspace.
    preparing_run: Option<String>,
    /// Whether the launch is prepared: its run is waiting, or it is a first launch without a
    /// message, whose workspace is still recorded.
    prepare: bool,
}

/// The project's folder, unless it is gone.
pub fn project_root(
    transaction: &Transaction<'_>,
    project_id: &str,
) -> rusqlite::Result<Option<String>> {
    transaction
        .prepare_cached(
            "SELECT workspace_root FROM projection_projects \
             WHERE project_id = ?1 AND deleted_at IS NULL",
        )?
        .query_row([project_id], |row| row.get(0))
        .optional()
}

/// Whether `root` is this base dir's `scratchFolderRoot`, the folder of the No project's
/// threads.
pub fn is_scratch_root(state_dir: &Path, root: &str) -> bool {
    let Some(scratch) = super::scratch::scratch_root(state_dir) else {
        return false;
    };
    let resolve = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    resolve(Path::new(root)) == resolve(&scratch)
}

/// The run a command created, and whether it still waits on its workspace.
fn command_run(
    transaction: &Transaction<'_>,
    command_id: &str,
) -> rusqlite::Result<Option<(String, bool)>> {
    let run: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.id') FROM orchestration_events \
             WHERE command_id = ?1 AND event_type = 'run.created' ORDER BY sequence LIMIT 1",
        )?
        .query_row([command_id], |row| row.get(0))
        .optional()?;
    let Some(run) = run else {
        return Ok(None);
    };
    let preparing = transaction
        .prepare_cached(
            "SELECT 1 FROM orchestration_v2_projection_runs WHERE run_id = ?1 \
             AND status = 'preparing'",
        )?
        .exists([&run])?;
    Ok(Some((run, preparing)))
}

/// `validateReusableThread`: only an empty active thread of the launch's project can change
/// workspace during a launch.
fn reusable(
    transaction: &Transaction<'_>,
    thread_id: &str,
    project_id: &str,
) -> rusqlite::Result<Result<(), Failure>> {
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(Err(Failure::new(
            "update-thread",
            json!({
                "name": "ProjectionStoreThreadNotFoundError",
                "message": format!("Thread {thread_id} was not found."),
            }),
        )));
    };
    let used: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_messages WHERE thread_id = ?1) \
             OR EXISTS (SELECT 1 FROM orchestration_v2_projection_runs WHERE thread_id = ?1)",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    if thread.text("projectId") != Some(project_id) || thread.archived() || thread.deleted() || used
    {
        return Ok(Err(Failure::new(
            "update-thread",
            "Only an empty active thread in the target project can change workspace during launch.",
        )));
    }
    Ok(Ok(()))
}

/// `thread.metadata.update` with `expectedEmpty`: a launch claims a thread it reuses.
fn claim_empty(
    transaction: &Transaction<'_>,
    thread_id: &str,
    now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let mut thread = match thread::read(transaction, thread_id)? {
        None => return Ok(Err(Refusal::Missing)),
        Some(Err(_)) => {
            return Ok(Err(Refusal::NotApplied(
                "a thread whose stored payload Rust cannot write back exactly".to_owned(),
            )));
        }
        Some(Ok(thread)) => thread,
    };
    if thread.deleted() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} is deleted."
        ))));
    }
    let used: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_messages WHERE thread_id = ?1) \
             OR EXISTS (SELECT 1 FROM orchestration_v2_projection_runs WHERE thread_id = ?1)",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    if used {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} is no longer empty."
        ))));
    }
    let now = iso(now);
    thread.set("updatedAt", json!(now));
    let Ok(payload) = thread.encode() else {
        return Ok(Err(Refusal::NotApplied(
            "a thread Rust cannot write exactly".to_owned(),
        )));
    };
    Ok(Ok(Plan {
        events: vec![Event {
            kind: "thread.metadata-updated",
            thread_id: thread_id.to_owned(),
            provider_instance_id: thread.provider_instance_id().map(str::to_owned),
            occurred_at: now,
            thread: Some(payload.clone()),
            payload,
            ..Event::default()
        }],
        ..Plan::default()
    }))
}

/// Commits an internal command (a launch's preparation, a title's completion) as upstream's
/// services dispatch it: a receipt already there answers for it; a decision upstream refuses
/// leaves a rejected receipt. `Err` carries why it was not committed.
pub(crate) fn commit_internal(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    command_type: &str,
    plan: Result<Plan, Refusal>,
) -> rusqlite::Result<Result<i64, String>> {
    if let Some(receipt) = read_receipt(transaction, command_id)? {
        return Ok(match receipt.status.as_str() {
            "accepted" => Ok(receipt.result_sequence),
            _ => Err(receipt.error.unwrap_or_default()),
        });
    }
    let now = iso(Timestamp::now().as_millisecond());
    let message = match plan {
        Ok(plan) if plan.events.is_empty() && plan.effects.is_empty() => {
            let sequence = records::latest_sequence(transaction, thread_id)?;
            insert_receipt(
                transaction,
                command_id,
                thread_id,
                command_type,
                &now,
                sequence,
                None,
            )?;
            return Ok(Ok(sequence));
        }
        Ok(plan) => {
            let committed = commit(transaction, command_id, thread_id, command_type, &plan)?;
            return Ok(Ok(committed.sequence));
        }
        Err(Refusal::NotApplied(what)) => return Ok(Err(what)),
        Err(Refusal::Missing) => {
            format!("No orchestration projection exists for thread {thread_id}.")
        }
        Err(Refusal::Dispatch(cause)) => cause,
        Err(Refusal::Failed { message, .. } | Refusal::Caused { message, .. }) => message,
    };
    let sequence = records::latest_sequence(transaction, thread_id)?;
    insert_receipt(
        transaction,
        command_id,
        thread_id,
        command_type,
        &now,
        sequence,
        Some(&message),
    )?;
    Ok(Err(message))
}

/// `launchBranch` for a root launch: the branch checked out in the project's folder
/// (`GitWorkflowService.currentBranch`), or none outside Git, on a detached head, or when Git
/// fails.
pub(super) fn current_branch(root: &str) -> Option<String> {
    if !intake::in_repository(root) {
        return None;
    }
    let output = std::process::Command::new("git")
        .args(["-C", root, "symbolic-ref", "--quiet", "HEAD"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let branch = text
        .trim_matches(|c: char| c.is_ascii_whitespace())
        .strip_prefix("refs/heads/")
        .unwrap_or(text.trim_matches(|c: char| c.is_ascii_whitespace()));
    (!branch.is_empty()).then(|| branch.to_owned())
}

pub(super) fn record(
    transaction: &Transaction<'_>,
    sql: &str,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stored: Option<String> = transaction
        .prepare_cached(sql)?
        .query_row([id], |row| row.get(0))
        .optional()?;
    Ok(stored.and_then(|stored| serde_json::from_str(&stored).ok()))
}

/// `dispatchPreparedRunRelease`: the run's checkpoint scope, its preparation item completed, the
/// run starting, and the effect that starts its turn.
pub(super) fn release(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let not_waiting = || {
        Ok(Err(Refusal::Dispatch(format!(
            "Run {run_id} is not awaiting workspace preparation."
        ))))
    };
    let Some(run) = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE run_id = ?1",
        run_id,
    )?
    else {
        return not_waiting();
    };
    let text = |record: &Map<String, Value>, key: &str| {
        record
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let node = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes WHERE node_id = ?1",
        &text(&run, "rootNodeId"),
    )?;
    let provider_thread = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE provider_thread_id = ?1",
        &text(&run, "providerThreadId"),
    )?;
    let item: Option<Map<String, Value>> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE run_id = ?1 AND type = 'command_execution' \
               AND json_extract(payload_json, '$.input') = ?2",
        )?
        .query_row(
            rusqlite::params![run_id, WORKSPACE_PREPARATION_INPUT],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .and_then(|stored| serde_json::from_str(&stored).ok());
    let attempt = transaction
        .prepare_cached(
            "SELECT 1 FROM orchestration_v2_projection_run_attempts WHERE attempt_id = ?1",
        )?
        .exists([text(&run, "activeAttemptId")])?;
    let (Some(mut node), Some(_), Some(mut item), true) = (node, provider_thread, item, attempt)
    else {
        return not_waiting();
    };
    if run.get("status").and_then(Value::as_str) != Some("preparing") {
        return not_waiting();
    }
    let thread = match thread::read(transaction, thread_id)? {
        Some(Ok(thread)) => thread,
        None => return Ok(Err(Refusal::Missing)),
        Some(Err(_)) => {
            return Ok(Err(Refusal::NotApplied(
                "a thread whose stored payload Rust cannot write back exactly".to_owned(),
            )));
        }
    };
    let Some(cwd) = intake::workspace(transaction, &thread)? else {
        return Ok(Err(Refusal::Dispatch(
            "The thread's project is gone.".to_owned(),
        )));
    };
    let now = iso(Timestamp::now().as_millisecond());
    let instance = run
        .get("providerInstanceId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let node_id = text(&node, "id");
    let scoped = |kind: &'static str, payload: Map<String, Value>| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.to_owned()),
        node_id: Some(node_id.clone()),
        provider_instance_id: instance.clone(),
        occurred_at: now.clone(),
        payload,
        ..Event::default()
    };
    let scope_id = crate::turns::ids::root_scope(thread_id);
    let scope = crate::turns::schemas::ordered(&[
        ("id", json!(scope_id)),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(node_id)),
        ("parentScopeId", Value::Null),
        ("providerThreadId", json!(text(&run, "providerThreadId"))),
        ("kind", json!("root_run")),
        ("ordinalWithinParent", json!(0)),
        ("advancesAppRunCount", json!(true)),
        ("cwd", json!(cwd)),
        ("createdAt", json!(now)),
    ]);
    node.insert("checkpointScopeId".into(), json!(scope_id));
    item.insert("status".into(), json!("completed"));
    item.insert("title".into(), json!("Workspace ready"));
    item.insert("output".into(), json!("Workspace preparation completed."));
    item.insert("exitCode".into(), json!(0));
    item.insert("completedAt".into(), json!(now));
    item.insert("updatedAt".into(), json!(now));
    let mut started = run.clone();
    started.insert("status".into(), json!("starting"));
    Ok(Ok(Plan {
        events: vec![
            scoped("checkpoint-scope.created", scope),
            scoped("node.updated", node),
            scoped("turn-item.updated", item),
            scoped("run.updated", started),
        ],
        effects: vec![super::decide::Effect {
            id: format!("effect:{command_id}:provider-turn.start:{run_id}"),
            request: json!({ "type": "provider-turn.start", "runId": run_id }),
        }],
        ..Plan::default()
    }))
}

/// The launches whose preparation is scheduled (`reservePreparation`).
#[derive(Default)]
pub struct Preparations(Mutex<HashSet<String>>);

impl Preparations {
    pub(super) fn reserve(&self, command_id: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(command_id.to_owned())
    }

    pub(super) fn release(&self, command_id: &str) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(command_id);
    }
}

impl Threads {
    /// `orchestration.launchThread`: `{ threadId, projection, resumed, sequence }`, or the error
    /// upstream answers.
    pub async fn launch(self: &Arc<Self>, input: &Value) -> Answer {
        match decode(input) {
            Ok(launch) => self.launch_decoded(launch, true).await,
            Err(undecoded) => undecoded_answer(undecoded, "orchestration.launchThread"),
        }
    }

    /// `ThreadMessageIntake.launchThread` for an agent's launch (`t3_thread_launch`), which its
    /// handler checks the worktree's base for first (`threads.checkWorktreeBase`).
    pub async fn launch_agent(self: &Arc<Self>, input: &Value) -> Answer {
        match decode_agent(input) {
            Ok(launch) => self.launch_decoded(launch, false).await,
            Err(undecoded) => undecoded_answer(undecoded, "thread launch"),
        }
    }

    /// `checkWorktreeBase({ projectId, workspaceStrategy })` alone, as an agent's launch asks it
    /// before launching: `null`, or the error that refuses the base or the branch, as upstream's
    /// check fails with it.
    pub async fn check_launch_base(self: &Arc<Self>, input: &Value) -> Answer {
        let invalid =
            || Answer::Defect("The worktree check payload does not match its schema.".to_owned());
        let Some(object) = input.as_object() else {
            return invalid();
        };
        let Some(project_id) = trimmed(object, "projectId") else {
            return invalid();
        };
        let Some(strategy) = object.get("workspaceStrategy").and_then(Value::as_object) else {
            return invalid();
        };
        let strategy = match decode_strategy(strategy) {
            Ok(strategy) => strategy,
            Err(None) => return invalid(),
            // A strategy own mode does not apply is refused by the launch that follows.
            Err(Some(_)) => return Answer::Exit(Ok(Value::Null)),
        };
        match self.check_base(&project_id, &strategy, None).await {
            Ok(()) => Answer::Exit(Ok(Value::Null)),
            Err(answer) => answer,
        }
    }

    /// A decoded launch, as `ThreadLaunchService.launch` runs it for the server's own callers
    /// too (a scheduled task's run). `check_base` runs `checkWorktreeBase` first, as `ws.ts`
    /// does.
    pub async fn launch_decoded(self: &Arc<Self>, mut launch: Launch, check_base: bool) -> Answer {
        // Scratch has no Git repository: a worktree launch into the No project works in its
        // root, which the launch turns into a folder of the thread's own below.
        let scratch = self.scratch_project_root(&launch.project_id).await;
        if scratch.is_some() && matches!(launch.strategy, Strategy::Worktree { .. }) {
            launch.set_strategy(Strategy::Root { branch: None });
        }
        // `checkWorktreeBase`: a new worktree's base and branch are checked before anything is
        // written, unless the launch was accepted already.
        if check_base && let Err(answer) = self.check_worktree_base(&launch).await {
            return answer;
        }
        // `ThreadMessageIntake.launchThread`: uploads are claimed for the thread the launch names.
        let pending_uploads = launch.message.as_ref().is_some_and(|message| {
            message.attachments.iter().any(|attachment| {
                crate::assets::names::is_pending(
                    attachment
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                )
            })
        });
        if pending_uploads && launch.thread_id.is_empty() {
            let error = json!({
                "name": "AttachmentClaimError",
                "message": "Uploaded attachments need a thread id at launch.",
            });
            return Answer::Exit(Err(json!({
                "_tag": "OrchestrationV2ThreadLaunchError",
                "commandId": launch.command_id,
                "projectId": launch.project_id,
                "message": error["message"],
                "cause": error,
            })));
        }
        // The thread and message ids a launch names none of: those its receipt recorded, or new.
        let this = self.clone();
        let blocking = launch.clone();
        let resolved = tokio::task::spawn_blocking(move || this.resolve_ids(&blocking))
            .await
            .unwrap_or_else(|error| {
                Ok(Err(Failure::new(
                    "create-thread",
                    format!("the launch's task ended: {error}"),
                )))
            });
        match resolved {
            Ok(Ok((thread_id, message_id))) => {
                launch.thread_id = thread_id;
                if let (Some(message), Some(id)) = (&mut launch.message, message_id) {
                    message.message_id = id;
                }
            }
            Ok(Err(failure)) => return Answer::Exit(Err(launch_error(&launch, failure))),
            Err(error) => {
                return Answer::Exit(Err(launch_error(
                    &launch,
                    Failure::new("read-receipt", error.to_string()),
                )));
            }
        }
        if let Some(root) = scratch
            && matches!(launch.strategy, Strategy::Root { .. })
        {
            let this = self.clone();
            let blocking = launch.clone();
            let folder = tokio::task::spawn_blocking(move || this.scratch_folder(&blocking, &root))
                .await
                .unwrap_or_else(|error| Err(format!("the launch's task ended: {error}")));
            match folder {
                Ok(Some(worktree_path)) => launch.set_strategy(Strategy::ExistingWorktree {
                    worktree_path,
                    branch: None,
                }),
                Ok(None) => {}
                Err(error) => {
                    return Answer::Exit(Err(launch_error(
                        &launch,
                        Failure::new("provision-worktree", error),
                    )));
                }
            }
        }
        let mut claimed_paths = Vec::new();
        if let Some(message) = &mut launch.message
            && !message.attachments.is_empty()
        {
            match claims::claim(&self.assets, &launch.thread_id, &message.attachments).await {
                Ok(claimed) => {
                    if let Some(context) = &mut message.context {
                        crate::composer_context::remap_attachments(
                            context,
                            &message.attachments,
                            &claimed.attachments,
                        );
                    }
                    message.attachments = claimed.attachments;
                    claimed_paths = claimed.paths;
                }
                Err(error) => {
                    let error = error.to_json();
                    return Answer::Exit(Err(json!({
                        "_tag": "OrchestrationV2ThreadLaunchError",
                        "commandId": launch.command_id,
                        "projectId": launch.project_id,
                        "message": error["message"],
                        "cause": error,
                    })));
                }
            }
        }
        let this = self.clone();
        let blocking = launch.clone();
        let committed = tokio::task::spawn_blocking(move || this.commit_launch(&blocking))
            .await
            .unwrap_or_else(|error| {
                Ok(Err(Failure::new(
                    "create-thread",
                    format!("the launch's task ended: {error}"),
                )))
            });
        let committed = match committed {
            Ok(committed) => committed,
            Err(error) => Err(Failure::new("create-thread", error.to_string())),
        };
        if !claimed_paths.is_empty() {
            match &committed {
                Ok(_) => {
                    let stored = self.stored_attachments(&launch.command_id);
                    claims::release_unused(&self.assets, &claimed_paths, &stored);
                }
                Err(_) => claims::release(&claimed_paths),
            }
        }
        let launched = match committed {
            Ok(launched) => launched,
            Err(failure) => return Answer::Exit(Err(launch_error(&launch, failure))),
        };
        let projection = match crate::reads::wire_projection(&self.db, &launch.thread_id) {
            Ok(projection) => projection,
            Err(error) => {
                return Answer::Exit(Err(launch_error(
                    &launch,
                    Failure::new("create-thread", error),
                )));
            }
        };
        if launched.prepare && self.preparations.reserve(&launch.command_id) {
            self.prepare_later(&launch, launched.preparing_run);
        }
        self.run_effects_later(&launch.thread_id);
        let mut answer = Map::new();
        answer.insert("threadId".into(), json!(launch.thread_id));
        answer.insert("projection".into(), projection);
        answer.insert("resumed".into(), json!(launched.replayed));
        if launch.message.is_some() {
            answer.insert("sequence".into(), json!(launched.sequence));
        }
        Answer::Exit(Ok(Value::Object(answer)))
    }

    /// The project's folder when it is the No project's, this base dir's `scratch`.
    async fn scratch_project_root(&self, project_id: &str) -> Option<String> {
        let db = self.db.clone();
        let state_dir = self.state_dir.clone();
        let project_id = project_id.to_owned();
        tokio::task::spawn_blocking(move || {
            db.read(|transaction| project_root(transaction, &project_id))
                .ok()
                .flatten()
                .filter(|root| is_scratch_root(&state_dir, root))
        })
        .await
        .ok()
        .flatten()
    }

    /// `folderForThread` for a root launch into the No project: a new folder of the thread's own
    /// directly in `root`, or, for a launch its receipt accepted already, the folder its thread
    /// recorded then.
    fn scratch_folder(&self, launch: &Launch, root: &str) -> Result<Option<String>, String> {
        let recorded: Option<Option<String>> = self
            .db
            .read(|transaction| {
                let Some(receipt) = read_receipt(transaction, &launch.command_id)? else {
                    return Ok(None);
                };
                if receipt.status != "accepted" {
                    return Ok(Some(None));
                }
                let thread = thread::read(transaction, &receipt.thread_id)?;
                Ok(Some(thread.and_then(Result::ok).and_then(|thread| {
                    thread.text("worktreePath").map(str::to_owned)
                })))
            })
            .map_err(|error: rusqlite::Error| error.to_string())?;
        if let Some(recorded) = recorded {
            return Ok(recorded);
        }
        let text = launch
            .message
            .as_ref()
            .map_or(launch.create.title.as_str(), |message| {
                message.text.as_str()
            });
        let folder = super::scratch::folder_for_thread(Path::new(root), &launch.thread_id, text)
            .map_err(|error| error.to_string())?;
        Ok(Some(folder.to_string_lossy().into_owned()))
    }

    /// The launch's thread id and the id its message gets: the ones it names, the thread a
    /// receipt recorded for a launch that names none (a retry has no client id, and a new id
    /// would collide with the receipt), or new ones.
    fn resolve_ids(
        &self,
        launch: &Launch,
    ) -> rusqlite::Result<Result<(String, Option<String>), Failure>> {
        self.db.read(|transaction| {
            if project_root(transaction, &launch.project_id)?.is_none() {
                return Ok(Err(Failure::new("resolve-project", "Project not found.")));
            }
            if launch.reuse && launch.thread_id.is_empty() {
                return Ok(Err(Failure::new(
                    "update-thread",
                    "Reusing an existing thread requires a thread id.",
                )));
            }
            let mut thread_id = launch.thread_id.clone();
            if thread_id.is_empty() {
                let receipt = read_receipt(transaction, &launch.command_id)?.filter(|receipt| {
                    receipt.status == "accepted" && receipt.command_type == "thread.create"
                });
                thread_id = match receipt {
                    Some(receipt) => {
                        let Some(Ok(thread)) = thread::read(transaction, &receipt.thread_id)?
                        else {
                            return Ok(Err(Failure::new("create-thread", "Thread not found.")));
                        };
                        if thread.text("projectId") != Some(launch.project_id.as_str()) {
                            return Ok(Err(Failure::new(
                                "resolve-project",
                                "Project identity changed.",
                            )));
                        }
                        receipt.thread_id
                    }
                    None => crate::turns::ids::allocate_thread(&launch.project_id),
                };
            }
            let message_id = launch
                .message
                .as_ref()
                .filter(|message| message.message_id.is_empty())
                .map(|_| crate::turns::ids::allocate_message(&thread_id, 1));
            Ok(Ok((thread_id, message_id)))
        })
    }

    /// The launch's claim on its thread (`thread.create` with its first message, or
    /// `thread.metadata.update` on a thread it reuses), then a first message the claim did not
    /// carry (`<command id>:initial-message`), in one transaction.
    fn commit_launch(&self, launch: &Launch) -> rusqlite::Result<Result<Launched, Failure>> {
        self.db.write(|transaction| {
            let Some(root) = project_root(transaction, &launch.project_id)? else {
                return Ok(Err(Failure::new("resolve-project", "Project not found.")));
            };
            let receipt = read_receipt(transaction, &launch.command_id)?;
            let claim = match receipt {
                Some(receipt) if receipt.status != "accepted" => {
                    return Ok(Err(Failure::new(
                        if launch.reuse { "update-thread" } else { "create-thread" },
                        json!({
                            "name": "OrchestratorCommandPreviouslyRejectedError",
                            "message": format!(
                                "Command {} was previously rejected: {}",
                                launch.command_id,
                                receipt.error.unwrap_or_else(|| "Previously rejected.".to_owned())
                            ),
                        }),
                    )));
                }
                Some(receipt) => Claim {
                    sequence: receipt.result_sequence,
                    replayed: true,
                },
                None => {
                    // A new No project launch works in a folder of its own, which
                    // `scratch_folder` made; without one it would share the folder of them all.
                    if is_scratch_root(&self.state_dir, &root)
                        && matches!(launch.strategy, Strategy::Root { .. })
                    {
                        return Ok(Err(Failure::not_applied(
                            "create-thread",
                            "a launch into the No project's own folder",
                        )));
                    }
                    if launch.reuse
                        && let Err(failure) =
                            reusable(transaction, &launch.thread_id, &launch.project_id)?
                    {
                        return Ok(Err(failure));
                    }
                    match self.claim(transaction, launch, &root)? {
                        Ok(claim) => claim,
                        Err(failure) => return Ok(Err(failure)),
                    }
                }
            };
            let thread_matches = thread::read(transaction, &launch.thread_id)?
                .and_then(Result::ok)
                .is_some_and(|thread| thread.text("projectId") == Some(launch.project_id.as_str()));
            if !thread_matches {
                return Ok(Err(Failure::new("resolve-project", "Project identity changed.")));
            }
            let Some(message) = &launch.message else {
                return Ok(Ok(Launched {
                    sequence: claim.sequence,
                    replayed: claim.replayed,
                    preparing_run: None,
                    prepare: !claim.replayed,
                }));
            };
            // A new thread's claim carries its first message; a reused thread, or a replayed claim
            // that carried none, takes it in a command of its own.
            if let Some((run, preparing)) = command_run(transaction, &launch.command_id)? {
                return Ok(Ok(Launched {
                    sequence: claim.sequence,
                    replayed: claim.replayed,
                    preparing_run: preparing.then_some(run),
                    prepare: preparing,
                }));
            }
            let message_command = format!("{}:initial-message", launch.command_id);
            let (sequence, replayed) = match read_receipt(transaction, &message_command)? {
                Some(receipt) if receipt.status == "accepted" => (receipt.result_sequence, true),
                Some(receipt) => {
                    return Ok(Err(Failure::new(
                        "dispatch-message",
                        json!({
                            "name": "OrchestratorCommandPreviouslyRejectedError",
                            "message": format!(
                                "Command {message_command} was previously rejected: {}",
                                receipt.error.unwrap_or_else(|| "Previously rejected.".to_owned())
                            ),
                        }),
                    )));
                }
                None => {
                    // An agent's launch can land on a thread a concurrent launch made with broader
                    // modes; the message is refused under the thread's lock.
                    if let Some(limit) = &launch.limit
                        && let Some(Ok(thread)) = thread::read(transaction, &launch.thread_id)?
                        && let Some(refusal) = limit.refusal(
                            &launch.thread_id,
                            thread.text("runtimeMode").unwrap_or_default(),
                            thread.text("interactionMode").unwrap_or_default(),
                        )
                    {
                        let Refusal::Caused { message, .. } = refusal else {
                            unreachable!("a limit refuses with its error");
                        };
                        return Ok(Err(Failure::new(
                            "dispatch-message",
                            json!({ "name": "OrchestratorThreadAboveModeLimitError", "message": message }),
                        )));
                    }
                    let mut message = message.clone();
                    message.limit = launch.limit.clone();
                    let now = Timestamp::now().as_millisecond();
                    let decided = intake::message(
                        transaction,
                        &launch.thread_id,
                        &message_command,
                        &message,
                        self.turns.as_ref(),
                        now,
                    )?;
                    match commit_internal(
                        transaction,
                        &message_command,
                        &launch.thread_id,
                        "message.dispatch",
                        decided,
                    )? {
                        Ok(sequence) => (sequence, false),
                        Err(cause) => return Ok(Err(Failure::new("dispatch-message", cause))),
                    }
                }
            };
            let Some((run, preparing)) = command_run(transaction, &message_command)? else {
                return Ok(Err(Failure::new(
                    "dispatch-message",
                    "Initial message was accepted without a durable run.",
                )));
            };
            Ok(Ok(Launched {
                sequence,
                replayed,
                preparing_run: preparing.then_some(run),
                prepare: preparing,
            }))
        })
    }

    /// The launch's first write: `thread.create` with its first message, or the claim on a
    /// thread it reuses.
    fn claim(
        &self,
        transaction: &Transaction<'_>,
        launch: &Launch,
        root: &str,
    ) -> rusqlite::Result<Result<Claim, Failure>> {
        let now = Timestamp::now().as_millisecond();
        if launch.reuse {
            let plan = claim_empty(transaction, &launch.thread_id, now)?;
            return Ok(
                match commit_internal(
                    transaction,
                    &launch.command_id,
                    &launch.thread_id,
                    "thread.metadata.update",
                    plan,
                )? {
                    Ok(sequence) => Ok(Claim {
                        sequence,
                        replayed: false,
                    }),
                    Err(cause) => Err(Failure::new("update-thread", cause)),
                },
            );
        }
        // `launchBranch`: a root launch that names no branch starts on the one checked out.
        let mut create = launch.create.clone();
        if launch.strategy == (Strategy::Root { branch: None }) {
            create.branch = current_branch(root).map_or(Value::Null, |branch| json!(branch));
        }
        let created = intake::create(transaction, &launch.thread_id, &create, now)?;
        let plan = match (created, &launch.message) {
            (Err(refusal), _) => Err(refusal),
            (Ok(plan), None) => Ok(plan),
            (Ok(mut plan), Some(message)) => {
                // `threadCreateInitialMessage`: the message is decided against the thread the
                // command creates, which the savepoint holds only while it is decided.
                transaction.execute_batch("SAVEPOINT launch")?;
                let decided = match plan.events[0].thread.as_ref() {
                    Some(created) => thread::write(transaction, created).and_then(|()| {
                        intake::message(
                            transaction,
                            &launch.thread_id,
                            &launch.command_id,
                            message,
                            self.turns.as_ref(),
                            now,
                        )
                    }),
                    None => Ok(Err(Refusal::NotApplied(
                        "a thread Rust cannot write exactly".to_owned(),
                    ))),
                };
                transaction.execute_batch("ROLLBACK TO launch; RELEASE launch")?;
                match decided? {
                    Ok(message_plan) => {
                        plan.events.extend(message_plan.events);
                        plan.effects.extend(message_plan.effects);
                        Ok(plan)
                    }
                    Err(refusal) => Err(refusal),
                }
            }
        };
        let operation = if launch.message.is_some() {
            "dispatch-message"
        } else {
            "create-thread"
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(Refusal::NotApplied(what)) => {
                return Ok(Err(Failure::not_applied(operation, &what)));
            }
            Err(refusal) => {
                let message = match refusal {
                    Refusal::Failed { message, .. } | Refusal::Caused { message, .. } => message,
                    Refusal::Dispatch(cause) => cause,
                    _ => format!(
                        "No orchestration projection exists for thread {}.",
                        launch.thread_id
                    ),
                };
                let sequence = records::latest_sequence(transaction, &launch.thread_id)?;
                insert_receipt(
                    transaction,
                    &launch.command_id,
                    &launch.thread_id,
                    "thread.create",
                    &iso(Timestamp::now().as_millisecond()),
                    sequence,
                    Some(&message),
                )?;
                return Ok(Err(Failure::new("create-thread", message)));
            }
        };
        let committed = commit(
            transaction,
            &launch.command_id,
            &launch.thread_id,
            "thread.create",
            &plan,
        )?;
        for (sequence, keys) in committed.undefined {
            self.db.note_undefined(sequence, keys);
        }
        Ok(Ok(Claim {
            sequence: committed.sequence,
            replayed: committed.replayed,
        }))
    }
}

/// What the launch's claim on its thread left.
struct Claim {
    sequence: i64,
    replayed: bool,
}

/// The answer to a launch whose input own mode does not decode or apply.
fn undecoded_answer(undecoded: Undecoded, method: &str) -> Answer {
    match undecoded {
        Undecoded::Invalid => {
            Answer::Defect(format!("The {method} payload does not match its schema."))
        }
        Undecoded::NotApplied {
            command_id,
            project_id,
            what,
        } => {
            let cause = Failure::not_applied("create-thread", &what);
            log_failure(&command_id, cause.operation, &cause.cause);
            Answer::Exit(Err(json!({
                "_tag": "OrchestrationV2ThreadLaunchError",
                "commandId": command_id,
                "projectId": project_id,
                "message": "Failed to launch thread",
                "cause": {
                    "name": "ThreadLaunchError",
                    "message": format!("Thread launch {command_id} failed during {}.", cause.operation),
                    "cause": cause.cause,
                },
            })))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> Value {
        json!({
            "commandId": " c ",
            "threadId": "t",
            "projectId": "p",
            "title": " Fix the build ",
            "generateTitle": true,
            "modelSelection": { "instanceId": "replay", "model": "m" },
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "workspaceStrategy": { "type": "root" },
            "initialMessage": { "messageId": "m", "text": "Fix the build", "attachments": [] },
        })
    }

    #[test]
    fn a_launch_seeds_its_title_and_prepares_its_root_folder() {
        let launch = decode(&input()).unwrap();
        assert_eq!(launch.command_id, "c");
        assert_eq!(launch.create.title, "Fix the build");
        assert_eq!(launch.create.creation_source, "web");
        let message = launch.message.unwrap();
        assert_eq!(message.title_seed.as_deref(), Some("Fix the build"));
        assert_eq!(message.prepare, Some(json!({ "type": "root" })));
    }

    #[test]
    fn a_worktree_launch_starts_on_the_branch_it_names_and_prepares_its_strategy() {
        let mut input = input();
        input["workspaceStrategy"] = json!({
            "startFromOrigin": true, "branch": " fix/build ", "baseRef": "main", "type": "worktree",
        });
        let launch = decode(&input).unwrap();
        assert_eq!(launch.create.branch, json!("fix/build"));
        assert_eq!(launch.create.worktree_path, Value::Null);
        // Kept as the schema encodes it, whatever order the client sent.
        assert_eq!(
            serde_json::to_string(&launch.message.unwrap().prepare).unwrap(),
            r#"{"type":"worktree","baseRef":"main","branch":"fix/build","startFromOrigin":true}"#
        );
        input["workspaceStrategy"] =
            json!({ "type": "existing_worktree", "worktreePath": "/w/t3-1" });
        let launch = decode(&input).unwrap();
        assert_eq!(launch.create.worktree_path, json!("/w/t3-1"));
        assert_eq!(launch.create.branch, Value::Null);
    }

    #[test]
    fn worktree_repository_selection_is_optional_and_kept_in_preparation() {
        let mut task_folder = input();
        task_folder["workspaceStrategy"] =
            json!({ "type": "worktree", "baseRef": "main", "repositories": [] });
        assert_eq!(
            decode(&task_folder).unwrap().strategy.encode(),
            task_folder["workspaceStrategy"]
        );
        task_folder["workspaceStrategy"]["repositories"] = json!([{ "path": " /project/repo " }]);
        assert_eq!(
            decode(&task_folder).unwrap().strategy.encode()["repositories"],
            json!([{ "path": "/project/repo" }])
        );
        let mut reused = input();
        reused["reuseExistingThread"] = json!(true);
        assert!(decode(&reused).unwrap().reuse);
        for strategy in [
            json!({ "type": "elsewhere" }),
            json!({ "type": "worktree", "baseRef": "  " }),
            json!({ "type": "worktree", "baseRef": "main", "repositories": [{ "path": " " }] }),
            json!({ "type": "worktree", "baseRef": "main", "repositories": null }),
            json!({ "type": "existing_worktree" }),
        ] {
            let mut input = input();
            input["workspaceStrategy"] = strategy;
            assert_eq!(decode(&input), Err(Undecoded::Invalid));
        }
    }

    #[test]
    fn a_client_launch_is_the_users_and_an_agent_launch_keeps_its_caller() {
        let mut client = input();
        client["createdBy"] = json!("agent");
        let launch = decode(&client).unwrap();
        assert_eq!(launch.create.created_by, "user");
        assert_eq!(launch.limit, None);

        let mut agent = input();
        agent["createdBy"] = json!("agent");
        agent["creationSource"] = json!("mcp");
        agent["titleRenamed"] = json!(true);
        agent["toolOverrides"] = json!({ "mcpServers": {} });
        agent["initialMessage"]["senderThreadId"] = json!("parent");
        let launch = decode_agent(&agent).unwrap();
        assert_eq!(launch.create.created_by, "agent");
        assert_eq!(launch.create.title_renamed, Some(true));
        assert_eq!(
            launch.create.tool_overrides,
            Some(json!({ "mcpServers": {} }))
        );
        let message = launch.message.unwrap();
        assert_eq!(message.created_by, "agent");
        assert_eq!(message.sender_thread_id.as_deref(), Some("parent"));
        // The launch's own modes bound the first message to a thread it reuses.
        assert_eq!(
            launch.limit,
            Some(intake::Limit {
                runtime_mode: "full-access".into(),
                interaction_mode: "default".into(),
            })
        );
    }

    #[test]
    fn an_agent_launch_refuses_what_needs_links_workflows_or_results() {
        for (key, value) in [
            ("linkOrigin", json!({ "environmentId": "e" })),
            ("workflowRun", json!({ "runId": "w" })),
        ] {
            let mut agent = input();
            agent["createdBy"] = json!("agent");
            agent["creationSource"] = json!("mcp");
            agent[key] = value;
            assert!(matches!(
                decode_agent(&agent),
                Err(Undecoded::NotApplied { .. })
            ));
        }
        let mut result = input();
        result["createdBy"] = json!("agent");
        result["creationSource"] = json!("mcp");
        result["initialMessage"]["outputSchema"] = json!({ "type": "object" });
        assert!(matches!(
            decode_agent(&result),
            Err(Undecoded::NotApplied { .. })
        ));
    }
}
