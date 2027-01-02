//! `projects.mutate` in own mode: the project commands tern sends, written
//! as upstream writes them.
//!
//! Ported from `project/ProjectService.ts` (`create`, `update`, `delete`,
//! `commit`), `orchestration-v2/ProjectCommands.ts` (`planProjectCommand`),
//! `orchestration-v2/EventSink.ts` (`commitProjectCommand`,
//! `commitRejectedProjectCommand`) and `orchestration-v2/ProjectStore.ts`
//! (`apply`). A command's event, its projection row and its receipt commit
//! in one transaction, and a refused command leaves a rejected receipt, so a
//! retry with the same command id gets the first outcome.
//!
//! `projects.ensureScratch` makes the No project (`scratch::ensure`).
//!
//! Only the fields tern sends are applied: a create's title and folder, a
//! rename, a new folder (`relocate`), new-thread defaults and a delete. Any
//! other field upstream takes is refused with a `ProjectMutationError` and
//! nothing is written. Deleting a project that still has threads waits for
//! thread deletion (PR 7b) and is refused too.

pub mod folders;
pub mod known;
mod relocate;
pub mod scratch;
pub mod write_file;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use crate::folders::Folder;
use crate::relocate::NewFolder;
use tern_protocol::project::FolderRefusal;
use tern_server_projection::enrich::{Available, Enrichment};
use tern_server_store::db::Database;
use tern_server_store::settings::Settings;
use tern_server_store::settings::new_thread_defaults;
use tern_server_threads::threads::{self, Threads};

/// How often reading a project brings its found repositories back in step
/// with the disk (`FOLDER_SYNC_INTERVAL_MS`).
const FOLDER_SYNC_INTERVAL: Duration = Duration::from_secs(30);

/// Fields of upstream's `ProjectMutation` tern does not send, by type.
const NOT_APPLIED: &[(&str, &[&str])] = &[
    (
        "project.create",
        &[
            "createWorkspaceRootIfMissing",
            "defaultModelSelection",
            "scripts",
            "trackedFolders",
        ],
    ),
    (
        "project.update",
        &[
            "defaultModelSelection",
            "autoPull",
            "projectIcon",
            "faviconPath",
            "defaultThreadEnvMode",
            "scripts",
            "trackedFolders",
            "trackFolders",
            "untrackFolders",
            "pinned",
            "archived",
        ],
    ),
    ("project.updateThreadDefaults", &[]),
    ("project.delete", &[]),
];

type DefaultsChanges = Vec<(&'static str, Value)>;

pub struct Projects {
    db: Arc<Database>,
    settings: Arc<Settings>,
    threads: Arc<Threads>,
    /// The repository identities the answer carries, which a create or delete invalidates.
    enrichment: Enrichment,
    /// When each project's folders may next be synced, in milliseconds.
    folder_sync_due: Mutex<HashMap<String, i64>>,
    /// Whether Git said the base folder is in no repository (`scratch::ensure`).
    outside_repository: AtomicBool,
    /// Where Claude Code keeps its config, a folder for each account (`relocate`).
    claude_homes: OnceLock<Box<dyn Fn() -> Vec<PathBuf> + Send + Sync>>,
}

/// A decoded `projects.mutate` input.
#[derive(Debug, Clone)]
pub enum Mutation {
    Create {
        command_id: String,
        project_id: String,
        title: String,
        workspace_root: String,
    },
    Update {
        command_id: String,
        project_id: String,
        title: Option<String>,
        folder: Option<NewFolder>,
        defaults: DefaultsChanges,
    },
    Delete {
        command_id: String,
        project_id: String,
        force: bool,
    },
}

impl Mutation {
    fn command_id(&self) -> &str {
        match self {
            Self::Create { command_id, .. }
            | Self::Update { command_id, .. }
            | Self::Delete { command_id, .. } => command_id,
        }
    }
}

/// A project command as upstream plans it (`ProjectCommand`).
#[derive(Debug, Clone)]
enum Command {
    Create {
        command_id: String,
        project_id: String,
        title: String,
        workspace_root: String,
        tracked_folders: Vec<Folder>,
        /// Only the server gives a project an icon (`scratch::ensure`); tern never sends one.
        icon: Option<Value>,
    },
    MetaUpdate {
        command_id: String,
        project_id: String,
        title: Option<String>,
        workspace_root: Option<String>,
        tracked_folders: Option<Vec<Folder>>,
        defaults: DefaultsChanges,
    },
    Delete {
        command_id: String,
        project_id: String,
    },
}

impl Command {
    fn kind(&self) -> &'static str {
        match self {
            Self::Create { .. } => "project.create",
            Self::MetaUpdate { .. } => "project.meta.update",
            Self::Delete { .. } => "project.delete",
        }
    }

    fn command_id(&self) -> &str {
        match self {
            Self::Create { command_id, .. }
            | Self::MetaUpdate { command_id, .. }
            | Self::Delete { command_id, .. } => command_id,
        }
    }

    fn project_id(&self) -> &str {
        match self {
            Self::Create { project_id, .. }
            | Self::MetaUpdate { project_id, .. }
            | Self::Delete { project_id, .. } => project_id,
        }
    }

    /// The folder whose owner the plan checks.
    fn workspace_root(&self) -> Option<&str> {
        match self {
            Self::Create { workspace_root, .. } => Some(workspace_root),
            Self::MetaUpdate { workspace_root, .. } => workspace_root.as_deref(),
            Self::Delete { .. } => None,
        }
    }
}

/// A `projection_projects` row, with its JSON columns as stored.
#[derive(Debug, Clone)]
struct Row {
    project_id: String,
    title: String,
    workspace_root: String,
    default_model_selection_json: Option<String>,
    default_thread_env_mode: Option<String>,
    auto_pull: bool,
    favicon_path: Option<String>,
    project_icon_json: Option<String>,
    scripts_json: String,
    tracked_folders_json: String,
    pinned_at: Option<String>,
    archived_at: Option<String>,
    created_at: String,
    updated_at: String,
    deleted_at: Option<String>,
    fallback_model_selection_json: Option<String>,
    default_runtime_mode: Option<String>,
}

const ROW_COLUMNS: &str = "project_id, title, workspace_root, default_model_selection_json, \
     default_thread_env_mode, auto_pull, favicon_path, project_icon_json, scripts_json, \
     tracked_folders_json, pinned_at, archived_at, created_at, updated_at, deleted_at, \
     tern_fallback_model_selection_json, tern_default_runtime_mode";

