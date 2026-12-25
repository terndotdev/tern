//! The shell: the projects and thread rows a client lists before it opens a thread.
//!
//! Ported from `OrchestrationV2Shell*` in `upstream/packages/contracts/src/orchestrationV2.ts`
//! and `orchestrationProject.ts`. The structs keep only the fields tern reads.
//! serde ignores the rest, so a newer server that adds fields still decodes.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ids::{
    CommandId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId, WorkflowRunId,
};
use crate::issue_list::ThreadIssueLink;
use crate::pull_request::ThreadPullRequestLink;

/// Streams [`ShellStreamItem`]s: a snapshot first, then one item per change.
pub const SUBSCRIBE_SHELL: &str = "orchestration.subscribeShell";

/// Takes no input and returns an [`ArchivedShellSnapshot`]: the archived
/// threads, which the shell stream leaves out.
pub const GET_ARCHIVED_SHELL: &str = "orchestration.getArchivedShellSnapshot";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ArchivedShellSnapshot {
    pub threads: Vec<ThreadShell>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeShellInput {
    /// Resume after this sequence instead of starting from a fresh snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_sequence: Option<u64>,
    /// Ask for a [`ShellStreamItem::Synchronized`] once the client has caught up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_completion_marker: Option<bool>,
}

/// Rows arrive whole: an update replaces the row with the same id.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind")]
pub enum ShellStreamItem {
    #[serde(rename = "snapshot", rename_all = "camelCase")]
    Snapshot {
        snapshot: ShellSnapshot,
        /// Absent on a full snapshot, which replaces everything the client holds.
        /// Present on a refresh that only re-resolves the repository identity of
        /// the listed workspace roots: its `threads` are empty and must not
        /// replace the client's rows.
        #[serde(default)]
        resolved_repository_identity_roots: Option<Vec<String>>,
    },
    /// The client now holds everything up to the moment it subscribed.
    #[serde(rename = "synchronized")]
    Synchronized,
    #[serde(rename = "snapshot-required")]
    SnapshotRequired,
    #[serde(rename = "project.updated")]
    ProjectUpdated {
        sequence: u64,
        /// Boxed because a project row is far larger than most items.
        project: Box<ProjectShell>,
    },
    #[serde(rename = "project.removed", rename_all = "camelCase")]
    ProjectRemoved {
        sequence: u64,
        project_id: ProjectId,
    },
    #[serde(rename = "thread.updated")]
    ThreadUpdated {
        sequence: u64,
        location: ThreadLocation,
        /// Boxed because a thread row is far larger than the other items.
        thread: Box<ThreadShell>,
    },
    #[serde(rename = "thread.removed", rename_all = "camelCase")]
    ThreadRemoved {
        sequence: u64,
        location: ThreadLocation,
        thread_id: ThreadId,
    },
    /// An item kind this client does not know. Newer servers may add some.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadLocation {
    Active,
    Archive,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellSnapshot {
    pub schema_version: u32,
    /// Pass as `after_sequence` to resume from this snapshot.
    pub snapshot_sequence: u64,
    pub projects: Vec<ProjectShell>,
    pub threads: Vec<ThreadShell>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectShell {
    pub id: ProjectId,
    pub title: String,
    pub workspace_root: String,
    #[serde(default)]
    pub archived_at: Option<String>,
    /// The model a new thread of this project starts with, if the project names one.
    #[serde(default)]
    pub default_model_selection: Option<ModelSelection>,
    #[serde(default)]
    pub default_thread_env_mode: Option<crate::server::ThreadEnvMode>,
    #[serde(default)]
    pub fallback_model_selection: Option<ModelSelection>,
    #[serde(default)]
    pub default_runtime_mode: Option<String>,
    /// The repository the project's folder belongs to, once the server
    /// resolved it. `None` for a folder outside any repository.
    #[serde(default)]
    pub repository_identity: Option<RepositoryIdentity>,
    /// ISO 8601, like every timestamp in this module.
    pub created_at: String,
    pub updated_at: String,
}

/// The repository a project's folder belongs to.
///
/// Ported from `RepositoryIdentity` in
/// `upstream/packages/contracts/src/environment.ts`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryIdentity {
    /// Names the repository the same way on every machine, such as
    /// `github.com/owner/repo`.
    pub canonical_key: String,
    /// The work tree's root.
    #[serde(default)]
    pub root_path: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    /// The repository a fork came from, which groups the fork with it.
    #[serde(default)]
    pub origin: Option<RepositoryOrigin>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryOrigin {
    pub canonical_key: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadShell {
    pub id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    pub model_selection: ModelSelection,
    /// Such as `full-access` or `approval-required`.
    pub runtime_mode: String,
    /// Such as `default` or `plan`.
    pub interaction_mode: String,
    pub lineage: ThreadLineage,
    /// The workflow run the thread is an agent step of, if it is one.
    #[serde(default)]
    pub workflow_run: Option<WorkflowOrigin>,
    pub status: ShellThreadStatus,
    #[serde(default)]
    pub activity_run_status: Option<ShellThreadStatus>,
    /// The oldest request waiting on the user, such as an approval.
    pub pending_runtime_request: Option<PendingRuntimeRequestSummary>,
    /// The work left going with no run under way, such as a command in the
    /// background or a pull request the thread watches.
    #[serde(default)]
    pub pending_background_tasks: Vec<PendingBackgroundTask>,
    pub latest_visible_message: Option<LatestVisibleMessageSummary>,
    pub created_at: String,
    pub updated_at: String,
    pub archived_at: Option<String>,
    pub deleted_at: Option<String>,
    /// When the user pinned it, if it is pinned.
    #[serde(default)]
    pub pinned_at: Option<String>,
    /// Orders pinned threads that were arranged by hand.
    #[serde(default)]
    pub pin_order_key: Option<String>,
    /// The branch the thread works on, when the server knows it.
    #[serde(default)]
    pub branch: Option<String>,
    /// The worktree the thread works in, when it has its own rather than its
    /// project's folder.
    #[serde(default)]
    pub worktree_path: Option<String>,
    /// The pull requests linked to the thread. Absent on a server that does
    /// not link any.
    #[serde(default)]
    pub pull_requests: Vec<ThreadPullRequestLink>,
    /// The issues linked to the thread. Absent when none ever was.
    #[serde(default)]
    pub issues: Vec<ThreadIssueLink>,
    /// Whether the thread was settled or kept active by hand or by a rule,
    /// rather than left to the default.
    #[serde(default)]
    pub settled_override: Option<SettledOverride>,
    /// When it was settled, if it is.
    #[serde(default)]
    pub settled_at: Option<String>,
    /// When it last came back from Settled, which anchors it in the active list.
    #[serde(default)]
    pub unsettled_at: Option<String>,
    /// Where it was moved by hand in the active list, if it was.
    #[serde(default)]
    pub active_order_key: Option<String>,
    /// When a snooze ends, if the thread is snoozed. A thread may wake before.
    #[serde(default)]
    pub snoozed_until: Option<String>,
    /// When it was snoozed.
    #[serde(default)]
    pub snoozed_at: Option<String>,
    /// When the latest run was asked for.
    #[serde(default)]
    pub latest_run_requested_at: Option<String>,
    /// When the latest run started, if it has.
    #[serde(default)]
    pub latest_run_started_at: Option<String>,
    /// When the latest run ended, if it has.
    #[serde(default)]
    pub latest_run_completed_at: Option<String>,
    /// The latest run, if the thread has one.
    #[serde(default)]
    pub latest_run_id: Option<RunId>,
    /// Why the latest run failed, while the thread is failed.
    #[serde(default)]
    pub last_error: Option<String>,
    /// What kind of failure stopped the latest run, such as `usage_limit`,
    /// while the thread is failed.
    #[serde(default)]
    pub last_error_class: Option<String>,
    /// When the usage limit that stopped the latest run resets, if the
    /// provider said.
    #[serde(default)]
    pub usage_limit_reset_at: Option<String>,
    /// What the user chose to do once a usage limit resets: resume the run,
    /// snooze the thread until then, or both.
    #[serde(default)]
    pub limit_recovery: Option<LimitRecovery>,
    /// When the work under way began, which can be before the latest run,
    /// such as a run that woke for a background task.
    #[serde(default)]
    pub activity_run_started_at: Option<String>,
    /// The provider instance running the thread, which can differ from the
    /// one its model selection names after a switch.
    #[serde(default)]
    pub provider_instance_id: Option<String>,
    /// The provider instances that ran the thread before, oldest first.
    #[serde(default)]
    pub provider_instance_history: Vec<String>,
    /// When a user last saw the thread: `None` on a server that does not
    /// track visits, and `Some(None)` for a thread nobody has opened yet.
    #[serde(default, deserialize_with = "present")]
    pub last_visited_at: Option<Option<String>>,
    /// When a user last sent a message in it.
    #[serde(default)]
    pub latest_user_message_at: Option<String>,
    /// When the user last wrote a message in it, leaving out messages sent
    /// for them, such as a queued follow-up.
    #[serde(default)]
    pub latest_user_authored_message_at: Option<String>,
    /// How often and lately the user opened it, which ranks search results.
    /// Stats tern cannot read are none, as upstream reads them.
    #[serde(default, deserialize_with = "lenient_opens")]
    pub opens: Option<ThreadOpens>,
    /// A new title the server is generating, while it is.
    #[serde(default)]
    pub title_regeneration: Option<TitleRegeneration>,
    /// How the latest title generation ended.
    #[serde(default)]
    pub last_title_regeneration: Option<LastTitleRegeneration>,
}

/// What the user chose to do once the usage limit that stopped a run
/// resets.
///
/// Ported from `OrchestrationV2LimitRecovery` in
/// `upstream/packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitRecovery {
    /// The run the limit stopped.
    pub run_id: RunId,
    pub reset_at: String,
    /// Whether the server resumes the run at the reset.
    pub auto_resume: bool,
    /// Whether the thread is snoozed until the reset.
    #[serde(default)]
    pub snooze: Option<bool>,
}

/// How often and lately the user opened a thread, kept by the server.
///
/// Ported from `OrchestrationV2ThreadOpens` in
/// `upstream/packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadOpens {
    /// The latest counted open, in milliseconds since the epoch.
    pub opened_at: f64,
    /// Opens, each decayed by its age as of `opened_at`.
    pub score: f64,
    /// The latest palette queries that picked the thread, newest first.
    pub picks: Vec<ThreadPick>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ThreadPick {
    /// Folded and cut to 32 characters.
    pub query: String,
    /// In milliseconds since the epoch.
    pub at: f64,
}

/// A field that is there, even as `null`, as `Some`, so it reads apart
/// from one left out.
fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

fn lenient_opens<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ThreadOpens>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

/// A title generation under way.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TitleRegeneration {
    /// The command that asked for it.
    pub request_id: CommandId,
}

/// How a title generation ended.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastTitleRegeneration {
    /// The command that asked for it.
    pub request_id: CommandId,
    pub status: TitleRegenerationStatus,
    /// Why it failed, when it did.
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TitleRegenerationStatus {
    Renamed,
    /// The title already fit, so it was kept.
    Unchanged,
    Failed,
    /// A status this version of tern does not know.
    #[serde(other)]
    Unknown,
}

/// A provider instance and a model, with the provider's options for it.
/// tern passes it on without reading inside, so it is kept as the server
/// sent it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelSelection(pub Value);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettledOverride {
    /// Done for now: listed under Settled until a new message wakes it.
    Settled,
    /// Brought back from Settled.
    Active,
    #[serde(other)]
    Unknown,
}

/// The workflow run a thread is an agent step of.
///
/// Ported from `OrchestrationV2WorkflowOrigin` in
/// `upstream/packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowOrigin {
    /// Where the run is, which is another environment for a step that runs
    /// through a link.
    pub environment_id: String,
    pub run_id: WorkflowRunId,
    /// The template's name.
    pub workflow: String,
    /// The step's name in the run's plan.
    pub step: String,
}

