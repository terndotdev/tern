//! What a project's threads need when the project is pointed at the folder it was moved to
//! (`tern_server_projects::relocate`): whether one of them works, so the folder must not change
//! under it, and the folders the threads keep, moved along.

use std::collections::HashSet;

use rusqlite::{Transaction, params};
use serde_json::{Map, Value, json};

use super::launch::commit_internal;
use super::{Threads, scratch};
use crate::turns::write::{self, Domain, Touches, Writer};

/// Says where a folder a record names is now, or `None` when it did not move.
pub type Moved<'a> = dyn Fn(&str) -> Option<String> + 'a;

/// The title of a thread of the project that has an agent at work, or work an agent left running
/// in the background. A message held in a stopped thread's queue waits for a person, so it does
/// not count, and neither does a task delegated to another thread, which counts itself.
pub fn at_work(
    transaction: &Transaction<'_>,
    project_id: &str,
) -> rusqlite::Result<Option<String>> {
    let mut statement = transaction.prepare_cached(
        "SELECT t.title FROM orchestration_v2_projection_threads t \
         WHERE t.project_id = ?1 AND t.deleted_at IS NULL AND ( \
           EXISTS (SELECT 1 FROM orchestration_v2_projection_runs r \
             WHERE r.thread_id = t.thread_id \
               AND (r.status IN ('preparing', 'starting', 'running', 'waiting') \
                 OR r.status = 'queued' \
                   AND json_extract(r.payload_json, '$.queueHeld') IS NOT 1)) \
           OR EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items i \
             WHERE i.thread_id = t.thread_id \
               AND i.type IN ('command_execution', 'dynamic_tool', 'subagent') \
               AND i.status IN ('pending', 'running', 'waiting') \
               AND json_extract(i.payload_json, '$.origin') IS NOT 'app_owned') \
           OR EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_threads p \
             WHERE p.thread_id = t.thread_id \
               AND json_array_length(p.payload_json, '$.pendingBackgroundTasks') > 0)) \
         ORDER BY t.updated_at DESC, t.thread_id LIMIT 1",
    )?;
    let mut titles = statement.query_map([project_id], |row| row.get(0))?;
    titles.next().transpose()
}

/// Moves along the folders the project's threads keep, archived ones too: the one each works in,
/// and those its checkpoints are of, so its changes still show. No thread's `updatedAt` changes,
/// since nobody worked in one. A thread that cannot be written stays as it was, with a warning.
pub fn move_folders(
    transaction: &Transaction<'_>,
    project_id: &str,
    moved: &Moved<'_>,
) -> rusqlite::Result<()> {
    for thread_id in super::project_threads(transaction, project_id)? {
        move_worktree(transaction, &thread_id, moved)?;
        move_checkpoints(transaction, &thread_id, moved)?;
    }
    move_task_folders(transaction, project_id, moved)
}

fn move_worktree(
    transaction: &Transaction<'_>,
    thread_id: &str,
    moved: &Moved<'_>,
) -> rusqlite::Result<()> {
    let from: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.worktreePath') \
             FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    let Some(from) = from else {
        return Ok(());
    };
    let Some(to) = moved(&from) else {
        return Ok(());
    };
    let plan = scratch::repoint(transaction, thread_id, &from, &to)?;
    let command_id = format!("server:project-folder:{}", uuid::Uuid::new_v4());
    let command_type = "thread.metadata.update";
    let committed = commit_internal(transaction, &command_id, thread_id, command_type, plan)?;
    if let Err(error) = committed {
        tracing::warn!(thread = thread_id, %error, "a thread was not moved with its project's folder");
    }
    Ok(())
}

fn move_checkpoints(
    transaction: &Transaction<'_>,
    thread_id: &str,
    moved: &Moved<'_>,
) -> rusqlite::Result<()> {
    let scopes = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_checkpoint_scopes \
             WHERE thread_id = ?1 ORDER BY ordinal_within_parent, scope_id",
        )?
        .query_map([thread_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut last = None;
    for scope in scopes {
        let Ok(mut scope) = serde_json::from_str::<Map<String, Value>>(&scope) else {
            continue;
        };
        let mut changed = false;
        for key in ["cwd", "repositoryPath"] {
            if let Some(to) = scope.get(key).and_then(Value::as_str).and_then(moved) {
                scope[key] = json!(to);
                changed = true;
            }
        }
        if !changed {
            continue;
        }
        let text = |key: &str| scope.get(key).and_then(Value::as_str).map(str::to_owned);
        let event = Domain {
            // Written again under its id, it takes the place of the one before.
            kind: "checkpoint-scope.created",
            thread_id: thread_id.to_owned(),
            run_id: text("runId"),
            node_id: text("nodeId"),
            occurred_at: super::iso(jiff::Timestamp::now().as_millisecond()),
            payload: scope,
            ..Domain::default()
        };
        // Taken and let go of, so the thread keeps the time of its last work.
        let mut touches = Touches::new();
        last = Some(write::store(
            transaction,
            &event,
            Writer::default(),
            Some(&mut touches),
        )?);
    }
    match last {
        Some(sequence) => write::record_projected_sequence(transaction, sequence),
        None => Ok(()),
    }
}

/// The records of the folders that hold a thread's worktrees of several repositories.
fn move_task_folders(
    transaction: &Transaction<'_>,
    project_id: &str,
    moved: &Moved<'_>,
) -> rusqlite::Result<()> {
    const PATHS: [&str; 5] = [
        "root",
        "real_root",
        "project_root",
        "anchor",
        "project_path",
    ];
    let rows = transaction
        .prepare(&format!(
            "SELECT rowid, repositories_json, {} FROM task_folders WHERE project_id = ?1",
            PATHS.join(", ")
        ))?
        .query_map([project_id], |row| {
            let paths = (0..PATHS.len())
                .map(|index| row.get::<_, String>(index + 2))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, paths))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (row, repositories, paths) in rows {
        for (column, path) in PATHS.iter().zip(&paths) {
            if let Some(to) = moved(path) {
                transaction.execute(
                    &format!("UPDATE task_folders SET {column} = ?2 WHERE rowid = ?1"),
                    params![row, to],
                )?;
            }
        }
        let Ok(mut listed) = serde_json::from_str::<Value>(&repositories) else {
            continue;
        };
        let mut changed = false;
        for repository in listed.as_array_mut().into_iter().flatten() {
            for key in ["repositoryPath", "worktreePath"] {
                if let Some(to) = repository[key].as_str().and_then(moved) {
                    repository[key] = json!(to);
                    changed = true;
                }
            }
        }
        if changed {
            transaction.execute(
                "UPDATE task_folders SET repositories_json = ?2 WHERE rowid = ?1",
                params![row, listed.to_string()],
            )?;
        }
    }
    Ok(())
}

impl Threads {
    /// Stops the sessions the threads' agents keep open between turns, which work in the folder
    /// each thread had. The next turn opens one in the folder the thread has by then.
    pub async fn release_idle_sessions(&self, threads: &HashSet<String>) {
        self.turns.release_idle_sessions(threads).await;
    }

    /// The threads of the terminals that run a shell started in a folder `is_in` says yes to.
    pub fn terminals_in(&self, is_in: &dyn Fn(&str) -> bool) -> Vec<String> {
        self.turns.terminals_in(is_in)
    }
}
