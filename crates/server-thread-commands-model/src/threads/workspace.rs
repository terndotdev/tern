//! What a launch's workspace preparation decides of what it read, ported from
//! `ThreadLaunchService` (`prepareInBackground`, `failPreparedRun`, `projectCommandsForAgent`)
//! and `Orchestrator.ts` (`dispatchPreparedRunProgress`, `dispatchPreparedRunFail`, the expected
//! values of `thread.metadata.update`).
//!
//! `tern-server-threads`' `threads::workspace` reads the thread, the project and the preparing
//! run, makes the worktree and runs the setup script, and hands what it read in here: the
//! workspace a thread records (`metadata_update`), the preparing run's records
//! (`Preparing`), its progress and failure (`progress`, `failed`, `failure_detail`), who an
//! agent's preparation asks and whether the project's setup script may run for it
//! (`asked_by_agent`, `asker`, `may_run_project_commands`), whether the script failed the
//! preparation (`setup_failure`), whether an accepted worktree launch resumes its task folder
//! (`resumes_task_folder`), whether a new task folder may be recorded on the thread
//! (`task_folder_refusal`), the commands it commits (`Step`), the workspace it records and
//! whether its branch is renamed (`Placed`), and what a rename asks for, takes and leaves when it
//! fails (`BranchNaming`, `rename_notice`).

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::time::iso;

pub use super::launch::text;

use super::launch::Failure;
use super::plan::{Event, Plan, Refusal};
use crate::turns::domain::Domain;
use crate::turns::schemas::ordered;

/// One of the commands a preparation commits, each under an id of its own so a retry finds what
/// was committed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The run shows that its worktree is being made.
    MakingWorktree,
    /// The thread records its workspace.
    Workspace,
    /// The run shows that its setup script starts.
    StartingSetup,
    /// The thread records its worktree's new branch.
    BranchRename,
    /// The thread lets go of a worktree that was removed.
    CancelWorkspace,
    /// The run starts.
    Release,
    /// The run fails.
    Fail,
}

impl Step {
    /// The id of the step's command for the launch `command_id`.
    pub fn command_id(self, command_id: &str) -> String {
        let step = match self {
            Self::MakingWorktree => "progress:worktree",
            Self::Workspace => "workspace",
            Self::StartingSetup => "progress:setup",
            Self::BranchRename => "branch-rename",
            Self::CancelWorkspace => "cancel-workspace",
            Self::Release => "release",
            Self::Fail => "fail",
        };
        format!("{command_id}:{step}")
    }

    /// The step's command type, which its receipt records.
    pub fn command_type(self) -> &'static str {
        match self {
            Self::MakingWorktree | Self::StartingSetup => "prepared-run.progress",
            Self::Workspace | Self::BranchRename | Self::CancelWorkspace => {
                "thread.metadata.update"
            }
            Self::Release => "prepared-run.release",
            Self::Fail => "prepared-run.fail",
        }
    }
}

/// Where a preparation put its thread.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Placed {
    /// Its worktree, or `None` for the project's own folder.
    pub worktree_path: Option<String>,
    /// The branch the thread records.
    pub branch: Option<String>,
    /// The temporary branch to rename to one generated from the first message.
    pub renamed: Option<String>,
}

impl Placed {
    /// The project's own folder, on the branch the launch named or the one checked out.
    pub fn root(branch: Option<String>) -> Self {
        Self {
            branch,
            ..Self::default()
        }
    }

    /// An existing worktree, on the branch the launch named or, with none named, the one checked
    /// out there, which is not renamed.
    pub fn existing(
        worktree_path: &str,
        named: Option<&str>,
        checked_out: Option<String>,
        temporary: impl FnOnce(&str) -> bool,
    ) -> Self {
        Self {
            worktree_path: Some(worktree_path.to_owned()),
            branch: named.map(str::to_owned).or(checked_out),
            renamed: named.filter(|branch| temporary(branch)).map(str::to_owned),
        }
    }

    /// The task folder an accepted launch already recorded, which stays as it is.
    pub fn resumed(worktree_path: Option<String>) -> Self {
        Self {
            worktree_path,
            ..Self::default()
        }
    }

