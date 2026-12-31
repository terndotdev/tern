//! What the database keeps of a project's folders besides its threads' own: the schedules', and
//! the worktrees of its workflow runs.

use std::path::PathBuf;

use rusqlite::{Transaction, params};
use serde_json::{Value, json};

use super::moves::Moves;
use super::repository::Known;
use crate::Row;

/// How many of the latest checkpoints are looked for in a new folder. One is enough to know the
/// repository by, but older ones may have been cleaned up in it.
const CHECKPOINTS: i64 = 50;

/// What the threads of the project say about the repository of its folder.
pub fn known(transaction: &Transaction<'_>, project: &Row) -> rusqlite::Result<Known> {
    let refs = transaction
        .prepare(
            "SELECT json_extract(c.payload_json, '$.ref') AS ref \
             FROM orchestration_v2_projection_checkpoints c \
             JOIN orchestration_v2_projection_checkpoint_scopes s ON s.scope_id = c.scope_id \
             JOIN orchestration_v2_projection_threads t ON t.thread_id = c.thread_id \
             WHERE t.project_id = ?1 AND c.status = 'ready' AND ref IS NOT NULL \
               AND json_extract(s.payload_json, '$.cwd') = ?2 \
             ORDER BY c.rowid DESC LIMIT ?3",
        )?
        .query_map(
            params![project.project_id, project.workspace_root, CHECKPOINTS],
            |row| row.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Known {
        refs,
        worktrees: worktrees(transaction, &project.project_id)?,
        key: None,
    })
}

/// The worktrees made for the project's threads and workflow runs, there or not.
pub fn worktrees(
    transaction: &Transaction<'_>,
    project_id: &str,
) -> rusqlite::Result<Vec<PathBuf>> {
    transaction
        .prepare(
            "SELECT json_extract(payload_json, '$.worktreePath') AS path \
             FROM orchestration_v2_projection_threads \
             WHERE project_id = ?1 AND deleted_at IS NULL AND path IS NOT NULL \
             UNION SELECT json_extract(repository.value, '$.worktreePath') \
             FROM task_folders, json_each(repositories_json) AS repository \
             WHERE project_id = ?1 AND json_type(repository.value, '$.worktreePath') = 'text' \
             UNION SELECT project_path FROM task_folders \
             WHERE project_id = ?1 AND project_is_worktree \
             UNION SELECT json_extract(address_json, '$.path') FROM workflow_run_references \
             WHERE kind = 'worktree' AND json_extract(address_json, '$.projectId') = ?1 \
               AND json_type(address_json, '$.path') = 'text'",
        )?
        .query_map([project_id], |row| row.get::<_, String>(0))?
        .map(|path| path.map(PathBuf::from))
        .collect()
}

/// The title of a workflow run with a step at work that is about the project. A step that waits,
/// for a person or a place, works in no folder.
pub fn running_step(
    transaction: &Transaction<'_>,
    project_id: &str,
) -> rusqlite::Result<Option<String>> {
    let mut statement = transaction.prepare(
        "SELECT r.title FROM workflow_runs r \
         WHERE r.ended_at IS NULL AND r.status != 'paused' \
           AND EXISTS (SELECT 1 FROM workflow_steps s WHERE s.run_id = r.run_id \
             AND s.status = 'running' AND s.kind IN ('step', 'agent')) \
           AND (r.subject_kind = 'project' AND r.subject_key = ?1 \
             OR json_valid(r.input_json) \
               AND EXISTS (SELECT 1 FROM json_tree(r.input_json) WHERE value = ?1) \
             OR EXISTS (SELECT 1 FROM workflow_run_references w WHERE w.run_id = r.run_id \
               AND w.kind = 'worktree' AND json_extract(w.address_json, '$.projectId') = ?1)) \
         ORDER BY r.started_at DESC LIMIT 1",
    )?;
    let mut titles = statement.query_map([project_id], |row| row.get(0))?;
    titles.next().transpose()
}

/// Moves along the folders the project's schedules start threads in, and those of the worktrees
/// its workflow runs made.
pub fn move_folders(
    transaction: &Transaction<'_>,
    project_id: &str,
    moves: &Moves,
) -> rusqlite::Result<()> {
    let schedules = rows(
        transaction,
        "SELECT rowid, workspace_strategy_json FROM scheduled_tasks WHERE project_id = ?1",
        project_id,
    )?;
    for (row, mut strategy) in schedules {
        let mut changed = move_field(&mut strategy, "worktreePath", moves);
        for repository in strategy["repositories"]
            .as_array_mut()
            .into_iter()
            .flatten()
        {
            changed |= move_field(repository, "path", moves);
        }
        if changed {
            transaction.execute(
                "UPDATE scheduled_tasks SET workspace_strategy_json = ?2 WHERE rowid = ?1",
                params![row, strategy.to_string()],
            )?;
        }
    }
    let worktrees = rows(
        transaction,
        "SELECT rowid, address_json FROM workflow_run_references \
         WHERE kind = 'worktree' AND json_extract(address_json, '$.projectId') = ?1",
        project_id,
    )?;
    for (row, mut address) in worktrees {
        let mut changed = move_field(&mut address, "path", moves);
        if move_field(&mut address, "repository", moves) {
            changed = true;
            // The common Git folder, which Git names by its real path.
            let folder = address["repository"].as_str().unwrap_or_default();
            if let Ok(real) = tern_server_files::canonicalize(folder) {
                address["repository"] = json!(real.display().to_string());
            }
        }
        if changed {
            transaction.execute(
                "UPDATE workflow_run_references SET address_json = ?2 WHERE rowid = ?1",
                params![row, address.to_string()],
            )?;
        }
    }
    Ok(())
}

/// The rows `sql` gives for the project, each with its JSON. One that does not read is left out.
fn rows(
    transaction: &Transaction<'_>,
    sql: &str,
    project_id: &str,
) -> rusqlite::Result<Vec<(i64, Value)>> {
    transaction
        .prepare(sql)?
        .query_map([project_id], |row| {
            let text: String = row.get(1)?;
            Ok(serde_json::from_str(&text).ok().zip(Some(row.get(0)?)))
        })?
        .filter_map(|row| row.map(|row| row.map(|(json, id)| (id, json))).transpose())
        .collect()
}

fn move_field(record: &mut Value, field: &str, moves: &Moves) -> bool {
    let moved = record
        .get(field)
        .and_then(Value::as_str)
        .and_then(|path| moves.text(path));
    let Some(to) = moved else {
        return false;
    };
    record[field] = json!(to);
    true
}
