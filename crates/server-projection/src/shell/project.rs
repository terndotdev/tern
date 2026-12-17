//! Project shells: `ProjectStoreV2.listShells` (`orchestration-v2/ProjectStore.ts`) reads
//! `projection_projects` with `ProjectDbRow`, `toShell` builds the shell, and the wire encodes it
//! with `OrchestrationProjectShell` (`packages/contracts/src/orchestrationProject.ts`).

use rusqlite::Row;
use serde_json::{Map, Value};

use super::rows::Cell;
use super::schemas::{MODEL_SELECTION, PROJECT_SCRIPT, project_icon, tracked_folders};
use super::thread::{Unported, exact_json};
use tern_server_store::Snapshot;
use tern_server_wire::schema::{Kind, TRIMMED, encode};

/// A project shell without its repository identity, which enrichment adds.
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub id: String,
    pub workspace_root: String,
    /// The shell's fields before `repositoryIdentity`.
    before_identity: Map<String, Value>,
    /// And after it.
    after_identity: Map<String, Value>,
}

impl Project {
    /// The shell as upstream sends it, with `identity` as its `repositoryIdentity`.
    pub fn shell(&self, identity: &Value) -> Value {
        let mut shell = self.before_identity.clone();
        shell.insert("repositoryIdentity".to_owned(), identity.clone());
        shell.extend(self.after_identity.clone());
        Value::Object(shell)
    }
}

/// `projection_projects` as `selectRows` reads it.
#[derive(Debug, Clone)]
pub struct ProjectRow {
    project_id: Cell,
    title: Cell,
    has_custom_title: Cell,
    workspace_root: Cell,
    default_model_selection: Cell,
    default_thread_env_mode: Cell,
    auto_pull: Cell,
    favicon_path: Cell,
    project_icon: Cell,
    scripts: Cell,
    tracked_folders: Cell,
    pinned_at: Cell,
    archived_at: Cell,
    created_at: Cell,
    updated_at: Cell,
    fallback_model_selection: Cell,
    default_runtime_mode: Cell,
}

impl ProjectRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        let cell = |index| super::rows::read_cell(row, index);
        Ok(Self {
            project_id: cell(0)?,
            title: cell(1)?,
            has_custom_title: cell(2)?,
            workspace_root: cell(3)?,
            default_model_selection: cell(4)?,
            default_thread_env_mode: cell(5)?,
            auto_pull: cell(6)?,
            favicon_path: cell(7)?,
            project_icon: cell(8)?,
            scripts: cell(9)?,
            tracked_folders: cell(10)?,
            pinned_at: cell(11)?,
            archived_at: cell(12)?,
            created_at: cell(13)?,
            updated_at: cell(14)?,
            fallback_model_selection: cell(15)?,
            default_runtime_mode: cell(16)?,
        })
    }
}

const COLUMNS: &str = "SELECT
        project_id AS \"projectId\",
        title,
        has_custom_title AS \"hasCustomTitle\",
        workspace_root AS \"workspaceRoot\",
        default_model_selection_json AS \"defaultModelSelection\",
        default_thread_env_mode AS \"defaultThreadEnvMode\",
        auto_pull AS \"autoPull\",
        favicon_path AS \"faviconPath\",
        project_icon_json AS \"projectIcon\",
        scripts_json AS \"scripts\",
        tracked_folders_json AS \"trackedFolders\",
        pinned_at AS \"pinnedAt\",
        archived_at AS \"archivedAt\",
        created_at AS \"createdAt\",
        updated_at AS \"updatedAt\",
        tern_fallback_model_selection_json,
        tern_default_runtime_mode
      FROM projection_projects";

/// `listShells()`: every project not deleted, oldest first.
pub fn rows(snapshot: &Snapshot<'_>) -> rusqlite::Result<Vec<ProjectRow>> {
    let mut statement = snapshot.prepare_cached(&format!(
        "{COLUMNS}\n      WHERE deleted_at IS NULL\n      ORDER BY created_at ASC, project_id ASC"
    ))?;
    let rows = statement.query_map([], ProjectRow::read)?;
    rows.collect()
}

/// `getShell(projectId)`: the project when it is not deleted.
pub fn row(snapshot: &Snapshot<'_>, project_id: &str) -> rusqlite::Result<Option<ProjectRow>> {
    let mut statement = snapshot.prepare_cached(&format!(
        "{COLUMNS}\n      WHERE deleted_at IS NULL AND project_id = ?1\n      ORDER BY created_at ASC, project_id ASC"
    ))?;
    let mut rows = statement.query_map([project_id], ProjectRow::read)?;
    rows.next().transpose()
}

fn text(cell: &Cell) -> Result<&str, Unported> {
    match cell {
        Cell::Text(text) => Ok(text),
        _ => Err(Unported::Invalid),
    }
}