    /// A new worktree or task folder on `branch`, renamed when the branch is a temporary one.
    pub fn created(worktree_path: String, branch: String, temporary: bool) -> Self {
        Self {
            worktree_path: Some(worktree_path),
            renamed: temporary.then(|| branch.clone()),
            branch: Some(branch),
        }
    }
}

/// The error an answer to a worktree launch's base check carries (`checkWorktreeBase`), around
/// the check's own `message` and `cause`.
pub fn base_refusal(command_id: &str, project_id: &str, message: &str, cause: Value) -> Value {
    json!({
        "_tag": "OrchestrationV2ThreadLaunchError",
        "commandId": command_id,
        "projectId": project_id,
        "message": message,
        "cause": cause,
    })
}

/// A project's branch naming settings.
#[derive(Debug, Clone, Copy)]
pub struct BranchNaming<'a> {
    pub mode: &'a Value,
    pub prefix: &'a Value,
    pub instructions: &'a Value,
}

impl BranchNaming<'_> {
    /// What the branch name generation is asked (`generateBranchNameFor`), in `cwd`, from the
    /// first message.
    pub fn input(&self, project_id: &str, cwd: &str, text: &str, attachments: &[Value]) -> Value {
        json!({
            "naming": {
                "mode": self.mode,
                "prefix": self.prefix,
                "instructions": self.instructions,
            },
            "cwd": cwd,
            "message": text,
            "attachments": attachments,
            "projectId": project_id,
        })
    }

    /// The branch it generated, and whether it is used exactly as generated (`custom`).
    pub fn generated(&self, result: &Value) -> (String, bool) {
        (
            result["branch"].as_str().unwrap_or_default().to_owned(),
            self.mode == "custom",
        )
    }
}

/// `recordBranchRenameFailure`: a notice on the run (`item_id`) that the branch kept its name.
pub fn rename_notice(
    thread_id: &str,
    run_id: &str,
    item_id: &str,
    branch: &str,
    detail: &str,
    now: &str,
) -> Domain {
    let message = format!("Could not rename the worktree branch, so it stays {branch}. {detail}");
    let item = ordered(&[
        ("id", json!(item_id)),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", Value::Null),
        ("providerThreadId", Value::Null),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(0)),
        ("status", json!("completed")),
        ("title", json!("Branch not renamed")),
        ("startedAt", json!(now)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
        ("type", json!("system_notice")),
        ("message", json!(message)),
    ]);
    Domain {
        kind: "turn-item.updated",
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.to_owned()),
        occurred_at: now.to_owned(),
        payload: item,
        ..Domain::default()
    }
}

/// What a `thread.metadata.update` the preparation sends checks first: the branch and the
/// worktree the thread must still have, where `Some(None)` is none.
#[derive(Debug, Default, Clone, Copy)]
pub struct Expected<'a> {
    pub branch: Option<Option<&'a str>>,
    pub worktree_path: Option<Option<&'a str>>,
}

/// `thread.metadata.update` with a branch and a worktree, refused as upstream's when the thread
/// moved since the preparation read it.
pub fn metadata_update(
    thread: Option<Result<Thread, Unreadable>>,
    thread_id: &str,
    branch: Option<&str>,
    worktree_path: Option<&str>,
    expected: &Expected<'_>,
    now: i64,
) -> Result<Plan, Refusal> {
    let mut thread = match thread {
        None => return Err(Refusal::Missing),
        Some(Err(_)) => {
            return Err(Refusal::NotApplied(
                "a thread whose stored payload Rust cannot write back exactly".to_owned(),
            ));
        }
        Some(Ok(thread)) => thread,
    };
    if thread.deleted() {
        return Err(Refusal::Dispatch(format!("Thread {thread_id} is deleted.")));
    }
    if let Some(path) = expected.worktree_path
        && path != thread.text("worktreePath")
    {
        return Err(Refusal::Dispatch(format!(
            "Thread {thread_id} worktree changed before the metadata update could be applied."
        )));
    }
    if let Some(branch) = expected.branch
        && branch != thread.text("branch")
    {
        return Err(Refusal::Dispatch(format!(
            "Thread {thread_id} branch changed before the metadata update could be applied."
        )));
    }
    let now = iso(now);
    thread.set("branch", branch.map_or(Value::Null, |branch| json!(branch)));
    thread.set(
        "worktreePath",
        worktree_path.map_or(Value::Null, |path| json!(path)),
    );
    thread.set("updatedAt", json!(now));
    let Ok(payload) = thread.encode() else {
        return Err(Refusal::NotApplied(
            "a thread Rust cannot write exactly".to_owned(),
        ));
    };
    Ok(Plan {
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
    })
}

