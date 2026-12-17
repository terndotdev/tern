//! A launch's workspace preparation, ported from `ThreadLaunchService` (`checkWorktreeBase`,
//! `prepareInBackground`, `failPreparedRun`) and `Orchestrator.ts`
//! (`dispatchPreparedRunProgress`, `dispatchPreparedRunFail`, the expected values of
//! `thread.metadata.update`).
//!
//! Rust keeps every write; `tern-server-vcs` runs the Git (`worktrees`) and
//! `tern-server-terminals` the setup script:
//!
//! - **Root.** The thread records the branch the launch named, or the one checked out.
//! - **An existing worktree.** The thread records it with the branch the launch named, or the
//!   one checked out there; the project's setup script runs in it.
//! - **A new worktree.** The run shows "Preparing worktree"; the worktree is made on the
//!   branch the launch named, or a temporary one; the thread records it; a temporary branch is
//!   renamed to a name generated from the first message while the run shows "Starting setup
//!   script" and the setup script runs; then the run is released.
//!
//! A step that fails fails the run (`prepared-run.fail`) with upstream's message, and a worktree
//! the thread never recorded is removed with its branch. A rename that fails leaves a notice on
//! the run, as upstream's does.

use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tern_server_provider::failure::terminal_failure;
use tern_server_terminals::scripts::{RunScriptInput, ScriptTrigger};
use tern_server_text_generation::{Error as GenerationError, Operation};
pub use tern_server_vcs::worktrees::is_temporary_branch;
use tern_server_vcs::{checkpoints::folders::ProjectTrackedFolder, worktrees};

use super::decide::{Event, Plan, Refusal};
use super::launch::{self, Failure, Launch, Strategy, commit_internal, record};
use super::thread::{self, iso};
use super::{Answer, Threads};
use crate::turns::intake::WORKSPACE_PREPARATION_INPUT;
use crate::turns::{ids, schemas, stores, write};

/// The agent waits for its branch name; a rate-limited provider would hold it for minutes.
const BRANCH_NAME_TIMEOUT: Duration = Duration::from_secs(20);

/// The project a launch prepares in.
#[derive(Debug, Clone)]
pub struct Project {
    id: String,
    title: String,
    root: String,
    scripts: Value,
    tracked_folders: Vec<ProjectTrackedFolder>,
}

impl Project {
    /// What runs this project's `trigger` script for `thread_id` in `worktree_path`.
    pub fn script_input(
        &self,
        thread_id: &str,
        worktree_path: String,
        trigger: ScriptTrigger,
    ) -> RunScriptInput {
        RunScriptInput {
            thread_id: thread_id.to_owned(),
            project_id: self.id.clone(),
            workspace_root: self.root.clone(),
            worktree_path,
            scripts: serde_json::from_value(self.scripts.clone()).unwrap_or_default(),
            trigger,
            observe_completion: true,
        }
    }

    fn vcs(&self) -> worktrees::Project<'_> {
        worktrees::Project {
            id: &self.id,
            title: &self.title,
            workspace_root: &self.root,
        }
    }
}

/// The project `id`, unless it is missing or deleted.
pub fn read_project(transaction: &Transaction<'_>, id: &str) -> rusqlite::Result<Option<Project>> {
    transaction
        .prepare_cached(
            "SELECT title, workspace_root, scripts_json, tracked_folders_json \
             FROM projection_projects WHERE project_id = ?1 AND deleted_at IS NULL",
        )?
        .query_row([id], |row| {
            Ok(Project {
                id: id.to_owned(),
                title: row.get(0)?,
                root: row.get(1)?,
                scripts: serde_json::from_str(&row.get::<_, String>(2)?).unwrap_or(json!([])),
                tracked_folders: ProjectTrackedFolder::from_list(
                    &serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or_default(),
                ),
            })
        })
        .optional()
}

/// What a `thread.metadata.update` the preparation sends checks first.
#[derive(Default)]
struct Expected<'a> {
    branch: Option<Option<&'a str>>,
    worktree_path: Option<Option<&'a str>>,
}