impl Row {
    fn from_sql(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            project_id: row.get(0)?,
            title: row.get(1)?,
            workspace_root: row.get(2)?,
            default_model_selection_json: row.get(3)?,
            default_thread_env_mode: row.get(4)?,
            auto_pull: row.get::<_, i64>(5)? != 0,
            favicon_path: row.get(6)?,
            project_icon_json: row.get(7)?,
            scripts_json: row.get(8)?,
            tracked_folders_json: row.get(9)?,
            pinned_at: row.get(10)?,
            archived_at: row.get(11)?,
            created_at: row.get(12)?,
            updated_at: row.get(13)?,
            deleted_at: row.get(14)?,
            fallback_model_selection_json: row.get(15)?,
            default_runtime_mode: row.get(16)?,
        })
    }

    fn tracked_folders(&self) -> Vec<Folder> {
        folders::from_json_text(&self.tracked_folders_json)
    }

    /// The `Project` upstream answers with, with the repository identity
    /// the enrichment has for it. The favicon upstream finds on disk is not
    /// ported, so only a stored one is sent.
    fn to_project(&self, identity: Value) -> Value {
        let parsed = |text: &Option<String>| {
            text.as_deref()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or(Value::Null)
        };
        let mut project = json!({
            "id": self.project_id,
            "title": self.title,
            "workspaceRoot": self.workspace_root,
            "repositoryIdentity": identity,
            "faviconPath": self.favicon_path,
            "projectIcon": parsed(&self.project_icon_json),
            "defaultModelSelection": parsed(&self.default_model_selection_json),
            "defaultThreadEnvMode": self.default_thread_env_mode,
            "autoPull": self.auto_pull,
            "scripts": serde_json::from_str::<Value>(&self.scripts_json).unwrap_or(json!([])),
            "trackedFolders": serde_json::from_str::<Value>(&self.tracked_folders_json)
                .unwrap_or(json!([])),
            "pinnedAt": self.pinned_at,
            "archivedAt": self.archived_at,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "deletedAt": self.deleted_at,
        });
        if self.fallback_model_selection_json.is_some() {
            project["fallbackModelSelection"] = parsed(&self.fallback_model_selection_json);
        }
        if let Some(mode) = &self.default_runtime_mode {
            project["defaultRuntimeMode"] = json!(mode);
        }
        project
    }
}

/// Why a project command failed (`ProjectServiceError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    NotFound,
    Conflict {
        workspace_root: String,
        conflicting_project_id: String,
    },
    NotEmpty,
    Invalid(String),
    /// `ProjectOperationError`: something failed, not the caller's input.
    /// `cause` is encoded as upstream's RPC encodes an error: its name and
    /// message, or a string.
    Operation {
        operation: &'static str,
        cause: Value,
    },
    /// The project's folder cannot change to the one it was given.
    Folder(FolderRefusal),
    /// Something upstream does that own mode does not apply yet: a field, or
    /// threads with work Rust does not delete yet. Nothing was written.
    NotApplied(String),
}

impl Failure {
    fn operation(operation: &'static str, cause: impl ToString) -> Self {
        Self::Operation {
            operation,
            cause: Value::String(cause.to_string()),
        }
    }

    /// The message `projects.mutate` answers with. Upstream names only a
    /// refusal the caller can act on, and words everything else the same.
    fn message(&self, project_id: &str) -> String {
        match self {
            Self::NotEmpty => format!("Project {project_id} is not empty."),
            Self::Invalid(detail) => detail.clone(),
            Self::Folder(refusal) => refusal_text(refusal),
            Self::NotApplied(what) => format!("tern-server does not apply {what} yet."),
            _ => "Failed to mutate project.".to_owned(),
        }
    }
}

impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Self {
        Self::operation("dispatch-project-command", error)
    }
}

/// What a client that does not know the refusal shows of it.
fn refusal_text(refusal: &FolderRefusal) -> String {
    match refusal {
        FolderRefusal::NotFound { path } => {
            format!("There is no folder at {path}. Move the project's folder first, then pick it.")
        }
        FolderRefusal::NotFolder { path } => format!("{path} is not a folder. Pick a folder."),
        FolderRefusal::HoldsWorktrees { path } => format!(
            "{path} holds a repository's worktrees but is not a checkout itself. Pick one of its \
             worktrees instead."
        ),
        FolderRefusal::Taken { project } => format!(
            "The project \"{project}\" has this folder. Pick another one, or remove that project \
             first."
        ),
        FolderRefusal::ThreadRunning { thread } => format!(
            "The thread \"{thread}\" is running. Wait until it is done or stop it, then try again."
        ),
        FolderRefusal::StepRunning { run } => format!(
            "The workflow \"{run}\" is running a step. Wait until it is done or pause it, then try \
             again."
        ),
        FolderRefusal::TerminalOpen { thread } => match thread {
            Some(thread) => format!(
                "A terminal of the thread \"{thread}\" is open in the project's old folder. Close \
                 it, then try again."
            ),
            None => "A terminal is open in the project's old folder. Close it, then try again."
                .to_owned(),
        },
        FolderRefusal::OtherRepository { is_repository } => if *is_repository {
            "This folder is of another Git repository than the project's."
        } else {
            "This folder is in no Git repository, but the project's was."
        }
        .to_owned(),
        FolderRefusal::Unknown => "The project's folder cannot be changed.".to_owned(),
    }
}

/// Why `plan` refused a command (`ProjectCommandRejection`), as stored in
/// its receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Rejection {
    Invariant {
        command_type: &'static str,
        detail: String,
    },
    MissingProject {
        command_type: &'static str,
        project_id: String,
    },
    WorkspaceConflict {
        workspace_root: String,
        conflicting_project_id: String,
    },
}

impl Rejection {
    fn encode(&self) -> String {
        match self {
            Self::Invariant {
                command_type,
                detail,
            } => json!({
                "_tag": "ProjectCommandInvariantError",
                "commandType": command_type,
                "detail": detail,
            }),
            Self::MissingProject {
                command_type,
                project_id,
            } => json!({
                "_tag": "ProjectCommandMissingProjectError",
                "commandType": command_type,
                "projectId": project_id,
            }),
            Self::WorkspaceConflict {
                workspace_root,
                conflicting_project_id,
            } => json!({
                "_tag": "ProjectWorkspaceConflictError",
                "workspaceRoot": workspace_root,
                "conflictingProjectId": conflicting_project_id,
            }),
        }
        .to_string()
    }