fn nullable_text(cell: &Cell) -> Result<Option<&str>, Unported> {
    cell.text().ok_or(Unported::Invalid)
}

/// `Schema.BooleanFromBit`: 0 or 1.
fn bit(cell: &Cell) -> Result<Value, Unported> {
    match cell {
        Cell::Integer(0) => Ok(Value::Bool(false)),
        Cell::Integer(1) => Ok(Value::Bool(true)),
        _ => Err(Unported::Invalid),
    }
}

fn valid(value: Option<Value>) -> Result<Value, Unported> {
    value.ok_or(Unported::Invalid)
}

/// A JSON column read with `Schema.fromJsonString`, then encoded with `kind`.
fn json_column(
    cell: &Cell,
    encode_value: impl Fn(&Value) -> Option<Value>,
) -> Result<Value, Unported> {
    valid(encode_value(&exact_json(text(cell)?)?))
}

pub fn normalize_model_selection(value: &Value) -> Option<Value> {
    encode(&MODEL_SELECTION, value)
}

/// `project`, with a refusal logged by the row's id.
pub fn read(row: &ProjectRow) -> Result<Project, Unported> {
    project(row).inspect_err(|why| {
        let id = row.project_id.text().flatten().unwrap_or_default();
        super::refused("projection_projects", id, *why);
    })
}

/// The row decoded as `ProjectDbRow`, passed through `toShell`, and encoded for the wire.
pub fn project(row: &ProjectRow) -> Result<Project, Unported> {
    let id = match encode(&TRIMMED, &Value::String(text(&row.project_id)?.to_owned())) {
        Some(Value::String(id)) => id,
        _ => return Err(Unported::Invalid),
    };
    // The row holds plain strings; the wire's `TrimmedNonEmptyString` trims them as it encodes.
    let trimmed = |cell: &Cell| valid(encode(&TRIMMED, &Value::String(text(cell)?.to_owned())));
    let workspace_root = trimmed(&row.workspace_root)?;
    // Enrichment is keyed by the row's own text; one that the wire would trim is refused.
    if workspace_root != Value::String(text(&row.workspace_root)?.to_owned()) {
        return Err(Unported::Invalid);
    }
    let mut before = Map::new();
    before.insert("id".to_owned(), Value::String(id.clone()));
    before.insert("title".to_owned(), trimmed(&row.title)?);
    before.insert("hasCustomTitle".to_owned(), bit(&row.has_custom_title)?);
    before.insert("workspaceRoot".to_owned(), workspace_root.clone());

    let mut after = Map::new();
    after.insert(
        "defaultModelSelection".to_owned(),
        match row.default_model_selection {
            Cell::Null => Value::Null,
            ref cell => json_column(cell, normalize_model_selection)?,
        },
    );
    after.insert(
        "defaultThreadEnvMode".to_owned(),
        match nullable_text(&row.default_thread_env_mode)? {
            None => Value::Null,
            Some(mode) => valid(encode(
                &Kind::Literal(&["local", "worktree"]),
                &Value::String(mode.to_owned()),
            ))?,
        },
    );
    after.insert("autoPull".to_owned(), bit(&row.auto_pull)?);
    after.insert(
        "faviconPath".to_owned(),
        match row.favicon_path {
            Cell::Null => Value::Null,
            ref cell => trimmed(cell)?,
        },
    );
    after.insert(
        "projectIcon".to_owned(),
        match row.project_icon {
            Cell::Null => Value::Null,
            ref cell => json_column(cell, project_icon)?,
        },
    );
    after.insert(
        "scripts".to_owned(),
        json_column(&row.scripts, |value| {
            encode(&Kind::Array(&PROJECT_SCRIPT), value)
        })?,
    );
    after.insert(
        "trackedFolders".to_owned(),
        json_column(&row.tracked_folders, tracked_folders)?,
    );
    for (key, cell) in [
        ("pinnedAt", &row.pinned_at),
        ("archivedAt", &row.archived_at),
    ] {
        after.insert(
            key.to_owned(),
            nullable_text(cell)?.map_or(Value::Null, |text| Value::String(text.to_owned())),
        );
    }
    for (key, cell) in [
        ("createdAt", &row.created_at),
        ("updatedAt", &row.updated_at),
    ] {
        after.insert(key.to_owned(), Value::String(text(cell)?.to_owned()));
    }
    if !matches!(row.fallback_model_selection, Cell::Null) {
        after.insert(
            "fallbackModelSelection".to_owned(),
            json_column(&row.fallback_model_selection, normalize_model_selection)?,
        );
    }
    if let Some(mode) = nullable_text(&row.default_runtime_mode)? {
        after.insert("defaultRuntimeMode".to_owned(), mode.into());
    }
    Ok(Project {
        id,
        workspace_root: match workspace_root {
            Value::String(root) => root,
            _ => return Err(Unported::Invalid),
        },
        before_identity: before,
        after_identity: after,
    })
}