/// `thread.metadata.update` with a branch and a worktree, refused as upstream's when the thread
/// moved since the preparation read it.
fn metadata_update(
    transaction: &Transaction<'_>,
    thread_id: &str,
    branch: Option<&str>,
    worktree_path: Option<&str>,
    expected: &Expected<'_>,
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
    if let Some(path) = expected.worktree_path
        && path != thread.text("worktreePath")
    {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} worktree changed before the metadata update could be applied."
        ))));
    }
    if let Some(branch) = expected.branch
        && branch != thread.text("branch")
    {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} branch changed before the metadata update could be applied."
        ))));
    }
    let now = iso(Timestamp::now().as_millisecond());
    thread.set("branch", branch.map_or(Value::Null, |branch| json!(branch)));
    thread.set(
        "worktreePath",
        worktree_path.map_or(Value::Null, |path| json!(path)),
    );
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

/// `preparedRunState`: a run still preparing, with its attempt, root node, provider thread and
/// preparation item.
struct Preparing {
    run: Map<String, Value>,
    attempt: Map<String, Value>,
    node: Map<String, Value>,
    provider_thread: Map<String, Value>,
    item: Map<String, Value>,
}

fn text(record: &Map<String, Value>, key: &str) -> String {
    record
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn preparing(transaction: &Transaction<'_>, run_id: &str) -> rusqlite::Result<Option<Preparing>> {
    let Some(run) = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE run_id = ?1",
        run_id,
    )?
    else {
        return Ok(None);
    };
    if run.get("status").and_then(Value::as_str) != Some("preparing") {
        return Ok(None);
    }
    let attempt = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts WHERE attempt_id = ?1",
        &text(&run, "activeAttemptId"),
    )?;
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
    Ok(match (attempt, node, provider_thread, item) {
        (Some(attempt), Some(node), Some(provider_thread), Some(item)) => Some(Preparing {
            run,
            attempt,
            node,
            provider_thread,
            item,
        }),
        _ => None,
    })
}