    /// The failure a stored rejection answers with.
    fn failure(error: Option<&str>) -> Failure {
        let decoded: Option<Value> = error.and_then(|error| serde_json::from_str(error).ok());
        let field = |key: &str| {
            decoded
                .as_ref()
                .and_then(|decoded| decoded.get(key))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        match decoded
            .as_ref()
            .and_then(|decoded| decoded.get("_tag"))
            .and_then(Value::as_str)
        {
            Some("ProjectWorkspaceConflictError") => Failure::Conflict {
                workspace_root: field("workspaceRoot").unwrap_or_default(),
                conflicting_project_id: field("conflictingProjectId").unwrap_or_default(),
            },
            Some("ProjectCommandMissingProjectError") => Failure::NotFound,
            Some("ProjectCommandInvariantError") => {
                Failure::Invalid(field("detail").unwrap_or_default())
            }
            _ => Failure::operation(
                "dispatch-project-command",
                error.unwrap_or("The command was previously rejected."),
            ),
        }
    }
}

/// An event `plan` accepted, before the store gives it a sequence.
#[derive(Debug, Clone)]
struct Event {
    event_id: String,
    kind: &'static str,
    project_id: String,
    occurred_at: String,
    command_id: String,
    payload: Value,
}

/// A stored receipt (`ProjectCommandReceiptV2`).
#[derive(Debug, Clone)]
struct Receipt {
    aggregate_kind: String,
    project_id: String,
    command_type: String,
    status: String,
    error: Option<String>,
}

pub use tern_server_wire::time::format_iso;
pub use tern_server_wire::uri::encode_uri_component;

/// `IdAllocatorV2.allocate.event({ commandId })`.
fn new_event_id(command_id: &str) -> String {
    format!(
        "event:command:{}:{}",
        encode_uri_component(command_id),
        uuid::Uuid::new_v4()
    )
}

/// `planProjectCommand`: the event a command makes from the state as it is,
/// or why it is refused.
fn plan(
    command: &Command,
    project: Option<&Row>,
    workspace_owner: Option<&Row>,
    event_id: String,
    now: &str,
) -> Result<Event, Rejection> {
    let active = project.filter(|project| project.deleted_at.is_none());
    let event = |kind, payload| Event {
        event_id: event_id.clone(),
        kind,
        project_id: command.project_id().to_owned(),
        occurred_at: now.to_owned(),
        command_id: command.command_id().to_owned(),
        payload,
    };
    let missing = || Rejection::MissingProject {
        command_type: command.kind(),
        project_id: command.project_id().to_owned(),
    };
    match command {
        Command::Create {
            project_id,
            title,
            workspace_root,
            tracked_folders,
            icon,
            ..
        } => {
            if project.is_some() {
                return Err(Rejection::Invariant {
                    command_type: command.kind(),
                    detail: format!(
                        "Project '{project_id}' already exists and cannot be created twice."
                    ),
                });
            }
            if let Some(owner) = workspace_owner.filter(|owner| owner.project_id != *project_id) {
                return Err(Rejection::WorkspaceConflict {
                    workspace_root: workspace_root.clone(),
                    conflicting_project_id: owner.project_id.clone(),
                });
            }
            let mut payload = json!({
                "projectId": project_id,
                "title": title,
                "workspaceRoot": workspace_root,
                "defaultModelSelection": null,
                "faviconPath": null,
                "projectIcon": icon,
                "scripts": [],
            });
            if !tracked_folders.is_empty() {
                payload["trackedFolders"] =
                    Value::Array(tracked_folders.iter().map(Folder::to_json).collect());
            }
            payload["createdAt"] = json!(now);
            payload["updatedAt"] = json!(now);
            Ok(event("project.created", payload))
        }
        Command::MetaUpdate {
            project_id,
            title,
            workspace_root,
            tracked_folders,
            defaults,
            ..
        } => {
            if active.is_none() {
                return Err(missing());
            }
            if let Some(workspace_root) = workspace_root
                && let Some(owner) = workspace_owner.filter(|owner| owner.project_id != *project_id)
            {
                return Err(Rejection::WorkspaceConflict {
                    workspace_root: workspace_root.clone(),
                    conflicting_project_id: owner.project_id.clone(),
                });
            }
            let mut payload = json!({ "projectId": project_id });
            for (key, value) in defaults {
                payload[*key] = value.clone();
            }
            if let Some(title) = title {
                payload["title"] = json!(title);
            }
            if let Some(workspace_root) = workspace_root {
                payload["workspaceRoot"] = json!(workspace_root);
            }
            if let Some(folders) = tracked_folders {
                payload["trackedFolders"] =
                    Value::Array(folders.iter().map(Folder::to_json).collect());
            }
            payload["updatedAt"] = json!(now);
            Ok(event("project.meta-updated", payload))
        }
        Command::Delete { project_id, .. } => {
            if active.is_none() {
                return Err(missing());
            }
            Ok(event(
                "project.deleted",
                json!({ "projectId": project_id, "deletedAt": now }),
            ))
        }
    }
}

fn read_row(
    transaction: &Transaction<'_>,
    project_id: &str,
    include_deleted: bool,
) -> rusqlite::Result<Option<Row>> {
    let filter = if include_deleted {
        ""
    } else {
        " AND deleted_at IS NULL"
    };
    transaction
        .query_row(
            &format!("SELECT {ROW_COLUMNS} FROM projection_projects WHERE project_id = ?1{filter}"),
            [project_id],
            Row::from_sql,
        )
        .optional()
}

fn live_projects(transaction: &Transaction<'_>) -> rusqlite::Result<Vec<Row>> {
    transaction
        .prepare(&format!(
            "SELECT {ROW_COLUMNS} FROM projection_projects WHERE deleted_at IS NULL \
             ORDER BY created_at ASC, project_id ASC"
        ))?
        .query_map([], Row::from_sql)?
        .collect()
}

/// Whether two paths name one folder, through links.
fn same_folder(a: &Path, b: &Path) -> bool {
    let resolve =
        |path: &Path| tern_server_files::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    resolve(a) == resolve(b)
}

/// `findActiveByWorkspaceRoot`: roots match by exact string.
fn active_owner(
    transaction: &Transaction<'_>,
    workspace_root: &str,
) -> rusqlite::Result<Option<Row>> {
    transaction
        .query_row(
            &format!(
                "SELECT {ROW_COLUMNS} FROM projection_projects \
                 WHERE deleted_at IS NULL AND workspace_root = ?1 \
                 ORDER BY created_at ASC, project_id ASC LIMIT 1"
            ),
            [workspace_root],
            Row::from_sql,
        )
        .optional()
}

fn read_receipt(
    transaction: &Transaction<'_>,
    command_id: &str,
) -> rusqlite::Result<Option<Receipt>> {
    transaction
        .query_row(
            "SELECT aggregate_kind, aggregate_id, command_type, status, error \
             FROM orchestration_command_receipts WHERE command_id = ?1",
            [command_id],
            |row| {
                Ok(Receipt {
                    aggregate_kind: row.get(0)?,
                    project_id: row.get(1)?,
                    command_type: row.get(2)?,
                    status: row.get(3)?,
                    error: row.get(4)?,
                })
            },
        )
        .optional()
}

/// `insertIfAbsent`: whether this command's receipt is the first.
fn insert_receipt(
    transaction: &Transaction<'_>,
    command: &Command,
    accepted_at: &str,
    result_sequence: i64,
    error: Option<&str>,
) -> rusqlite::Result<bool> {
    let status = if error.is_none() {
        "accepted"
    } else {
        "rejected"
    };
    let inserted = transaction.execute(
        "INSERT INTO orchestration_command_receipts \
         (command_id, aggregate_kind, aggregate_id, command_type, accepted_at, result_sequence, status, error) \
         VALUES (?1, 'project', ?2, ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT(command_id) DO NOTHING",
        params![
            command.command_id(),
            command.project_id(),
            command.kind(),
            accepted_at,
            result_sequence,
            status,
            error
        ],
    )?;
    Ok(inserted == 1)
}

/// The receipt an earlier command with this id left, which must be a
/// project command's.
fn existing_receipt(transaction: &Transaction<'_>, command_id: &str) -> Result<Receipt, Failure> {
    read_receipt(transaction, command_id)?
        .filter(|receipt| receipt.aggregate_kind == "project")
        .ok_or_else(|| {
            Failure::operation(
                "dispatch-project-command",
                format!("Command {command_id} was already used by a thread command."),
            )
        })
}

/// `inferActorKind` for a project event, which carries no provider metadata.
fn actor_kind(command_id: &str) -> &'static str {
    if command_id.starts_with("provider:") {
        "provider"
    } else if command_id.starts_with("server:") {
        "server"
    } else {
        "client"
    }
}

