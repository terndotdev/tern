//! A project's shell: the row `ProjectStoreV2.listShells` (`orchestration-v2/ProjectStore.ts`)
//! decodes with `ProjectDbRow`, as `toShell` builds it and the wire encodes it with
//! `OrchestrationProjectShell` (`packages/contracts/src/orchestrationProject.ts`).
//! `tern-server-projection` reads the row.

use serde_json::{Map, Value};
use tern_server_wire::schema::{Kind, TRIMMED, encode};

use super::rows::Cell;
use super::schemas::{MODEL_SELECTION, PROJECT_SCRIPT, project_icon, tracked_folders};
use super::thread::{Unported, exact_json};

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
    pub project_id: Cell,
    pub title: Cell,
    pub has_custom_title: Cell,
    pub workspace_root: Cell,
    pub default_model_selection: Cell,
    pub default_thread_env_mode: Cell,
    pub auto_pull: Cell,
    pub favicon_path: Cell,
    pub project_icon: Cell,
    pub scripts: Cell,
    pub tracked_folders: Cell,
    pub pinned_at: Cell,
    pub archived_at: Cell,
    pub created_at: Cell,
    pub updated_at: Cell,
    pub fallback_model_selection: Cell,
    pub default_runtime_mode: Cell,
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
