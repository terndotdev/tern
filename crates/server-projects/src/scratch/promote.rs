//! `projects.createFromThread`: turns a No project thread's folder into a project in place,
//! titled as the thread, and moves every thread working in that folder into it.
//!
//! Ported from `project/ScratchThreadPromotion.ts` (`promote`). Both the current scratch folder
//! (`~/.tern/scratch`) and this server's earlier `<base dir>/scratch` count as scratch roots so
//! earlier No project threads can be turned into projects like new ones. Running it again
//! finishes a partial move and answers with the same project id.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use tern_server_threads::threads::scratch::has_unfinished_work;

use crate::{Command, Failure, Projects, folders, read_row};

/// Why a thread could not become a project (`ScratchThreadPromotionError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromoteError {
    pub reason: String,
}

impl PromoteError {
    fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }

    /// As `ws.ts` answers it, an `OrchestrationDispatchCommandError`.
    pub fn to_json(&self) -> Value {
        json!({
            "_tag": "OrchestrationDispatchCommandError",
            "message": self.reason,
        })
    }
}

impl fmt::Display for PromoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for PromoteError {}

#[derive(Debug, Clone)]
struct Candidate {
    id: String,
    project_id: String,
    title: String,
    worktree_path: Option<String>,
}

fn real_path(path: &Path) -> PathBuf {
    tern_server_files::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

fn read_thread(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Option<Candidate>> {
    transaction
        .prepare_cached(
            "SELECT thread_id, project_id, title, json_extract(payload_json, '$.worktreePath') \
             FROM orchestration_v2_projection_threads \
             WHERE thread_id = ?1 AND deleted_at IS NULL",
        )?
        .query_row([thread_id], |row| {
            Ok(Candidate {
                id: row.get(0)?,
                project_id: row.get(1)?,
                title: row.get(2)?,
                worktree_path: row.get(3)?,
            })
        })
        .optional()
}

/// Every non-deleted thread (active or archived) whose `worktreePath` is `folder`.
fn threads_in_folder(
    transaction: &Transaction<'_>,
    folder: &str,
) -> rusqlite::Result<Vec<Candidate>> {
    transaction
        .prepare_cached(
            "SELECT thread_id, project_id, title, json_extract(payload_json, '$.worktreePath') \
             FROM orchestration_v2_projection_threads \
             WHERE deleted_at IS NULL AND json_valid(payload_json) \
               AND json_extract(payload_json, '$.worktreePath') = ?1 \
             ORDER BY created_at ASC, thread_id ASC",
        )?
        .query_map([folder], |row| {
            Ok(Candidate {
                id: row.get(0)?,
                project_id: row.get(1)?,
                title: row.get(2)?,
                worktree_path: row.get(3)?,
            })
        })?
        .collect()
}

impl Projects {
    /// `projects.createFromThread`: promotes the thread named in `input` (`{ threadId }`) into a
    /// project rooted at its scratch folder in place.
    pub async fn create_from_thread(
        self: &Arc<Self>,
        input: &Value,
    ) -> Result<String, PromoteError> {
        let thread_id = input
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| PromoteError::new("Thread not found."))?
            .to_owned();
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.promote_thread(&thread_id))
            .await
            .unwrap_or_else(|error| {
                Err(PromoteError::new(format!(
                    "Could not turn the thread into a project: {error}"
                )))
            })
    }

    fn promote_thread(&self, thread_id: &str) -> Result<String, PromoteError> {
        let thread = self
            .db
            .read(|tx| read_thread(tx, thread_id))
            .map_err(|_| PromoteError::new("Could not read the thread."))?
            .ok_or_else(|| PromoteError::new("Thread not found."))?;
        let project = self
            .db
            .read(|tx| read_row(tx, &thread.project_id, false))
            .map_err(|_| PromoteError::new("Could not read the thread's project."))?;
        let folder = thread
            .worktree_path
            .clone()
            .or_else(|| project.as_ref().map(|p| p.workspace_root.clone()));

        let is_scratch = project
            .as_ref()
            .is_some_and(|p| self.is_scratch_project_root(&p.workspace_root));
        // A thread already rooted at its folder is a partial earlier promotion; finish it.
        let already_promoted = project
            .as_ref()
            .is_some_and(|p| Some(p.workspace_root.as_str()) == folder.as_deref() && !is_scratch);

        let Some(folder) = folder else {
            return Err(PromoteError::new(
                "Only a No project thread with its own folder can become a project.",
            ));
        };
        if !(is_scratch || already_promoted) || !self.is_direct_scratch_child(&folder) {
            return Err(PromoteError::new(
                "Only a No project thread with its own folder can become a project.",
            ));
        }

        let in_folder = self
            .db
            .read(|tx| threads_in_folder(tx, &folder))
            .map_err(|_| PromoteError::new("Could not read the threads in this folder."))?;
        let mut move_set: BTreeMap<String, Candidate> = BTreeMap::new();
        if is_scratch {
            move_set.insert(thread.id.clone(), thread.clone());
        }
        for candidate in in_folder {
            let candidate_is_scratch = self
                .db
                .read(|tx| read_row(tx, &candidate.project_id, false))
                .map_err(|_| PromoteError::new("Could not read the threads in this folder."))?
                .is_some_and(|p| self.is_scratch_project_root(&p.workspace_root));
            if candidate_is_scratch {
                move_set.entry(candidate.id.clone()).or_insert(candidate);
            }
        }

        for candidate in move_set.values() {
            let busy = self
                .db
                .read(|tx| has_unfinished_work(tx, &candidate.id))
                .map_err(|_| {
                    PromoteError::new(format!("Could not read \"{}\".", candidate.title))
                })?;
            if busy {
                return Err(PromoteError::new(format!(
                    "\"{}\" is still working. Finish or stop it first.",
                    candidate.title
                )));
            }
        }

        let title = if thread.title.trim().is_empty() {
            "Untitled".to_owned()
        } else {
            thread.title.clone()
        };
        let project_id = self.ensure_promoted_project(&title, &folder)?;

        if !move_set.is_empty() {
            let ids: Vec<&str> = move_set.keys().map(String::as_str).collect();
            self.move_scheduled_tasks(&ids, &project_id)?;
        }

        for candidate in move_set.values() {
            let command_id = format!("scratch-promotion:{}", uuid::Uuid::new_v4());
            self.threads
                .adopt_folder(&candidate.id, &project_id, &command_id)
                .map_err(|error| {
                    tracing::warn!(thread = candidate.id, %error, "could not move promoted thread");
                    PromoteError::new(format!(
                        "Could not move \"{}\". Try again.",
                        candidate.title
                    ))
                })?;
        }

        Ok(project_id)
    }

    /// Whether `root` is this server's No project folder (either the current `~/.tern/scratch`
    /// or its earlier `<base dir>/scratch`).
    fn is_scratch_project_root(&self, root: &str) -> bool {
        if self.threads.is_scratch_root(root) {
            return true;
        }
        let Ok(former) = self.threads.former_scratch_root() else {
            return false;
        };
        real_path(Path::new(root)) == real_path(&former)
    }

    /// Whether `folder`'s real path lies directly inside this server's current or earlier
    /// `scratch` root, rejecting symlinks or `..` segments that escape `scratch`.
    fn is_direct_scratch_child(&self, folder: &str) -> bool {
        let resolved = real_path(Path::new(folder));
        if resolved
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return false;
        }
        let Some(parent) = resolved.parent() else {
            return false;
        };
        let parent_real = real_path(parent);
        let matches =
            |root: Result<PathBuf, _>| root.is_ok_and(|root| parent_real == real_path(&root));
        matches(self.threads.scratch_root()) || matches(self.threads.former_scratch_root())
    }

    /// Creates the ordinary project at `workspace_root`, or reuses the existing one if a retry
    /// or racing promotion already created it.
    fn ensure_promoted_project(
        &self,
        title: &str,
        workspace_root: &str,
    ) -> Result<String, PromoteError> {
        let failed = |failure: Failure| {
            tracing::warn!(
                ?failure,
                workspace_root,
                "could not create promoted project"
            );
            PromoteError::new("Could not create the project.")
        };
        if let Some(existing) = self.project_in(Path::new(workspace_root)).map_err(failed)? {
            return Ok(existing);
        }
        let project_id = uuid::Uuid::new_v4().to_string();
        let created = self.commit(
            Command::Create {
                command_id: format!("scratch-promotion-project:{project_id}"),
                project_id: project_id.clone(),
                title: title.to_owned(),
                workspace_root: workspace_root.to_owned(),
                tracked_folders: folders::merge(&folders::discover(workspace_root), &[]),
                icon: None,
            },
            None,
        );
        match created {
            Ok(_) => {
                self.enrichment.invalidate([workspace_root]);
                Ok(project_id)
            }
            Err(Failure::Conflict {
                conflicting_project_id,
                ..
            }) => Ok(conflicting_project_id),
            Err(failure) => Err(failed(failure)),
        }
    }

    /// Moves scheduled tasks bound to `thread_ids` to `project_id`, matching
    /// `ScheduledTaskService.moveThreadTasks`.
    fn move_scheduled_tasks(
        &self,
        thread_ids: &[&str],
        project_id: &str,
    ) -> Result<(), PromoteError> {
        self.db
            .write(|transaction| {
                let mut statement = transaction.prepare_cached(
                    "UPDATE scheduled_tasks SET project_id = ?1 \
                     WHERE project_id != ?1 AND thread_id = ?2",
                )?;
                for thread_id in thread_ids {
                    statement.execute(params![project_id, thread_id])?;
                }
                Ok::<(), rusqlite::Error>(())
            })
            .map_err(|_| PromoteError::new("Could not move the thread's scheduled tasks."))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::tests::projects;

    fn insert_thread(
        projects: &Projects,
        id: &str,
        project_id: &str,
        title: &str,
        folder: Option<&Path>,
        archived: bool,
    ) {
        let archived_at = archived.then_some("2026-12-01T00:00:00.000Z");
        let payload = json!({
            "createdBy": "user", "creationSource": "web", "id": id, "projectId": project_id,
            "title": title, "providerInstanceId": "codex",
            "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
            "runtimeMode": "full-access", "interactionMode": "default", "branch": null,
            "worktreePath": folder, "pullRequests": [], "activeProviderThreadId": null,
            "lineage": { "parentThreadId": null, "relationshipToParent": null, "rootThreadId": id },
            "forkedFrom": null, "createdAt": "2026-11-29T07:56:46.080Z",
            "updatedAt": "2026-11-29T07:56:46.080Z", "archivedAt": archived_at,
            "settledOverride": null, "settledAt": null, "snoozedUntil": null, "snoozedAt": null,
            "lastVisitedAt": null, "deletedAt": null,
        })
        .to_string();
        projects
            .db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, \
                     title, default_provider, runtime_mode, interaction_mode, created_at, \
                     updated_at, archived_at, deleted_at, payload_json) \
                     VALUES (?1, ?2, ?3, 'codex', 'full-access', 'default', \
                     '2026-11-29T07:56:46.080Z', '2026-11-29T07:56:46.080Z', ?4, NULL, ?5)",
                    params![id, project_id, title, archived_at, payload],
                )
            })
            .unwrap();
    }

    fn insert_run(projects: &Projects, run_id: &str, thread_id: &str, status: &str) {
        let payload = json!({
            "id": run_id, "threadId": thread_id, "ordinal": 1, "status": status,
        })
        .to_string();
        projects
            .db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_runs \
                     (run_id, thread_id, ordinal, provider, status, requested_at, payload_json) \
                     VALUES (?1, ?2, 1, 'codex', ?3, '2026-12-01T00:00:00Z', ?4)",
                    params![run_id, thread_id, status, payload],
                )
            })
            .unwrap();
    }

    fn insert_task(projects: &Projects, task_id: &str, project_id: &str, thread_id: &str) {
        projects
            .db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO scheduled_tasks (task_id, title, prompt, enabled, schedule_json, \
                     project_id, thread_id, thread_mode, workspace_strategy_json, \
                     model_selection_json, runtime_mode, interaction_mode, created_by, \
                     creation_source, created_at, updated_at, last_run_status, run_count) \
                     VALUES (?1, 'Daily', 'Check', 1, '{\"type\":\"interval\"}', ?2, ?3, \
                     'continue', '{\"type\":\"root\"}', '{\"instanceId\":\"codex\",\"model\":\"gpt-5.5\"}', \
                     'full-access', 'default', 'user', 'web', '2026-12-01T00:00:00Z', \
                     '2026-12-01T00:00:00Z', 'never', 0)",
                    params![task_id, project_id, thread_id],
                )
            })
            .unwrap();
    }

    fn thread_row(projects: &Projects, id: &str) -> (String, Option<String>) {
        projects
            .db
            .read(|tx| {
                tx.query_row(
                    "SELECT project_id, json_extract(payload_json, '$.worktreePath') \
                     FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .unwrap()
    }

    fn task_project(projects: &Projects, task_id: &str) -> String {
        projects
            .db
            .read(|tx| {
                tx.query_row(
                    "SELECT project_id FROM scheduled_tasks WHERE task_id = ?1",
                    [task_id],
                    |row| row.get(0),
                )
            })
            .unwrap()
    }

    #[tokio::test]
    async fn promotes_one_thread_in_home_scratch_and_supports_folder_change() {
        let (dir, projects) = projects();
        let np = projects.ensure_scratch().await.unwrap();
        let folder = dir
            .path()
            .join(".tern")
            .join("scratch")
            .join("2026-12-25-cli-tool-abcd1234");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("main.rs"), "fn main() {}\n").unwrap();
        insert_thread(
            &projects,
            "t1",
            &np,
            "Build a CLI tool",
            Some(&folder),
            false,
        );
        insert_task(&projects, "task-1", &np, "t1");

        let project_id = projects
            .create_from_thread(&json!({ "threadId": "t1" }))
            .await
            .unwrap();
        assert_ne!(project_id, np);
        let row = projects
            .db
            .read(|tx| read_row(tx, &project_id, false))
            .unwrap()
            .unwrap();
        assert_eq!(row.title, "Build a CLI tool");
        assert_eq!(Path::new(&row.workspace_root), folder);
        assert_eq!(thread_row(&projects, "t1"), (project_id.clone(), None));
        assert_eq!(task_project(&projects, "task-1"), project_id);

        // Asking twice returns the same project id.
        let again = projects
            .create_from_thread(&json!({ "threadId": "t1" }))
            .await
            .unwrap();
        assert_eq!(again, project_id);

        // "Change Folder" works on the promoted project as on any ordinary project.
        let moved = dir.path().join("my-cli");
        std::fs::rename(&folder, &moved).unwrap();
        let updated = projects
            .mutate(&json!({
                "type": "project.update",
                "commandId": "relocate-promoted",
                "projectId": project_id,
                "workspaceRoot": moved,
            }))
            .await
            .unwrap();
        assert_eq!(
            real_path(Path::new(updated["workspaceRoot"].as_str().unwrap())),
            real_path(&moved)
        );
    }

    #[tokio::test]
    async fn promotes_two_threads_in_one_folder_including_earlier_base_scratch() {
        let (dir, projects) = projects();
        let np = projects.ensure_scratch().await.unwrap();
        // An earlier thread still lives in `<base dir>/scratch/...`.
        let folder = dir
            .path()
            .join("scratch")
            .join("2026-11-29-old-notes-12345678");
        std::fs::create_dir_all(&folder).unwrap();
        insert_thread(&projects, "t1", &np, "Old notes", Some(&folder), false);
        insert_thread(
            &projects,
            "t2",
            &np,
            "Archived follow-up",
            Some(&folder),
            true,
        );
        insert_task(&projects, "task-2", &np, "t2");

        let project_id = projects
            .create_from_thread(&json!({ "threadId": "t1" }))
            .await
            .unwrap();
        assert_eq!(thread_row(&projects, "t1"), (project_id.clone(), None));
        assert_eq!(thread_row(&projects, "t2"), (project_id.clone(), None));
        assert_eq!(task_project(&projects, "task-2"), project_id);
    }

    #[tokio::test]
    async fn finishes_a_partial_promotion_and_reuses_the_project() {
        let (dir, projects) = projects();
        let np = projects.ensure_scratch().await.unwrap();
        let folder = dir
            .path()
            .join(".tern")
            .join("scratch")
            .join("2026-12-25-partial-1");
        std::fs::create_dir_all(&folder).unwrap();
        // Simulate a promotion cut short after creating the project and moving t1, before t2.
        projects
            .mutate(&json!({
                "type": "project.create",
                "commandId": "c-partial",
                "projectId": "p-existing",
                "title": "Partial",
                "workspaceRoot": folder,
            }))
            .await
            .unwrap();
        insert_thread(&projects, "t1", "p-existing", "Partial", None, false);
        insert_thread(&projects, "t2", &np, "Left behind", Some(&folder), false);

        let project_id = projects
            .create_from_thread(&json!({ "threadId": "t1" }))
            .await
            .unwrap();
        assert_eq!(project_id, "p-existing");
        assert_eq!(thread_row(&projects, "t2"), ("p-existing".into(), None));
    }

    #[tokio::test]
    async fn refuses_when_any_thread_in_the_folder_is_still_working() {
        let (dir, projects) = projects();
        let np = projects.ensure_scratch().await.unwrap();
        let folder = dir
            .path()
            .join(".tern")
            .join("scratch")
            .join("2026-12-25-busy-1");
        std::fs::create_dir_all(&folder).unwrap();
        insert_thread(
            &projects,
            "t-idle",
            &np,
            "Idle thread",
            Some(&folder),
            false,
        );
        insert_thread(
            &projects,
            "t-busy",
            &np,
            "Busy worker",
            Some(&folder),
            false,
        );
        insert_run(&projects, "r-1", "t-busy", "running");

        let error = projects
            .create_from_thread(&json!({ "threadId": "t-idle" }))
            .await
            .unwrap_err();
        assert!(error.reason.contains("Busy worker"), "{error}");
        assert!(error.reason.contains("still working"), "{error}");
        assert_eq!(thread_row(&projects, "t-idle").0, np);
    }

    #[tokio::test]
    async fn refuses_folders_outside_scratch_or_nested_inside_it() {
        let (dir, projects) = projects();
        let np = projects.ensure_scratch().await.unwrap();
        let ordinary = dir.path().join("work");
        projects
            .mutate(&json!({
                "type": "project.create",
                "commandId": "c-work",
                "projectId": "p-work",
                "title": "Work",
                "workspaceRoot": ordinary,
            }))
            .await
            .unwrap();
        insert_thread(&projects, "t-work", "p-work", "Work thread", None, false);
        let nested = dir
            .path()
            .join(".tern")
            .join("scratch")
            .join("outer")
            .join("inner");
        std::fs::create_dir_all(&nested).unwrap();
        insert_thread(&projects, "t-nested", &np, "Nested", Some(&nested), false);

        for id in ["t-work", "t-nested", "missing"] {
            assert!(
                projects
                    .create_from_thread(&json!({ "threadId": id }))
                    .await
                    .is_err(),
                "{id}"
            );
        }
    }
}