/// Whether a run still waits on its workspace (`preparedRunState` reads the rest only then).
pub fn awaits_preparation(run: &Map<String, Value>) -> bool {
    run.get("status").and_then(Value::as_str) == Some("preparing")
}

/// `preparedRunState`: a run still preparing, with its attempt, root node, provider thread and
/// preparation item.
#[derive(Debug, Clone)]
pub struct Preparing {
    pub run: Map<String, Value>,
    pub attempt: Map<String, Value>,
    pub node: Map<String, Value>,
    pub provider_thread: Map<String, Value>,
    pub item: Map<String, Value>,
}

/// One event of the run, at its root node.
fn run_event(
    state: &Preparing,
    thread_id: &str,
    kind: &'static str,
    now: &str,
    payload: Map<String, Value>,
) -> Event {
    Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(text(&state.run, "id")),
        node_id: Some(text(&state.node, "id")),
        provider_instance_id: state
            .run
            .get("providerInstanceId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        occurred_at: now.to_owned(),
        payload,
        ..Event::default()
    }
}

/// `dispatchPreparedRunProgress`: the preparation item's title for the phase, making a new
/// worktree (`worktree`) or starting the setup script.
pub fn progress(state: &Preparing, thread_id: &str, worktree: bool, now: i64) -> Plan {
    let now = iso(now);
    let mut item = state.item.clone();
    item.insert(
        "title".into(),
        json!(if worktree {
            "Preparing worktree"
        } else {
            "Starting setup script"
        }),
    );
    item.insert("updatedAt".into(), json!(now));
    Plan {
        events: vec![run_event(state, thread_id, "turn-item.updated", &now, item)],
        ..Plan::default()
    }
}

/// The failure a preparation that failed with `message` reports, before the provider's terminal
/// shape is given to it.
pub fn preparation_failure(message: &str) -> Value {
    json!({
        "class": "validation_error",
        "message": message,
        "code": "workspace_preparation_failed",
        "retryable": false,
    })
}

/// The native id of the error item a failed preparation of `run_id` adds.
pub fn failure_item_ref(run_id: &str) -> String {
    format!("workspace-preparation-failure:{run_id}")
}

/// The error item a failed preparation adds: its id, its place among the thread's items and the
/// failure it reports.
pub struct ErrorItem<'a> {
    pub id: &'a str,
    pub ordinal: i64,
    pub failure: Value,
}

/// `dispatchPreparedRunFail`: the attempt, root node and preparation item failed, an error item
/// with the failure, and the run failed.
pub fn failed(
    state: &Preparing,
    thread_id: &str,
    run_id: &str,
    message: &str,
    error: ErrorItem<'_>,
    now: i64,
) -> Plan {
    let ErrorItem {
        id: error_item_id,
        ordinal,
        failure,
    } = error;
    let now = iso(now);
    let failed = |mut payload: Map<String, Value>| {
        payload.insert("status".into(), json!("failed"));
        payload.insert("completedAt".into(), json!(now));
        payload
    };
    let mut item = state.item.clone();
    item.insert("status".into(), json!("failed"));
    item.insert("title".into(), json!("Workspace preparation failed"));
    item.insert("output".into(), json!(message));
    item.insert("exitCode".into(), json!(1));
    item.insert("completedAt".into(), json!(now));
    item.insert("updatedAt".into(), json!(now));
    let error = ordered(&[
        ("id", json!(error_item_id)),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(text(&state.node, "id"))),
        (
            "providerThreadId",
            json!(text(&state.provider_thread, "id")),
        ),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(ordinal)),
        ("status", json!("failed")),
        ("title", json!("Workspace preparation failed")),
        ("startedAt", json!(now)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
        ("type", json!("error")),
        ("failure", failure.clone()),
    ]);
    let mut run = failed(state.run.clone());
    run.insert("failure".into(), failure);
    let event = |kind, payload| run_event(state, thread_id, kind, &now, payload);
    Plan {
        events: vec![
            event("run-attempt.updated", failed(state.attempt.clone())),
            event("node.updated", failed(state.node.clone())),
            event("turn-item.updated", item),
            event("turn-item.updated", error),
            event("run.updated", run),
        ],
        ..Plan::default()
    }
}