/// `appendProjectEvent`: the event's sequence.
fn append(transaction: &Transaction<'_>, event: &Event) -> rusqlite::Result<i64> {
    transaction.query_row(
        "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, stream_version, \
         event_type, occurred_at, command_id, causation_event_id, correlation_id, actor_kind, \
         payload_json, metadata_json, application_event_version) \
         VALUES (?1, 'project', ?2, COALESCE((SELECT stream_version + 1 FROM orchestration_events \
         WHERE aggregate_kind = 'project' AND stream_id = ?2 ORDER BY stream_version DESC LIMIT 1), 0), \
         ?3, ?4, ?5, NULL, ?5, ?6, ?7, '{}', 2) RETURNING sequence",
        params![
            event.event_id,
            event.project_id,
            event.kind,
            event.occurred_at,
            event.command_id,
            actor_kind(&event.command_id),
            event.payload.to_string(),
        ],
        |row| row.get(0),
    )
}

/// `ProjectStoreV2.apply`: the event's change to `projection_projects`.
fn apply(transaction: &Transaction<'_>, event: &Event) -> rusqlite::Result<()> {
    let payload = &event.payload;
    let text = |key: &str| payload.get(key).and_then(Value::as_str).map(str::to_owned);
    if event.kind == "project.created" {
        let folders = payload
            .get("trackedFolders")
            .cloned()
            .unwrap_or_else(|| json!([]));
        transaction.execute(
            "INSERT INTO projection_projects (project_id, title, has_custom_title, workspace_root, \
             default_model_selection_json, default_thread_env_mode, auto_pull, favicon_path, \
             project_icon_json, scripts_json, tracked_folders_json, pinned_at, archived_at, \
             created_at, updated_at, deleted_at) \
             VALUES (?1, ?2, 0, ?3, NULL, NULL, 0, NULL, ?4, ?5, ?6, NULL, NULL, ?7, ?8, NULL)",
            params![
                event.project_id,
                text("title"),
                text("workspaceRoot"),
                payload
                    .get("projectIcon")
                    .filter(|icon| !icon.is_null())
                    .map(Value::to_string),
                payload["scripts"].to_string(),
                folders.to_string(),
                text("createdAt"),
                text("updatedAt"),
            ],
        )?;
        return Ok(());
    }
    if read_row(transaction, &event.project_id, true)?.is_none() {
        return Ok(());
    }
    if event.kind == "project.deleted" {
        transaction.execute(
            "UPDATE projection_projects SET deleted_at = ?2, updated_at = ?2 WHERE project_id = ?1",
            params![event.project_id, text("deletedAt")],
        )?;
        return Ok(());
    }
    if let Some(title) = text("title") {
        transaction.execute(
            "UPDATE projection_projects SET title = ?2, has_custom_title = 1 WHERE project_id = ?1",
            params![event.project_id, title],
        )?;
    }
    if let Some(workspace_root) = text("workspaceRoot") {
        transaction.execute(
            "UPDATE projection_projects SET workspace_root = ?2 WHERE project_id = ?1",
            params![event.project_id, workspace_root],
        )?;
    }
    if let Some(folders) = payload.get("trackedFolders") {
        transaction.execute(
            "UPDATE projection_projects SET tracked_folders_json = ?2 WHERE project_id = ?1",
            params![event.project_id, folders.to_string()],
        )?;
    }
    for (key, column, is_json) in [
        (
            "defaultModelSelection",
            "default_model_selection_json",
            true,
        ),
        ("defaultThreadEnvMode", "default_thread_env_mode", false),
        (
            "fallbackModelSelection",
            "tern_fallback_model_selection_json",
            true,
        ),
        ("defaultRuntimeMode", "tern_default_runtime_mode", false),
    ] {
        if let Some(value) = payload.get(key) {
            let stored = if is_json {
                (!value.is_null()).then(|| value.to_string())
            } else {
                value.as_str().map(str::to_owned)
            };
            transaction.execute(
                &format!("UPDATE projection_projects SET {column} = ?2 WHERE project_id = ?1"),
                params![event.project_id, stored],
            )?;
        }
    }
    transaction.execute(
        "UPDATE projection_projects SET updated_at = ?2 WHERE project_id = ?1",
        params![event.project_id, text("updatedAt")],
    )?;
    Ok(())
}