/// How a thread relates to the thread it came from.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadLineage {
    /// The thread it came from, such as the one a side chat opened beside.
    #[serde(default)]
    pub parent_thread_id: Option<ThreadId>,
    pub relationship_to_parent: Option<RelationshipToParent>,
    #[serde(default)]
    pub side_chat: Option<bool>,
    /// Whether it is an agent step of a workflow run, which
    /// [`ThreadShell::workflow_run`] names.
    #[serde(default)]
    pub workflow_step: Option<bool>,
}

impl ThreadLineage {
    /// Whether the thread belongs in thread lists. Subagents and side chats
    /// live inside their parent's view, and a workflow run's agent steps inside
    /// the run's.
    pub fn is_listed(&self) -> bool {
        self.relationship_to_parent != Some(RelationshipToParent::Subagent)
            && self.side_chat != Some(true)
            && self.workflow_step != Some(true)
    }

    /// The thread a side chat opened beside, or `None` for any other
    /// thread. A side chat always has one, as upstream's `sideThreadKindOf`
    /// requires.
    pub fn side_chat_parent(&self) -> Option<&ThreadId> {
        self.parent_thread_id
            .as_ref()
            .filter(|_| self.side_chat == Some(true))
    }

    /// Whether the thread is a subagent's.
    pub fn is_subagent(&self) -> bool {
        self.relationship_to_parent == Some(RelationshipToParent::Subagent)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipToParent {
    Fork,
    Subagent,
    #[serde(other)]
    Unknown,
}

/// `idle`, or the status of the thread's latest run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellThreadStatus {
    Idle,
    Preparing,
    Queued,
    Starting,
    Running,
    Waiting,
    Completed,
    Interrupted,
    Failed,
    Cancelled,
    RolledBack,
    #[serde(other)]
    Unknown,
}

impl ShellThreadStatus {
    /// Whether a run is under way or about to be.
    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Preparing | Self::Starting | Self::Running | Self::Waiting
        )
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRuntimeRequestSummary {
    pub id: RuntimeRequestId,
    pub kind: String,
    pub created_at: String,
}

/// Work that goes on in the background of a thread.
///
/// Ported from `OrchestrationV2PendingBackgroundTask` in
/// `upstream/packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingBackgroundTask {
    /// Starts with `pull-request-watch:` for a pull request the thread watches.
    pub task_id: String,
    pub kind: BackgroundTaskKind,
    /// Whether the agent goes on once it ends. A command or a monitor that is
    /// not awaited may be a server the agent left running.
    #[serde(default)]
    pub awaited: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundTaskKind {
    Subagent,
    Command,
    /// Something watched, such as a log or a pull request.
    Monitor,
    BackgroundTask,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestVisibleMessageSummary {
    pub id: MessageId,
    pub role: String,
    pub text: String,
    pub updated_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lineage(json: &str) -> ThreadLineage {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn only_top_level_threads_and_forks_are_listed() {
        assert!(
            lineage(r#"{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"a"}"#)
                .is_listed()
        );
        assert!(
            lineage(r#"{"parentThreadId":"a","relationshipToParent":"fork","rootThreadId":"a"}"#)
                .is_listed()
        );
        assert!(
            !lineage(
                r#"{"parentThreadId":"a","relationshipToParent":"subagent","rootThreadId":"a"}"#
            )
            .is_listed()
        );
        assert!(!lineage(r#"{"parentThreadId":"a","relationshipToParent":"fork","rootThreadId":"a","sideChat":true}"#).is_listed());
        assert!(!lineage(r#"{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"a","workflowStep":true}"#).is_listed());
    }
}