/// `failureDetail` of a `ThreadLaunchError`.
pub fn failure_detail(failure: &Failure) -> String {
    let detail = match &failure.cause {
        Value::String(text) => text.clone(),
        cause => cause
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| cause.to_string(), str::to_owned),
    };
    format!(
        "Workspace preparation failed during {}: {detail}",
        failure.operation.replace('-', " ")
    )
}

/// `askedByAgent`: set when an agent asked for the launch's run, with the thread it asked from
/// if it has one. A launch with a first message goes by who sent it (`message`, its creator and
/// sender); one without goes by who created the thread.
pub fn asked_by_agent(
    message: Option<(&str, Option<&str>)>,
    created_by: &str,
) -> Option<Option<String>> {
    match message {
        Some(("agent", sender)) => Some(sender.map(str::to_owned)),
        Some(_) => None,
        None => (created_by == "agent").then_some(None),
    }
}

/// The thread whose modes decide whether the project's commands run for an agent's
/// preparation: the one it asked from, or the one prepared when it named none.
pub fn asker(asked_from: Option<&str>, thread_id: &str) -> String {
    asked_from.unwrap_or(thread_id).to_owned()
}

/// `projectCommandsForAgent` without linked environments: whether the project's own code (its
/// setup script) may run for a preparation an agent asked for, from the asker's modes when it
/// could be read and is not deleted. Only a thread in Full access may have it run.
pub fn may_run_project_commands(modes: Option<(Option<&str>, Option<&str>)>) -> bool {
    matches!(modes, Some((Some("full-access"), Some("default"))))
}

/// Whether the setup script's run fails the preparation: only a script that started and ran to
/// its end with an exit code other than 0, which the failure names.
pub fn setup_failure(ran: &Value) -> Option<Failure> {
    if ran["status"] == "started"
        && ran["async"] != true
        && let Some(code) = ran.get("exitCode")
        && code != 0
    {
        let code = code
            .as_i64()
            .map_or_else(|| "no exit code".to_owned(), |code| code.to_string());
        return Some(Failure::new(
            "run-setup-script",
            format!("Setup script exited with {code}."),
        ));
    }
    None
}

/// Whether an accepted worktree launch resumes the task folder its thread recorded: the stored
/// task folder containing the thread's worktree is the project's, at that very path.
pub fn resumes_task_folder(task: &Value, project_id: &str, path: &str) -> bool {
    task["projectId"] == project_id && task["projectPath"] == path
}

/// What recording a new task folder on the launch's thread read.
pub struct TaskFolderReads<'a> {
    /// Whether `<command id>:workspace` has a receipt.
    pub decided: bool,
    pub thread: Option<&'a Thread>,
    /// The project's folder now, unless it is gone.
    pub project_root: Option<&'a str>,
    /// The launch's run and whether it still waits on its workspace.
    pub run: Option<(&'a str, bool)>,
}

/// Why a new task folder may not be recorded on the launch's thread, or `None` when it may: the
/// workspace was not decided yet, the thread is still the project's, unarchived and not
/// settled, the project kept its folder (`root`), and the run, if any, still waits.
pub fn task_folder_refusal(
    reads: &TaskFolderReads<'_>,
    project_id: &str,
    root: &str,
) -> Option<String> {
    if reads.decided {
        return Some("The launch workspace was already decided.".to_owned());
    }
    let can_bind = reads.thread.is_some_and(|thread| {
        thread.text("projectId") == Some(project_id)
            && !thread.has("archivedAt")
            && thread.settled_override() != Some("settled")
    });
    if !can_bind || reads.project_root.is_none_or(|current| current != root) {
        return Some(
            "The launch's thread or project changed while preparing its workspace.".to_owned(),
        );
    }
    match reads.run {
        Some((run_id, false)) => Some(format!(
            "Run {run_id} is no longer awaiting workspace preparation."
        )),
        _ => None,
    }
}