/// `latestApplicationSequence`.
fn latest_application_sequence(transaction: &Transaction<'_>) -> rusqlite::Result<i64> {
    transaction.query_row(
        "SELECT COALESCE(MAX(sequence), 0) FROM orchestration_events \
         INDEXED BY idx_orchestration_events_application_high_water \
         WHERE aggregate_kind = 'project' \
           OR (application_event_version = 2 AND aggregate_kind = 'thread')",
        [],
        |row| row.get(0),
    )
}

/// Decides a command from the row as it is in the transaction; `None`
/// commits nothing.
type Refine = dyn Fn(Option<&Row>) -> Option<Command>;

/// What else changes with an accepted command, in its transaction. `Err` undoes the command too.
type Along<'a> = dyn Fn(&Transaction<'_>) -> Result<(), Failure> + 'a;

/// What `commit` did.
#[derive(Debug, PartialEq, Eq)]
enum Committed {
    /// The command's receipt says it was accepted, now or earlier.
    Accepted,
    /// `refine` chose to commit nothing.
    Nothing,
}

impl Projects {
    pub fn new(
        db: Arc<Database>,
        settings: Arc<Settings>,
        threads: Arc<Threads>,
        enrichment: Enrichment,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            settings,
            threads,
            enrichment,
            folder_sync_due: Mutex::default(),
            outside_repository: AtomicBool::default(),
            claude_homes: OnceLock::new(),
        })
    }

    /// `projects.writeFile`: writes the file in a folder the server knows,
    /// never over the files of `server`, whose worktrees folders (the
    /// current one and the base folder's former one) count as known, with
    /// `home` for `~` in the settings. `None` for a payload upstream's schema
    /// refuses. It blocks, so call it off the async threads.
    pub fn write_file(
        &self,
        payload: &Value,
        server: &tern_server_files::ServerPaths,
        home: &str,
    ) -> Option<Result<write_file::Written, Value>> {
        let worktrees_dir = server.worktrees_dir();
        let former_worktrees_dir = server.former_worktrees_dir();
        let former_scratch_dir = server.former_scratch_dir();
        let input = write_file::Input::decode(payload)?;
        let settings = self.settings.current();
        let known = self
            .db
            .read(|transaction| {
                known::Workspaces::read(
                    transaction,
                    &settings,
                    &worktrees_dir,
                    &former_worktrees_dir,
                    &former_scratch_dir,
                    home,
                )
            })
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "could not read the folders files may be written in");
                known::Workspaces::default()
            });
        Some(write_file::write(
            &input,
            &known,
            server,
            known::list_worktrees,
        ))
    }

    /// `projects.mutate`: the project as it is after the command, or a
    /// `ProjectMutationError`.
    pub async fn mutate(self: &Arc<Self>, input: &Value) -> Result<Value, Value> {
        let mut mutation = decode(input)?;
        let mut folder_change = None;
        if let Mutation::Update {
            command_id,
            project_id,
            title,
            folder: folder @ Some(_),
            ..
        } = &mut mutation
            && let Some(folder) = folder.take()
        {
            let changed = self
                .change_folder(command_id, project_id, title.as_deref(), &folder)
                .await
                .map_err(|failure| error(command_id, project_id, &failure))?;
            folder_change = Some(changed.unwrap_or_default());
        }
        let this = self.clone();
        let blocking = mutation.clone();
        let outcome = tokio::task::spawn_blocking(move || this.run(&blocking))
            .await
            .unwrap_or_else(|error| Err(Failure::operation("dispatch-project-command", error)));
        let (project_id, clear_overrides) = match &mutation {
            Mutation::Delete { project_id, .. } => (project_id, true),
            Mutation::Create { project_id, .. } | Mutation::Update { project_id, .. } => {
                (project_id, false)
            }
        };
        match outcome {
            Ok((mut project, first_delete)) => {
                if let Some(change) = folder_change {
                    project["folderChange"] = json!(change);
                }
                if clear_overrides && first_delete {
                    self.settings.clear_project_overrides(project_id).await;
                }
                Ok(project)
            }
            Err(failure) => Err(error(mutation.command_id(), project_id, &failure)),
        }
    }

    /// The command's work, off the async threads: the project after it, and
    /// whether it was the project's first delete.
    fn run(self: &Arc<Self>, mutation: &Mutation) -> Result<(Value, bool), Failure> {
        let mut first_delete = false;
        let project_id = match mutation {
            Mutation::Create {
                command_id,
                project_id,
                title,
                workspace_root,
            } => {
                let root = normalize_workspace_root(workspace_root)?;
                if folders::is_worktree_container(Path::new(&root)) {
                    return Err(Failure::Invalid(format!(
                        "{root} holds a repository's worktrees but is not a checkout itself. \
                         Add one of its worktrees as the project instead."
                    )));
                }
                let tracked_folders = folders::merge(&folders::discover(&root), &[]);
                self.commit(
                    Command::Create {
                        command_id: command_id.clone(),
                        project_id: project_id.clone(),
                        title: title.clone(),
                        workspace_root: root.clone(),
                        tracked_folders,
                        icon: None,
                    },
                    None,
                )?;
                self.enrichment.invalidate([root.as_str()]);
                project_id
            }
            Mutation::Update {
                command_id,
                project_id,
                title,
                defaults,
                folder: _,
            } => {
                if self.read(project_id, false)?.is_none() {
                    return Err(Failure::NotFound);
                }
                self.commit(
                    Command::MetaUpdate {
                        command_id: command_id.clone(),
                        project_id: project_id.clone(),
                        title: title.clone(),
                        workspace_root: None,
                        tracked_folders: None,
                        defaults: defaults.clone(),
                    },
                    None,
                )?;
                project_id
            }
            Mutation::Delete {
                command_id,
                project_id,
                force,
            } => {
                let Some(existing) = self.read(project_id, true)? else {
                    return Err(Failure::NotFound);
                };
                first_delete = existing.deleted_at.is_none();
                if first_delete {
                    self.delete_threads(command_id, project_id, *force)?;
                }
                self.commit(
                    Command::Delete {
                        command_id: command_id.clone(),
                        project_id: project_id.clone(),
                    },
                    None,
                )?;
                self.enrichment
                    .invalidate([existing.workspace_root.as_str()]);
                project_id
            }
        };
        let row = self.read(project_id, true)?.ok_or_else(|| {
            Failure::operation(
                "read-project",
                "The accepted project command did not produce a project row.",
            )
        })?;
        self.sync_folders_later(&row);
        // `hydrate`: a project not deleted asks for a lookup as it is read.
        let available = if row.deleted_at.is_none() {
            self.enrichment.get_available(&row.workspace_root)
        } else {
            self.enrichment.peek(&row.workspace_root)
        };
        let identity = match available {
            Available::Known { identity, .. } => identity,
            Available::Unsure => Value::Null,
        };
        Ok((row.to_project(identity), first_delete))
    }

    fn read(&self, project_id: &str, include_deleted: bool) -> Result<Option<Row>, Failure> {
        self.db
            .read(|transaction| read_row(transaction, project_id, include_deleted))
            .map_err(|error| Failure::operation("read-project", error))
    }

    /// `deleteChildThreads`: a project's threads, archived ones too, are
    /// deleted before it, newest first, and only when `force` is set. Own mode
    /// deletes them all in one transaction, or none when one holds something
    /// it does not delete yet; their effects then run as each thread's do.
    fn delete_threads(
        &self,
        command_id: &str,
        project_id: &str,
        force: bool,
    ) -> Result<(), Failure> {
        let deleted = self.db.write(|transaction| {
            let threads = threads::project_threads(transaction, project_id)
                .map_err(|error| Failure::operation("list-threads", error))?;
            if threads.is_empty() {
                return Ok(threads);
            }
            if !force {
                return Err(Failure::NotEmpty);
            }
            match threads::delete_project_threads(transaction, command_id, project_id, &threads) {
                Ok(Ok(())) => Ok(threads),
                Ok(Err(threads::CascadeRefusal::NotApplied(what))) => {
                    Err(Failure::NotApplied(what))
                }
                Ok(Err(threads::CascadeRefusal::Failed(cause))) => {
                    Err(Failure::operation("delete-thread", cause))
                }
                Err(error) => Err(Failure::operation("delete-thread", error)),
            }
        })?;
        for thread_id in &deleted {
            self.threads.run_effects_later(thread_id);
        }
        Ok(())
    }

    /// `ProjectService.commit`: plans the command against the row as it is
    /// and commits its event, projection and receipt, or a rejected receipt,
    /// in one transaction. A command id used before answers with the first
    /// outcome.
    fn commit(&self, initial: Command, refine: Option<&Refine>) -> Result<Committed, Failure> {
        self.commit_with(initial, refine, None)
    }

    /// [`Self::commit`], with what changes along when this call commits the command.
    fn commit_with(
        &self,
        initial: Command,
        refine: Option<&Refine>,
        along: Option<&Along<'_>>,
    ) -> Result<Committed, Failure> {
        let project_id = initial.project_id().to_owned();
        let receipt = self.db.write(|transaction| {
            let project = read_row(transaction, &project_id, true)?;
            let command = match refine {
                None => initial.clone(),
                Some(refine) => match refine(project.as_ref()) {
                    Some(command) => command,
                    None => return Ok(None),
                },
            };
            let owner = match command.workspace_root() {
                Some(root) => active_owner(transaction, root)?,
                None => None,
            };
            let now = format_iso(Timestamp::now());
            let event_id = new_event_id(command.command_id());
            match plan(&command, project.as_ref(), owner.as_ref(), event_id, &now) {
                Ok(event) => {
                    if !insert_receipt(transaction, &command, &now, 0, None)? {
                        return existing_receipt(transaction, command.command_id()).map(Some);
                    }
                    let sequence = append(transaction, &event)?;
                    apply(transaction, &event)?;
                    if let Some(along) = along {
                        along(transaction)?;
                    }
                    transaction.execute(
                        "UPDATE orchestration_command_receipts SET result_sequence = ?2 \
                         WHERE command_id = ?1",
                        params![command.command_id(), sequence],
                    )?;
                }
                Err(rejection) => {
                    let sequence = latest_application_sequence(transaction)?;
                    let error = rejection.encode();
                    if !insert_receipt(transaction, &command, &now, sequence, Some(&error))? {
                        return existing_receipt(transaction, command.command_id()).map(Some);
                    }
                }
            }
            Ok(read_receipt(transaction, command.command_id())?)
        })?;
        let Some(receipt) = receipt else {
            return Ok(Committed::Nothing);
        };
        if receipt.project_id != project_id || receipt.command_type != initial.kind() {
            return Err(Failure::operation(
                "dispatch-project-command",
                format!(
                    "Command {} was already used by {} for {}.",
                    initial.command_id(),
                    receipt.command_type,
                    receipt.project_id
                ),
            ));
        }
        if receipt.status == "accepted" {
            return Ok(Committed::Accepted);
        }
        Err(Rejection::failure(receipt.error.as_deref()))
    }

    /// `syncFolders`: when the found repositories differ from the stored
    /// list, a `project.meta.update` brings it back in step, at most every
    /// 30 s per project. Upstream starts it whenever it reads a project.
    fn sync_folders_later(self: &Arc<Self>, row: &Row) {
        if row.deleted_at.is_some() {
            return;
        }
        let now = Timestamp::now().as_millisecond();
        {
            let mut due = self
                .folder_sync_due
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if due.get(&row.project_id).is_some_and(|due| *due > now) {
                return;
            }
            due.insert(
                row.project_id.clone(),
                now + FOLDER_SYNC_INTERVAL.as_millis() as i64,
            );
        }
        let this = self.clone();
        let row = row.clone();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn_blocking(move || {
            if let Err(failure) = this.sync_folders(&row, now) {
                tracing::warn!(project = row.project_id, ?failure, "folder sync failed");
            }
        });
    }

    fn sync_folders(&self, row: &Row, now: i64) -> Result<(), Failure> {
        let discovered = folders::discover(&row.workspace_root);
        let stored = row.tracked_folders();
        if folders::same(&folders::merge(&discovered, &stored), &stored) {
            return Ok(());
        }
        let command_id = format!("project-folders:{}:{now}", row.project_id);
        let project_id = row.project_id.clone();
        let workspace_root = row.workspace_root.clone();
        let initial = Command::MetaUpdate {
            command_id: command_id.clone(),
            project_id: project_id.clone(),
            title: None,
            workspace_root: None,
            tracked_folders: None,
            defaults: Vec::new(),
        };
        // `row` was read before the scan: an update since may have changed
        // what the project tracks.
        let refine = move |current: Option<&Row>| {
            let current = current?;
            if current.deleted_at.is_some() || current.workspace_root != workspace_root {
                return None;
            }
            let stored = current.tracked_folders();
            let tracked = folders::merge(&discovered, &stored);
            (!folders::same(&tracked, &stored)).then(|| Command::MetaUpdate {
                command_id: command_id.clone(),
                project_id: project_id.clone(),
                title: None,
                workspace_root: None,
                tracked_folders: Some(tracked),
                defaults: Vec::new(),
            })
        };
        self.commit(initial, Some(&refine)).map(|_| ())
    }
}

