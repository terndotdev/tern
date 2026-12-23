//! What `tern-server-vcs`'s `WorkspaceFolders` (`checkpoints::folders`) reads for a thread: its
//! project (`ProjectStoreV2.get`) and the task folder its worktree is in
//! (`TaskFolderStore.findContaining`). Only these two records come from the database, so Rust
//! reads them once per checkpoint operation and passes them to `tern-server-vcs`.

use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Value, json};
use tern_server_vcs::checkpoints::folders::TaskFolderRecord;

/// Persists the layout in the same transaction that binds the thread to it.
pub fn insert_task_folder(
    transaction: &Transaction<'_>,
    task: &TaskFolderRecord,
) -> rusqlite::Result<()> {
    let repositories = serde_json::to_string(&task.repositories)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    transaction.execute(
        "INSERT INTO task_folders (root, real_root, project_id, project_root, anchor, project_path, \
         project_is_worktree, repositories_json, created_at) VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![task.root, task.project_id, task.project_root, task.anchor, task.project_path,
            task.project_is_worktree, repositories, jiff::Timestamp::now().to_string()],
    )?;
    Ok(())
}

/// `{ thread, stores }` for a thread in `project_id`, working in `worktree_path` or else its
/// project's folder. `thread` is null for a side chat, which captures no tracked folder.
pub fn for_thread(
    transaction: &Transaction<'_>,
    project_id: &str,
    worktree_path: Option<&str>,
    side_chat: bool,
) -> rusqlite::Result<Value> {
    let project = transaction
        .prepare_cached(
            "SELECT workspace_root, tracked_folders_json FROM projection_projects \
             WHERE project_id = ?1 AND deleted_at IS NULL",
        )?
        .query_row([project_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .optional()?
        .map(|(root, tracked)| {
            json!({
                "id": project_id,
                "workspaceRoot": root,
                "trackedFolders": serde_json::from_str::<Value>(&tracked)
                    .ok()
                    .filter(Value::is_array)
                    .unwrap_or_else(|| json!([])),
            })
        });
    let task_folder = match worktree_path {
        Some(path) => containing(transaction, path)?,
        None => None,
    };
    let thread = if side_chat {
        Value::Null
    } else {
        json!({ "projectId": project_id, "worktreePath": worktree_path })
    };
    Ok(json!({
        "thread": thread,
        "stores": {
            "project": project.unwrap_or(Value::Null),
            "taskFolder": task_folder.unwrap_or(Value::Null),
        },
    }))
}

/// `realLocation`: the nearest ancestor that exists, as the file system names it, then the rest.
fn real_location(path: &Path) -> PathBuf {
    if let Ok(real) = tern_server_paths::canonicalize(path) {
        return real;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if parent != path => real_location(parent).join(name),
        _ => path.to_owned(),
    }
}

/// `target` and each folder above it.
fn ancestors(target: &Path) -> impl Iterator<Item = String> + '_ {
    target
        .ancestors()
        .map(|folder| folder.to_string_lossy().into_owned())
}

/// `TaskFolderStore.findContaining`: the task folder that is, or contains, `target`, by the
/// folder as named and as resolved, the deepest first.
pub fn containing(transaction: &Transaction<'_>, target: &str) -> rusqlite::Result<Option<Value>> {
    let path = Path::new(target);
    if !path.is_absolute() {
        return Ok(None);
    }
    let named = tern_server_paths::lexical(path);
    let real = real_location(&named);
    let mut candidates: Vec<String> = Vec::new();
    for candidate in ancestors(&named).chain(ancestors(&real)) {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    let list = serde_json::to_string(&candidates).unwrap_or_else(|_| "[]".into());
    transaction
        .prepare_cached(
            "SELECT root, project_id, project_root, anchor, project_path, project_is_worktree, \
               repositories_json FROM task_folders \
             WHERE root IN (SELECT value FROM json_each(?1)) \
                OR real_root IN (SELECT value FROM json_each(?1)) \
             ORDER BY length(root) DESC LIMIT 1",
        )?
        .query_row([list], |row| {
            let repositories: String = row.get(6)?;
            Ok(json!({
                "root": row.get::<_, String>(0)?,
                "projectId": row.get::<_, String>(1)?,
                "projectRoot": row.get::<_, String>(2)?,
                "anchor": row.get::<_, String>(3)?,
                "projectPath": row.get::<_, String>(4)?,
                "projectIsWorktree": row.get::<_, i64>(5)? != 0,
                "repositories": serde_json::from_str::<Value>(&repositories)
                    .unwrap_or_else(|_| json!([])),
            }))
        })
        .optional()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_server_paths::testing::local;

    fn database() -> rusqlite::Connection {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE task_folders (root TEXT PRIMARY KEY, real_root TEXT NOT NULL, \
                   project_id TEXT NOT NULL, project_root TEXT NOT NULL, anchor TEXT NOT NULL, \
                   project_path TEXT NOT NULL, project_is_worktree INTEGER NOT NULL, \
                   repositories_json TEXT NOT NULL DEFAULT '[]', created_at TEXT NOT NULL);",
            )
            .unwrap();
        for (root, real_root, project_path, is_worktree) in [
            ("/w/task", "/real/task", "/w/task/p", 1),
            ("/w/task/p/inner", "/w/task/p/inner", "/w/task/p/inner/p", 0),
        ] {
            connection
                .execute(
                    "INSERT INTO task_folders \
                     VALUES (?1, ?2, 'p', ?3, ?3, ?4, ?5, '[]', 'now')",
                    rusqlite::params![
                        local(root),
                        local(real_root),
                        local("/p"),
                        local(project_path),
                        is_worktree
                    ],
                )
                .unwrap();
        }
        connection
    }

    #[test]
    fn the_deepest_task_folder_holding_the_path_is_found() {
        let mut connection = database();
        let transaction = connection.transaction().unwrap();
        let root = |target: &str| {
            containing(&transaction, target)
                .unwrap()
                .map(|found| found["root"].as_str().unwrap().to_owned())
        };
        let task = local("/w/task");
        assert_eq!(root(&local("/w/task/p")).as_ref(), Some(&task));
        assert_eq!(
            root(&format!("{task}/p/x/../inner/p")),
            Some(local("/w/task/p/inner"))
        );
        assert_eq!(root(&local("/real/task/p")), Some(task));
        assert_eq!(root(&local("/w/other")), None);
        assert_eq!(root("relative/task"), None);
    }
}