fn not_waiting(run_id: &str) -> Refusal {
    Refusal::Dispatch(format!(
        "Run {run_id} is not awaiting workspace preparation."
    ))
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

/// `dispatchPreparedRunProgress`: the preparation item's title for the phase.
fn progress(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    worktree: bool,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let Some(state) = preparing(transaction, run_id)? else {
        return Ok(Err(not_waiting(run_id)));
    };
    let now = iso(Timestamp::now().as_millisecond());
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
    Ok(Ok(Plan {
        events: vec![run_event(
            &state,
            thread_id,
            "turn-item.updated",
            &now,
            item,
        )],
        ..Plan::default()
    }))
}

/// `dispatchPreparedRunFail`: the attempt, root node and preparation item failed, an error item
/// with the failure, and the run failed.
fn fail(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    message: &str,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let Some(state) = preparing(transaction, run_id)? else {
        return Ok(Err(not_waiting(run_id)));
    };
    let now = iso(Timestamp::now().as_millisecond());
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
    let ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(json_extract(payload_json, '$.ordinal')), 0) + 1 \
             FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    let failure = terminal_failure(&json!({
        "class": "validation_error",
        "message": message,
        "code": "workspace_preparation_failed",
        "retryable": false,
    }))
    .into_owned();
    let error = schemas::ordered(&[
        (
            "id",
            json!(ids::provider_item(
                &text(&state.provider_thread, "driver"),
                &format!("workspace-preparation-failure:{run_id}")
            )),
        ),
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
    let event = |kind, payload| run_event(&state, thread_id, kind, &now, payload);
    Ok(Ok(Plan {
        events: vec![
            event("run-attempt.updated", failed(state.attempt.clone())),
            event("node.updated", failed(state.node.clone())),
            event("turn-item.updated", item),
            event("turn-item.updated", error),
            event("run.updated", run),
        ],
        ..Plan::default()
    }))
}

/// `failureDetail` of a `ThreadLaunchError`.
fn failure_detail(failure: &Failure) -> String {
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

/// What a launch into a new worktree asked for, or `None` for another strategy.
fn worktree_base(strategy: &Strategy) -> Option<worktrees::Base<'_>> {
    match strategy {
        Strategy::Worktree {
            base_ref,
            branch,
            start_from_origin,
            ..
        } => Some(worktrees::Base {
            base_ref,
            branch: branch.as_deref(),
            start_from_origin: *start_from_origin == Some(true),
        }),
        _ => None,
    }
}

/// A run that waits on its workspace, made by a command other than a launch.
pub(super) struct DeferredRun<'a> {
    pub command_id: &'a str,
    pub thread_id: &'a str,
    pub project_id: &'a str,
    pub run_id: &'a str,
    /// The run's message, which names a generated branch.
    pub text: &'a str,
    /// The thread whose agent asked for the run.
    pub sender_thread_id: &'a str,
}

/// A launch's preparation.
#[derive(Clone)]
struct Preparation {
    command_id: String,
    thread_id: String,
    project_id: String,
    strategy: Strategy,
    run_id: Option<String>,
    message: Option<(String, Vec<Value>)>,
    /// Set when an agent asked for the run, with the thread it asked from if it has one
    /// (`askedByAgent`).
    asked_by_agent: Option<Option<String>>,
}

/// `projectCommandsForAgent` without linked environments: whether the project's own code (its
/// setup script) may run for a preparation an agent asked for. Only a thread in Full access may
/// have it run: the one the agent asked from, or the one prepared when it named none. A thread
/// that cannot be read counts as below Full access.
fn agent_may_run_project_commands(
    transaction: &Transaction<'_>,
    asker: &str,
) -> rusqlite::Result<bool> {
    let modes: Option<(Option<String>, Option<String>)> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.runtimeMode'), \
             json_extract(payload_json, '$.interactionMode') \
             FROM orchestration_v2_projection_threads \
             WHERE thread_id = ?1 AND json_extract(payload_json, '$.deletedAt') IS NULL",
        )?
        .query_row([asker], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    Ok(matches!(
        modes,
        Some((Some(runtime), Some(interaction))) if runtime == "full-access" && interaction == "default"
    ))
}

impl Threads {
    /// `checkWorktreeBase`, before a launch into a new worktree writes anything.
    pub(super) async fn check_worktree_base(&self, launch: &Launch) -> Result<(), Answer> {
        self.check_base(
            &launch.project_id,
            &launch.strategy,
            Some(&launch.command_id),
        )
        .await
    }

    /// `ThreadLaunchService.checkWorktreeBase` itself, as an agent's launch asks it before it
    /// launches (`threads.checkWorktreeBase`): with no command, nothing accepted to skip, and
    /// a refusal is upstream's own check error (`ThreadLaunchBaseRefError` and the rest) rather
    /// than the socket's `OrchestrationV2ThreadLaunchError` around it.
    pub(super) async fn check_base(
        &self,
        project_id: &str,
        strategy: &Strategy,
        command_id: Option<&str>,
    ) -> Result<(), Answer> {
        let Some(base) = worktree_base(strategy) else {
            return Ok(());
        };
        let db = self.db.clone();
        let (project, command) = (project_id.to_owned(), command_id.map(str::to_owned));
        let read = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                let accepted = match &command {
                    Some(command) => super::read_receipt(transaction, command)?
                        .is_some_and(|receipt| receipt.status == "accepted"),
                    None => false,
                };
                Ok::<_, rusqlite::Error>((accepted, read_project(transaction, &project)?))
            })
        })
        .await;
        let Ok(Ok((false, Some(project)))) = read else {
            return Ok(());
        };
        let command_id = command_id.unwrap_or_default();
        let wrap = |message: Value, cause: Value| {
            Answer::Exit(Err(json!({
                "_tag": "OrchestrationV2ThreadLaunchError",
                "commandId": command_id,
                "projectId": project_id,
                "message": message,
                "cause": cause,
            })))
        };
        let checked = async {
            let plan = self.task_plan(&project, strategy).await?;
            if plan.is_some_and(|plan| !plan.project_is_repository()) {
                // Each Git repository in a plain project folder has its own base.
                return Ok(());
            }
            self.worktrees.check_base(&project.vcs(), &base).await
        }
        .await;
        match checked {
            Ok(()) => Ok(()),
            Err(error) if command_id.is_empty() => Err(Answer::Exit(Err(error.tagged()))),
            Err(error) => Err(wrap(json!(error.message), error.cause())),
        }
    }

    async fn task_plan(
        &self,
        project: &Project,
        strategy: &Strategy,
    ) -> Result<Option<worktrees::TaskFolderPlan>, worktrees::Error> {
        let Strategy::Worktree { repositories, .. } = strategy else {
            return Ok(None);
        };
        self.worktrees
            .plan_task_folder(
                &project.vcs(),
                &project.tracked_folders,
                repositories.as_deref(),
            )
            .await
    }

    /// `prepareInBackground`: the workspace prepared and recorded, then the run, if any,
    /// released; a failure fails the run.
    pub(super) fn prepare_later(self: &Arc<Self>, launch: &Launch, run_id: Option<String>) {
        let preparation = Preparation {
            command_id: launch.command_id.clone(),
            thread_id: launch.thread_id.clone(),
            project_id: launch.project_id.clone(),
            strategy: launch.strategy.clone(),
            run_id,
            message: launch
                .message
                .as_ref()
                .map(|message| (message.text.clone(), message.attachments.clone())),
            asked_by_agent: match &launch.message {
                Some(message) if message.created_by == "agent" => {
                    Some(message.sender_thread_id.clone())
                }
                Some(_) => None,
                None => (launch.create.created_by == "agent").then_some(None),
            },
        };
        self.spawn_preparation(preparation);
    }

    /// `ThreadLaunchService.prepareRun` for a run a command other than a launch left waiting on
    /// its workspace (a delegated task's first run): prepared as a launch's first message is,
    /// asked by the agent of `sender_thread_id`.
    pub(super) fn prepare_run_later(self: &Arc<Self>, run: DeferredRun<'_>, strategy: Strategy) {
        match self.preparations.reserve(run.command_id) {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                tracing::error!(thread = run.thread_id, %error, "the saved run could not be scheduled for preparation");
                return;
            }
        }
        self.spawn_preparation(Preparation {
            command_id: run.command_id.to_owned(),
            thread_id: run.thread_id.to_owned(),
            project_id: run.project_id.to_owned(),
            strategy,
            run_id: Some(run.run_id.to_owned()),
            message: Some((run.text.to_owned(), Vec::new())),
            asked_by_agent: Some(Some(run.sender_thread_id.to_owned())),
        });
    }

    fn spawn_preparation(self: &Arc<Self>, preparation: Preparation) {
        let this = self.clone();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.preparations.release(&preparation.command_id);
            tracing::error!(
                thread = preparation.thread_id,
                "the runtime cannot schedule workspace preparation"
            );
            return;
        };
        struct Reservation(Arc<Threads>, String);
        impl Drop for Reservation {
            fn drop(&mut self) {
                self.0.preparations.release(&self.1);
            }
        }
        let reservation = Reservation(this.clone(), preparation.command_id.clone());
        runtime.spawn(async move {
            let outcome = this.prepare(&preparation).await;
            if let Err(failure) = outcome {
                let message = failure_detail(&failure);
                tracing::warn!(
                    thread = preparation.thread_id,
                    %message,
                    "a launch's workspace preparation failed"
                );
                if let Some(run_id) = &preparation.run_id {
                    let (thread_id, run_id) = (preparation.thread_id.clone(), run_id.clone());
                    let failed = format!("{}:fail", preparation.command_id);
                    if let Err(error) = this
                        .commit_step(
                            failed,
                            "prepared-run.fail",
                            &preparation.thread_id,
                            move |transaction| fail(transaction, &thread_id, &run_id, &message),
                        )
                        .await
                    {
                        tracing::warn!(%error, "a failed preparation was not recorded");
                    }
                }
            }
            drop(reservation);
            this.run_effects_later(&preparation.thread_id);
        });
    }

    /// Commits one of the preparation's commands off the async threads.
    async fn commit_step(
        self: &Arc<Self>,
        command_id: String,
        command_type: &'static str,
        thread_id: &str,
        decide: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<Result<Plan, Refusal>>
        + Send
        + 'static,
    ) -> Result<i64, String> {
        let db = self.db.clone();
        let thread_id = thread_id.to_owned();
        tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let decided = decide(transaction)?;
                commit_internal(transaction, &command_id, &thread_id, command_type, decided)
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())?
    }

    async fn prepare(self: &Arc<Self>, preparation: &Preparation) -> Result<(), Failure> {
        let Preparation {
            command_id,
            thread_id,
            project_id,
            strategy,
            run_id,
            message,
            asked_by_agent,
        } = preparation;
        let db = self.db.clone();
        let id = project_id.clone();
        let thread = thread_id.clone();
        let workspace_command = format!("{command_id}:workspace");
        let new_worktree = matches!(strategy, Strategy::Worktree { .. });
        let (project, resumed_task_path) = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                let project = read_project(transaction, &id)?;
                let mut resumed_task_path = None;
                if new_worktree
                    && super::read_receipt(transaction, &workspace_command)?
                        .is_some_and(|receipt| receipt.status == "accepted")
                    && let Some(Ok(thread)) = thread::read(transaction, &thread)?
                    && let Some(path) = thread.text("worktreePath")
                    && let Some(task) = stores::containing(transaction, path)?
                    && task["projectId"] == id
                    && task["projectPath"] == path
                {
                    resumed_task_path = Some(path.to_owned());
                }
                Ok::<_, rusqlite::Error>((project, resumed_task_path))
            })
        })
        .await
        .map_err(|error| Failure::new("resolve-project", error.to_string()))?
        .map_err(|error| Failure::new("resolve-project", error.to_string()))?;
        let project =
            project.ok_or_else(|| Failure::new("resolve-project", "Project no longer exists."))?;
        let update = |failure: String| Failure::new("update-thread", failure);
        let mut task_folder = None;

        // Where the thread works, the branch it records, and whether that branch is a
        // temporary one to rename.
        let (worktree_path, recorded_branch, renamed_branch, created) = match strategy {
            Strategy::Root { branch } => {
                let branch = match branch {
                    Some(branch) => Some(branch.clone()),
                    None => {
                        let root = project.root.clone();
                        tokio::task::spawn_blocking(move || launch::current_branch(&root))
                            .await
                            .ok()
                            .flatten()
                    }
                };
                (None, branch, None, None)
            }
            Strategy::ExistingWorktree {
                worktree_path,
                branch,
            } => {
                // An existing worktree launched without a branch records its checkout's, which
                // is not renamed.
                let recorded = match branch {
                    Some(branch) => Some(branch.clone()),
                    None => self.worktrees.current_branch(worktree_path).await,
                };
                let renamed = branch.clone().filter(|branch| is_temporary_branch(branch));
                (Some(worktree_path.clone()), recorded, renamed, None)
            }
            Strategy::Worktree { .. } if resumed_task_path.is_some() => {
                (resumed_task_path.clone(), None, None, None)
            }
            Strategy::Worktree { .. } => {
                if let Some(run_id) = run_id {
                    let (thread, run) = (thread_id.clone(), run_id.clone());
                    self.commit_step(
                        format!("{command_id}:progress:worktree"),
                        "prepared-run.progress",
                        thread_id,
                        move |transaction| progress(transaction, &thread, &run, true),
                    )
                    .await
                    .map_err(update)?;
                }
                #[expect(
                    clippy::expect_used,
                    reason = "worktree_base returns Some for the Worktree variant matched here"
                )]
                let base = worktree_base(strategy).expect("a new worktree's strategy");
                let plan = self
                    .task_plan(&project, strategy)
                    .await
                    .map_err(|error| Failure::new("provision-worktree", error.describe()))?;
                if let Some(plan) = plan {
                    let created = self
                        .worktrees
                        .create_task_folder(&project.vcs(), &plan, &base, &self.turns.settings())
                        .await
                        .map_err(|error| Failure::new("provision-worktree", error.describe()))?;
                    let branch = created.branch.clone();
                    let path = created.record.project_path.clone();
                    let renamed =
                        (created.temporary || is_temporary_branch(&branch)).then(|| branch.clone());
                    task_folder = Some(created);
                    (Some(path), Some(branch), renamed, None)
                } else {
                    let worktrees::Created {
                        path,
                        branch,
                        temporary,
                    } = self
                        .worktrees
                        .create(&project.vcs(), &base, &self.turns.settings())
                        .await
                        .map_err(|error| Failure::new("provision-worktree", error.describe()))?;
                    let renamed =
                        (temporary || is_temporary_branch(&branch)).then(|| branch.clone());
                    (
                        Some(path.clone()),
                        Some(branch.clone()),
                        renamed,
                        Some((path, branch)),
                    )
                }
            }
        };

        let recorded = if let Some(task) = &task_folder {
            self.record_task_workspace(preparation, &project, task)
                .await
        } else if resumed_task_path.is_some() {
            Ok(())
        } else {
            let (thread, branch, path) = (
                thread_id.clone(),
                recorded_branch.clone(),
                worktree_path.clone(),
            );
            self.commit_step(
                format!("{command_id}:workspace"),
                "thread.metadata.update",
                thread_id,
                move |transaction| {
                    metadata_update(
                        transaction,
                        &thread,
                        branch.as_deref(),
                        path.as_deref(),
                        &Expected::default(),
                    )
                },
            )
            .await
            .map(drop)
        };
        if let Err(error) = recorded {
            // Not recorded, so nothing will use the worktree: it goes with its branch.
            if let Some((path, branch)) = created {
                self.remove_worktree(command_id, thread_id, &project.root, &path, &branch)
                    .await;
            }
            if let Some(task) = &task_folder
                && let Err(error) = self.worktrees.abandon_task_folder(task).await
            {
                tracing::warn!(error = %error.message, path = task.record.root, "an abandoned task folder was not removed");
            }
            return Err(update(error));
        }

        // The rename starts now and runs beside the setup script; the agent starts on the name
        // the thread will show.
        let rename = match (&worktree_path, renamed_branch, message) {
            (Some(path), Some(old), Some(message)) => {
                let this = self.clone();
                let preparation = preparation.clone();
                let path = path.clone();
                // Upstream names a new worktree's branch while it makes the worktree, so the
                // name is generated in the project's folder.
                let generation_cwd = match (&created, &task_folder) {
                    (None, None) => path.clone(),
                    _ => project.root.clone(),
                };
                let message = message.clone();
                Some(tokio::spawn(async move {
                    this.rename_branch(
                        &preparation,
                        &path,
                        &generation_cwd,
                        &old,
                        &message,
                        task_folder.as_ref(),
                    )
                    .await;
                }))
            }
            _ => None,
        };

        if let Some(path) = &worktree_path {
            if let Some(run_id) = run_id {
                let (thread, run) = (thread_id.clone(), run_id.clone());
                self.commit_step(
                    format!("{command_id}:progress:setup"),
                    "prepared-run.progress",
                    thread_id,
                    move |transaction| progress(transaction, &thread, &run, false),
                )
                .await
                .map_err(update)?;
            }
            // The saved setup script is the project's code too: below Full access an agent's
            // own commands wait for a person, so the project's do not run for it either.
            let permitted = match asked_by_agent {
                None => true,
                Some(asker) => {
                    let (db, asker) = (
                        self.db.clone(),
                        asker.clone().unwrap_or_else(|| thread_id.clone()),
                    );
                    tokio::task::spawn_blocking(move || {
                        db.read(|transaction| agent_may_run_project_commands(transaction, &asker))
                    })
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(false)
                }
            };
            let ran = if permitted {
                self.turns
                    .run_script(project.script_input(thread_id, path.clone(), ScriptTrigger::Setup))
                    .await
                    .map_err(|error| Failure::new("run-setup-script", error))?
            } else {
                json!({ "status": "no-script" })
            };
            if ran["status"] == "started"
                && ran["async"] != true
                && let Some(code) = ran.get("exitCode")
                && code != 0
            {
                let code = code
                    .as_i64()
                    .map_or_else(|| "no exit code".to_owned(), |code| code.to_string());
                return Err(Failure::new(
                    "run-setup-script",
                    format!("Setup script exited with {code}."),
                ));
            }
        }
        if let Some(rename) = rename {
            let _ = rename.await;
        }
        if let Some(run_id) = run_id {
            let (thread, run) = (thread_id.clone(), run_id.clone());
            let released = format!("{command_id}:release");
            let id = released.clone();
            self.commit_step(
                released,
                "prepared-run.release",
                thread_id,
                move |transaction| launch::release(transaction, &id, &thread, &run),
            )
            .await
            .map_err(|error| Failure::new("release-run", error))?;
        }
        Ok(())
    }

    async fn record_task_workspace(
        &self,
        preparation: &Preparation,
        project: &Project,
        task: &worktrees::CreatedTaskFolder,
    ) -> Result<(), String> {
        let db = self.db.clone();
        let preparation = preparation.clone();
        let project_root = project.root.clone();
        let task = task.clone();
        tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let Preparation {
                    command_id,
                    thread_id,
                    project_id,
                    run_id,
                    ..
                } = preparation;
                let command = format!("{command_id}:workspace");
                if super::read_receipt(transaction, &command)?.is_some() {
                    return Ok(Err("The launch workspace was already decided.".to_owned()));
                }
                let can_bind = thread::read(transaction, &thread_id)?
                    .and_then(Result::ok)
                    .is_some_and(|thread| {
                        thread.text("projectId") == Some(&project_id)
                            && !thread.has("archivedAt")
                            && thread.settled_override() != Some("settled")
                    });
                if !can_bind
                    || read_project(transaction, &project_id)?
                        .is_none_or(|project| project.root != project_root)
                {
                    return Ok(Err(
                        "The launch's thread or project changed while preparing its workspace."
                            .to_owned(),
                    ));
                }
                if let Some(run_id) = &run_id
                    && preparing(transaction, run_id)?.is_none()
                {
                    return Ok(Err(format!(
                        "Run {run_id} is no longer awaiting workspace preparation."
                    )));
                }
                let plan = metadata_update(
                    transaction,
                    &thread_id,
                    Some(&task.branch),
                    Some(&task.record.project_path),
                    &Expected {
                        worktree_path: Some(None),
                        ..Expected::default()
                    },
                )?;
                if plan.is_ok() {
                    stores::insert_task_folder(transaction, &task.record)?;
                }
                commit_internal(
                    transaction,
                    &command,
                    &thread_id,
                    "thread.metadata.update",
                    plan,
                )
                .map(|result| result.map(drop))
            })
            .map_err(|error: rusqlite::Error| error.to_string())?
        })
        .await
        .map_err(|error| error.to_string())?
    }

    /// Removes an abandoned worktree and its branch, then clears the thread's
    /// (`<command id>:cancel-workspace`).
    async fn remove_worktree(
        self: &Arc<Self>,
        command_id: &str,
        thread_id: &str,
        root: &str,
        path: &str,
        branch: &str,
    ) {
        if let Err(error) = self.worktrees.remove(root, path, Some(branch)).await {
            tracing::warn!(error = %error.message, path, "an abandoned worktree was not removed");
            return;
        }
        let thread = thread_id.to_owned();
        let _ = self
            .commit_step(
                format!("{command_id}:cancel-workspace"),
                "thread.metadata.update",
                thread_id,
                move |transaction| {
                    metadata_update(
                        transaction,
                        &thread,
                        None,
                        None,
                        &Expected {
                            worktree_path: Some(None),
                            ..Expected::default()
                        },
                    )
                },
            )
            .await;
    }

    /// Renames a worktree's temporary branch to one generated in `generation_cwd` from the
    /// first message and records it; a failure leaves a notice on the run.
    async fn rename_branch(
        self: &Arc<Self>,
        preparation: &Preparation,
        path: &str,
        generation_cwd: &str,
        old: &str,
        (text, attachments): &(String, Vec<Value>),
        task: Option<&worktrees::CreatedTaskFolder>,
    ) {
        let renamed = match self
            .branch_name(&preparation.project_id, generation_cwd, text, attachments)
            .await
        {
            Ok((name, exact)) => match task {
                Some(task) => self.worktrees.rename_task_branch(task, &name, exact).await,
                None => self.worktrees.rename_branch(path, old, &name, exact).await,
            }
            .map_err(|error| error.message),
            Err(error) => Err(error),
        };
        match renamed {
            Ok(branch) => {
                let (thread, path_owned, old_owned) = (
                    preparation.thread_id.clone(),
                    path.to_owned(),
                    old.to_owned(),
                );
                if let Err(error) = self
                    .commit_step(
                        format!("{}:branch-rename", preparation.command_id),
                        "thread.metadata.update",
                        &preparation.thread_id,
                        move |transaction| {
                            metadata_update(
                                transaction,
                                &thread,
                                Some(&branch),
                                Some(&path_owned),
                                &Expected {
                                    branch: Some(Some(&old_owned)),
                                    worktree_path: Some(Some(&path_owned)),
                                },
                            )
                        },
                    )
                    .await
                {
                    tracing::warn!(%error, "the worktree's new branch was not recorded");
                }
            }
            Err(detail) => {
                tracing::warn!(%detail, "the worktree's branch was not renamed");
                if let Some(run_id) = &preparation.run_id {
                    self.branch_rename_notice(&preparation.thread_id, run_id, old, &detail)
                        .await;
                }
            }
        }
    }

    /// `generateBranchNameFor`: a name for the branch generated in `cwd` from the first message,
    /// in at most 20 seconds, with the project's naming settings, and whether it is to be used
    /// exactly (the `custom` naming mode), with the source control writer's model.
    async fn branch_name(
        &self,
        project_id: &str,
        cwd: &str,
        text: &str,
        attachments: &[Value],
    ) -> Result<(String, bool), String> {
        let settings = self.turns.settings();
        let setting = |key| worktrees::project_setting(&settings, project_id, key);
        let mode = setting("branchNamingMode").clone();
        let input = json!({
            "naming": {
                "mode": mode,
                "prefix": setting("branchNamePrefix"),
                "instructions": setting("branchNameInstructions"),
            },
            "cwd": cwd,
            "message": text,
            "attachments": attachments,
            "projectId": project_id,
        });
        let generation = self.text_generation.generate(Operation::BranchName, input);
        let generated = match tokio::time::timeout(BRANCH_NAME_TIMEOUT, generation).await {
            Ok(generated) => generated,
            Err(_) => Err(GenerationError::Generation(
                Operation::BranchName.error("Timed out after 20 seconds."),
            )),
        };
        match generated {
            Ok(result) => Ok((
                result["branch"].as_str().unwrap_or_default().to_owned(),
                mode == "custom",
            )),
            Err(GenerationError::Generation(error)) => Err(format!(
                "Text generation failed in {}: {}",
                error.operation, error.detail
            )),
            Err(GenerationError::Other(error)) => Err(error),
        }
    }

    /// `recordBranchRenameFailure`: a notice on the run that the branch kept its name.
    async fn branch_rename_notice(
        &self,
        thread_id: &str,
        run_id: &str,
        branch: &str,
        detail: &str,
    ) {
        let db = self.db.clone();
        let (thread_id, run_id) = (thread_id.to_owned(), run_id.to_owned());
        let message =
            format!("Could not rename the worktree branch, so it stays {branch}. {detail}");
        let written = tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let now = iso(Timestamp::now().as_millisecond());
                let item = schemas::ordered(&[
                    ("id", json!(ids::run_signal_item(&run_id, "branch-rename"))),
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
                let mut events = [write::Domain {
                    kind: "turn-item.updated",
                    thread_id: thread_id.clone(),
                    run_id: Some(run_id.clone()),
                    occurred_at: now,
                    payload: item,
                    ..write::Domain::default()
                }];
                crate::turns::write_server_events(transaction, &mut events)
            })
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            tracing::warn!("a branch rename failure was not recorded");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_branches_are_the_ones_a_launch_names_itself() {
        for name in [
            "tern/0a1b2c3d",
            "tern-0a1b2c3d",
            "t3/0a1b2c3d",
            "t3-0a1b2c3d",
            " T3/0A1B2C3D ",
            "t3code/0a1b2c3d",
            "t3code/0a1b2c3d-0000-4000-8000-000000000000",
        ] {
            assert!(is_temporary_branch(name), "{name}");
        }
        for name in [
            "main",
            "tern/fix-build",
            "t3/fix-build",
            "t3/0a1b2c3",
            "t3code-0a1b2c3d-x",
        ] {
            assert!(!is_temporary_branch(name), "{name}");
        }
    }

    #[test]
    fn a_failed_step_reads_as_upstreams_preparation_failure() {
        let failure = Failure::new("provision-worktree", json!({ "message": "no such ref" }));
        assert_eq!(
            failure_detail(&failure),
            "Workspace preparation failed during provision worktree: no such ref"
        );
        let failure = Failure::new("resolve-project", "Project no longer exists.");
        assert_eq!(
            failure_detail(&failure),
            "Workspace preparation failed during resolve project: Project no longer exists."
        );
    }
}