/// `WorkspacePaths.normalizeWorkspaceRoot`: the folder as an absolute path,
/// which must exist and be a folder.
fn normalize_workspace_root(workspace_root: &str) -> Result<String, Failure> {
    let normalized = folders::resolve(&folders::expand_home(
        workspace_root.trim(),
        &folders::home(),
    ));
    let path = normalized.display();
    let (name, message) = match std::fs::metadata(&normalized) {
        Ok(metadata) if metadata.is_dir() => return Ok(normalized.to_string_lossy().into_owned()),
        Ok(_) => (
            "WorkspaceRootNotDirectoryError",
            format!("Workspace root is not a directory: {path}"),
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (
            "WorkspaceRootNotExistsError",
            format!("Workspace root does not exist: {path}"),
        ),
        Err(error) => (
            "WorkspaceRootStatFailedError",
            format!("Could not read workspace root {path}: {error}"),
        ),
    };
    Err(Failure::Operation {
        operation: "normalize-workspace",
        cause: json!({ "name": name, "message": message }),
    })
}

/// Decodes the input as upstream's schema does (strings trimmed, ids and
/// titles not blank), refusing the fields own mode does not apply. A
/// malformed input fails the call with a `ProjectMutationError` too.
fn decode(input: &Value) -> Result<Mutation, Value> {
    let Some(object) = input.as_object() else {
        return Err(decode_error("", "The input is not an object."));
    };
    let command_id = trimmed(object, "commandId").unwrap_or_default();
    let fail = |message: &str| Err(decode_error(&command_id, message));
    let Some(kind) = object.get("type").and_then(Value::as_str) else {
        return fail("The input has no type.");
    };
    let Some((_, not_applied)) = NOT_APPLIED.iter().find(|(name, _)| *name == kind) else {
        return fail(&format!("Unknown project mutation type {kind}."));
    };
    if let Some(field) = not_applied
        .iter()
        .find(|field| object.contains_key(**field))
    {
        let failure = Failure::NotApplied(format!("`{field}`"));
        let project_id = trimmed(object, "projectId").unwrap_or_default();
        return Err(error(&command_id, &project_id, &failure));
    }
    let (Some(_), Some(project_id)) = (
        Some(&command_id).filter(|id| !id.is_empty()),
        trimmed(object, "projectId").filter(|id| !id.is_empty()),
    ) else {
        return fail("A project mutation needs a commandId and a projectId.");
    };
    let required = |key: &str| trimmed(object, key).filter(|value| !value.is_empty());
    Ok(match kind {
        "project.create" => {
            let (Some(title), Some(workspace_root)) =
                (required("title"), required("workspaceRoot"))
            else {
                return fail("A project needs a title and a workspaceRoot.");
            };
            Mutation::Create {
                command_id,
                project_id,
                title,
                workspace_root,
            }
        }
        "project.update" => {
            let title = match object.get("title") {
                None => None,
                Some(_) => match required("title") {
                    Some(title) => Some(title),
                    None => return fail("A project title cannot be blank."),
                },
            };
            let folder = match object.get("workspaceRoot") {
                None => None,
                Some(_) => match required("workspaceRoot") {
                    Some(workspace_root) => Some(NewFolder {
                        workspace_root,
                        allow_other_repository: object.get("allowOtherRepository")
                            == Some(&Value::Bool(true)),
                    }),
                    None => return fail("A project's folder cannot be blank."),
                },
            };
            Mutation::Update {
                command_id,
                project_id,
                title,
                folder,
                defaults: Vec::new(),
            }
        }
        "project.updateThreadDefaults" => {
            let Some(patch) = object.get("defaults").and_then(Value::as_object) else {
                return fail("Project thread defaults must be an object.");
            };
            let defaults = match decode_defaults(patch) {
                Ok(defaults) => defaults,
                Err(message) => return fail(message),
            };
            Mutation::Update {
                command_id,
                project_id,
                title: None,
                folder: None,
                defaults,
            }
        }
        _ => {
            let force = match object.get("force") {
                None => false,
                Some(Value::Bool(force)) => *force,
                Some(_) => return fail("force is not a boolean."),
            };
            Mutation::Delete {
                command_id,
                project_id,
                force,
            }
        }
    })
}

fn decode_defaults(patch: &Map<String, Value>) -> Result<DefaultsChanges, &'static str> {
    let mut changes = new_thread_defaults::changes(patch)?;
    if changes.is_empty() || changes.len() != patch.len() {
        return Err("Supply only fields for new-thread defaults.");
    }
    for (key, value) in &mut changes {
        if matches!(*key, "defaultModelSelection" | "fallbackModelSelection") && !value.is_null() {
            *value = tern_server_projection::shell::project::normalize_model_selection(value)
                .ok_or("The model selection has an invalid instance or option.")?;
        }
    }
    Ok(changes)
}

