//! The rows project shells are built from, read from `projection_projects` as
//! `ProjectStoreV2.listShells` (`orchestration-v2/ProjectStore.ts`) reads them. The shell each
//! becomes is `tern-server-projection-model`'s `shell::project`, re-exported here.

use rusqlite::Row;

pub use tern_server_projection_model::shell::project::{
    Project, ProjectRow, normalize_model_selection, project,
};

use super::thread::Unported;
use tern_server_store::Snapshot;

/// A row of `COLUMNS` as `ProjectRow` holds it.
fn read_row(row: &Row<'_>) -> rusqlite::Result<ProjectRow> {
    let cell = |index| super::rows::read_cell(row, index);
    Ok(ProjectRow {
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
    let rows = statement.query_map([], read_row)?;
    rows.collect()
}

/// `getShell(projectId)`: the project when it is not deleted.
pub fn row(snapshot: &Snapshot<'_>, project_id: &str) -> rusqlite::Result<Option<ProjectRow>> {
    let mut statement = snapshot.prepare_cached(&format!(
        "{COLUMNS}\n      WHERE deleted_at IS NULL AND project_id = ?1\n      ORDER BY created_at ASC, project_id ASC"
    ))?;
    let mut rows = statement.query_map([project_id], read_row)?;
    rows.next().transpose()
}

/// `project`, with a refusal logged by the row's id.
pub fn read(row: &ProjectRow) -> Result<Project, Unported> {
    project(row).inspect_err(|why| {
        let id = row.project_id.text().flatten().unwrap_or_default();
        super::refused("projection_projects", id, *why);
    })
}