fn trimmed(object: &Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(|value| value.trim().to_owned())
}

fn decode_error(command_id: &str, message: &str) -> Value {
    json!({
        "_tag": "ProjectMutationError",
        "commandId": command_id,
        "message": message,
    })
}

/// A `ProjectMutationError` as `projects.mutate` answers it, with the
/// service error as its `cause` the way upstream's RPC encodes an error.
fn error(command_id: &str, project_id: &str, failure: &Failure) -> Value {
    let cause = match failure {
        Failure::NotFound => json!({
            "name": "ProjectNotFoundError",
            "message": format!("Project {project_id} was not found."),
        }),
        Failure::Conflict {
            workspace_root,
            conflicting_project_id,
        } => json!({
            "name": "ProjectConflictError",
            "message": format!(
                "Workspace {workspace_root} already belongs to project {conflicting_project_id}."
            ),
        }),
        Failure::NotEmpty => json!({
            "name": "ProjectNotEmptyError",
            "message": failure.message(project_id),
        }),
        Failure::Invalid(detail) => json!({ "name": "ProjectInvalidError", "message": detail }),
        Failure::Operation { operation, cause } => json!({
            "name": "ProjectOperationError",
            "message": format!("Project operation '{operation}' failed for {project_id}."),
            "cause": cause,
        }),
        Failure::NotApplied(_) | Failure::Folder(_) => Value::Null,
    };
    let mut error = json!({
        "_tag": "ProjectMutationError",
        "commandId": command_id,
        "message": failure.message(project_id),
    });
    if !cause.is_null() {
        error["cause"] = cause;
    }
    if let Failure::Folder(refusal) = failure {
        error["folderRefusal"] = json!(refusal);
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_ids_encode_the_command_id_as_upstream_does() {
        let id = new_event_id("a b/c:d");
        assert!(id.starts_with("event:command:a%20b%2Fc%3Ad:"), "{id}");
    }

    #[test]
    fn fields_tern_does_not_send_are_refused() {
        let refused = decode(&json!({
            "type": "project.update",
            "commandId": "c",
            "projectId": "p",
            "pinned": true,
        }))
        .unwrap_err();
        assert_eq!(refused["_tag"], "ProjectMutationError");
        assert_eq!(refused["commandId"], "c");
    }

    pub(crate) fn projects() -> (tempfile::TempDir, Arc<Projects>) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open(&dir.path().join("userdata")).unwrap());
        let settings = Settings::open(dir.path().join("userdata/settings.json"));
        std::fs::create_dir(dir.path().join("work")).unwrap();
        let legacy = tern_server_projection::legacy::Legacy::new(db.clone());
        let viewers = Arc::default();
        let turns = tern_server_threads::turns::Turns::new(db.clone(), settings.clone(), viewers);
        let assets = tern_server_assets::Assets::new(dir.path(), &dir.path().join("userdata"));
        let threads = Threads::new(
            db.clone(),
            legacy,
            dir.path().join("userdata"),
            turns,
            assets,
            Arc::new(tern_server_vcs::worktrees::Worktrees::new(
                dir.path().join("worktrees").display().to_string(),
                dir.path().display().to_string(),
            )),
        );
        let enrichment = Enrichment::new(tern_server_projection::enrich::Settled(
            tern_server_projection::identity::Tools::system(),
            None,
        ))
        .unwrap();
        (dir, Projects::new(db, settings, threads, enrichment))
    }

    fn create(dir: &tempfile::TempDir) -> Value {
        json!({
            "type": "project.create",
            "commandId": "c-create",
            "projectId": "p",
            "title": "Work",
            "workspaceRoot": dir.path().join("work"),
        })
    }

    /// Files may be written in worktrees under `~/.tern/worktrees`, where new ones go, and under
    /// the base folder's `worktrees`, where threads made them before; not in a stranger folder.
    #[test]
    fn files_are_written_in_the_current_and_former_worktrees_folders() {
        let (dir, projects) = projects();
        let base = dir.path();
        let home = base.join("home");
        let server = tern_server_files::ServerPaths::own(base, &base.join("userdata"), Some(&home));
        let folders = [
            home.join(".tern/worktrees/repo/feature"),
            base.join("worktrees/repo/older"),
            base.join("stranger"),
        ];
        let written: Vec<bool> = folders
            .iter()
            .map(|folder| {
                std::fs::create_dir_all(folder).unwrap();
                let payload = json!({
                    "cwd": folder,
                    "relativePath": "notes.md",
                    "contents": "tern",
                });
                let home = home.display().to_string();
                projects
                    .write_file(&payload, &server, &home)
                    .unwrap()
                    .is_ok()
            })
            .collect();
        assert_eq!(written, [true, true, false]);
        assert_eq!(
            std::fs::read_to_string(folders[1].join("notes.md")).unwrap(),
            "tern"
        );
    }

    fn count(projects: &Projects, table: &str) -> i64 {
        projects
            .db
            .read(|tx| {
                tx.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
            })
            .unwrap()
    }

    #[tokio::test]
    async fn the_event_projection_and_receipt_commit_together() {
        let (dir, projects) = projects();
        projects
            .db
            .write(|tx| {
                tx.execute_batch(
                    "CREATE TRIGGER refuse BEFORE INSERT ON projection_projects \
                     BEGIN SELECT RAISE(ABORT, 'refused'); END;",
                )
            })
            .unwrap();
        let failed = projects.mutate(&create(&dir)).await.unwrap_err();
        assert_eq!(failed["message"], "Failed to mutate project.");
        for table in [
            "orchestration_events",
            "orchestration_command_receipts",
            "projection_projects",
        ] {
            assert_eq!(count(&projects, table), 0, "{table}");
        }
        projects
            .db
            .write(|tx| tx.execute_batch("DROP TRIGGER refuse;"))
            .unwrap();
        // Nothing of the failed attempt stands in the way of a retry.
        let created = projects.mutate(&create(&dir)).await.unwrap();
        assert_eq!(created["title"], "Work");
        assert_eq!(count(&projects, "orchestration_events"), 1);
    }

    #[tokio::test]
    async fn a_project_with_threads_is_deleted_after_them_only_when_forced() {
        let (dir, projects) = projects();
        projects.mutate(&create(&dir)).await.unwrap();
        let payload = r#"{"createdBy":"user","creationSource":"web","id":"t","projectId":"p","title":"Thread","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
        projects
            .db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
                     default_provider, runtime_mode, interaction_mode, created_at, updated_at, payload_json) \
                     VALUES ('t', 'p', 'Thread', 'codex', 'full-access', 'default', \
                     '2026-12-02T07:56:46.080Z', '2026-12-02T07:56:46.080Z', ?1)",
                    [payload],
                )
            })
            .unwrap();
        let delete = |force| json!({ "type": "project.delete", "commandId": "c-delete", "projectId": "p", "force": force });
        let not_empty = projects.mutate(&delete(false)).await.unwrap_err();
        assert_eq!(not_empty["message"], "Project p is not empty.");
        // It left no receipt, so the same command id works with force.
        assert_eq!(count(&projects, "orchestration_command_receipts"), 1);
        projects.mutate(&delete(true)).await.unwrap();
        let (thread_receipt, deleted): (String, bool) = projects
            .db
            .read(|tx| {
                tx.query_row(
                    "SELECT (SELECT command_id FROM orchestration_command_receipts \
                     WHERE aggregate_kind = 'thread'), \
                     (SELECT deleted_at IS NOT NULL FROM orchestration_v2_projection_threads)",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .unwrap();
        assert_eq!(thread_receipt, "c-delete:delete-thread:t");
        assert!(deleted);
        // The project's create, the thread's delete, then the project's delete.
        assert_eq!(count(&projects, "orchestration_events"), 3);
    }

    #[test]
    fn inputs_are_trimmed_as_upstream_decodes_them() {
        let Ok(Mutation::Create { title, .. }) = decode(&json!({
            "type": "project.create",
            "commandId": "c",
            "projectId": "p",
            "title": "  Demo ",
            "workspaceRoot": "/tmp",
        })) else {
            panic!("a create decodes");
        };
        assert_eq!(title, "Demo");
    }
}
