//! The No project's folder on startup (`repair_scratch`) and on demand (`ensure`).
//!
//! New No project threads keep their folders in `~/.tern/scratch` (or `<base dir>/scratch`
//! without a home). An existing No project from before `~/.tern/scratch` kept `<base dir>/scratch`
//! as its folder; when own mode opens, `repair_scratch` points that project at `~/.tern/scratch`
//! without moving or copying its earlier threads' folders, so their agent sessions keep working
//! in place.
//!
//! A database copied from another base dir keeps that base's No project: a project whose folder
//! is neither this server's `scratch` nor its own earlier `<base dir>/scratch`. When own mode
//! opens, `repair_scratch` copies the folders directly in the old scratch that a live thread
//! works in, or that a project made from a No project thread (`ScratchThreadPromotion`) owns, to
//! the same names in this server's `scratch` and points the thread or project at the copy; then
//! the No project's own folder does. Nothing under the other base is moved, deleted or written:
//! its files are only read. A deleted thread is left as it is, since nothing runs in it again.
//!
//! `ensure` makes this server's own No project when a client or an agent first asks for one.

pub mod ensure;
pub mod promote;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::Transaction;
use serde_json::Value;

use super::{Command, Failure, Projects, Row, live_projects, same_folder};

/// The title and icon upstream gives the No project when it makes it (`ensureScratchProject`).
const SCRATCH_TITLE: &str = "No project";
const SCRATCH_ICON: &str = "message-square-dashed";

/// What a moved folder holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Files {
    /// The old folder's files, copied.
    Copied,
    /// The destination was there already, from an earlier repair or another thread in the same
    /// folder, and is kept as it is.
    Kept,
    /// The old folder is gone, so the destination starts empty.
    Empty,
    /// Copying failed, so the destination starts empty; the old folder still has the files.
    Failed(String),
}

/// A project or thread `repair_scratch` pointed at this base dir's scratch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    /// `project` or `thread`.
    pub kind: &'static str,
    pub id: String,
    pub from: String,
    pub to: String,
    /// `None` for the No project's own folder, whose files are its threads'.
    pub files: Option<Files>,
}

/// Whether a live project is a No project: its folder is a base dir's `scratch`, and it keeps
/// the title or the icon it was made with.
fn is_no_project(row: &Row) -> bool {
    let icon = row
        .project_icon_json
        .as_deref()
        .and_then(|icon| serde_json::from_str::<Value>(icon).ok());
    let scratch_icon = icon.as_ref().is_some_and(|icon| {
        icon.get("kind").and_then(Value::as_str) == Some("lucide")
            && icon.get("name").and_then(Value::as_str) == Some(SCRATCH_ICON)
    });
    Path::new(&row.workspace_root).file_name() == Some("scratch".as_ref())
        && (row.title == SCRATCH_TITLE || scratch_icon)
}

/// Live threads with a folder of their own: `(thread id, folder)`.
fn thread_folders(transaction: &Transaction<'_>) -> rusqlite::Result<Vec<(String, String)>> {
    transaction
        .prepare(
            "SELECT thread_id, json_extract(payload_json, '$.worktreePath') \
             FROM orchestration_v2_projection_threads \
             WHERE deleted_at IS NULL AND json_valid(payload_json) \
               AND json_extract(payload_json, '$.worktreePath') IS NOT NULL \
             ORDER BY created_at ASC, thread_id ASC",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// Puts `from`'s files at `to`, which only appears once they are all there: they are copied
/// beside it first. Without them, `to` starts empty, as upstream recreates a missing No project
/// folder (`restoreMissingWorktree`).
fn bring(from: &Path, to: &Path) -> io::Result<Files> {
    if std::fs::symlink_metadata(to).is_ok() {
        return Ok(Files::Kept);
    }
    let parent = to.parent().unwrap_or(to);
    std::fs::create_dir_all(parent)?;
    let is_folder = std::fs::symlink_metadata(from).is_ok_and(|metadata| metadata.is_dir());
    if !is_folder {
        std::fs::create_dir(to)?;
        return Ok(Files::Empty);
    }
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let partial = parent.join(format!(".{name}.tern-copy"));
    // A copy an earlier start did not finish; it is this base's own.
    if std::fs::symlink_metadata(&partial).is_ok() {
        std::fs::remove_dir_all(&partial)?;
    }
    match tern_server_files::tree::copy(from, &partial, &[])
        .and_then(|()| std::fs::rename(&partial, to))
    {
        Ok(()) => Ok(Files::Copied),
        Err(error) => {
            let _ = std::fs::remove_dir_all(&partial);
            std::fs::create_dir(to)?;
            Ok(Files::Failed(error.to_string()))
        }
    }
}

impl Projects {
    /// Points an earlier No project of this base dir (`<base dir>/scratch`) at this server's
    /// scratch folder (`~/.tern/scratch`) without moving its threads' folders, and moves a No
    /// project copied from another base dir into this server's scratch, with the folders of its
    /// threads and of the projects made from them (the module's docs). Run once as own mode opens;
    /// a repair a crash cut short goes on at the next start, since the No project moves last.
    pub fn repair_scratch(&self, base_dir: &Path) -> Vec<Moved> {
        let mut moved = Vec::new();
        if let Err(failure) = self.repair_scratch_into(base_dir, &mut moved) {
            tracing::warn!(
                ?failure,
                "the No project was not moved to this server's scratch"
            );
        }
        moved
    }

    fn repair_scratch_into(&self, base_dir: &Path, moved: &mut Vec<Moved>) -> Result<(), Failure> {
        let scratch = self
            .threads
            .scratch_root()
            .map_err(|error| Failure::operation("resolve-scratch", error))?;
        let former = std::path::absolute(base_dir.join("scratch"))
            .map_err(|error| Failure::operation("resolve-former-scratch", error))?;
        let scratch_text = scratch.to_string_lossy().into_owned();
        let projects = self.db.read(live_projects)?;

        // This server's own earlier No project stays the same project (keeping its id, threads,
        // and any title or icon the user gave it) and only points at the new scratch folder.
        // Earlier threads keep working in `<base dir>/scratch/...` in place; nothing is copied.
        if !same_folder(&former, &scratch)
            && let Some(earlier) = projects
                .iter()
                .find(|row| same_folder(Path::new(&row.workspace_root), &former))
        {
            if let Some(owner) = self.project_in(&scratch)? {
                tracing::warn!(
                    project = earlier.project_id,
                    owner,
                    "the earlier No project stays at its former folder, since the new scratch already has one"
                );
                return Ok(());
            }
            // The next thread makes the folder as well, so the project moves even without it.
            if let Err(error) = std::fs::create_dir_all(&scratch) {
                tracing::warn!(%error, folder = scratch_text, "could not make the scratch folder");
            }
            self.move_project(&earlier.project_id, &earlier.workspace_root, &scratch_text)?;
            let entry = Moved {
                kind: "project",
                id: earlier.project_id.clone(),
                from: earlier.workspace_root.clone(),
                to: scratch_text,
                files: None,
            };
            tracing::info!(
                kind = entry.kind,
                id = entry.id,
                from = entry.from,
                to = entry.to,
                "pointed the No project at this server's scratch"
            );
            moved.push(entry);
            return Ok(());
        }

        let Some(no_project) = projects.iter().find(|row| {
            is_no_project(row)
                && !same_folder(Path::new(&row.workspace_root), &scratch)
                && !same_folder(Path::new(&row.workspace_root), &former)
        }) else {
            return Ok(());
        };
        let old_root = PathBuf::from(&no_project.workspace_root);
        // A destination inside the old scratch would be written under the other base.
        if scratch.starts_with(&old_root) {
            return Ok(());
        }
        if let Some(owner) = self.project_in(&scratch)? {
            tracing::warn!(
                project = no_project.project_id,
                owner,
                "a No project from another base dir stays, since this base's scratch has one"
            );
            return Ok(());
        }
        let in_old_root = |folder: &str| Path::new(folder).parent() == Some(old_root.as_path());
        let destination =
            |folder: &str| scratch.join(Path::new(folder).file_name().unwrap_or_default());
        // Each old folder is copied once, however many threads work in it.
        let mut brought: HashMap<String, Files> = HashMap::new();
        let mut bring_once = |from: &str, to: &Path| -> Result<Files, Failure> {
            if let Some(files) = brought.get(from) {
                return Ok(match files {
                    Files::Copied | Files::Empty => Files::Kept,
                    other => other.clone(),
                });
            }
            let files = bring(Path::new(from), to)
                .map_err(|error| Failure::operation("copy-folder", error))?;
            brought.insert(from.to_owned(), files.clone());
            Ok(files)
        };

        // Projects made from the old No project's threads, then its threads, then itself.
        for project in projects
            .iter()
            .filter(|row| in_old_root(&row.workspace_root))
        {
            let to = destination(&project.workspace_root);
            let files = bring_once(&project.workspace_root, &to)?;
            let to = to.to_string_lossy().into_owned();
            self.move_project(&project.project_id, &project.workspace_root, &to)?;
            moved.push(Moved {
                kind: "project",
                id: project.project_id.clone(),
                from: project.workspace_root.clone(),
                to,
                files: Some(files),
            });
        }
        for (thread_id, folder) in self.db.read(thread_folders)? {
            if !in_old_root(&folder) {
                continue;
            }
            let to = destination(&folder);
            let files = bring_once(&folder, &to)?;
            let to = to.to_string_lossy().into_owned();
            if let Err(error) = self.threads.repoint_worktree(&thread_id, &folder, &to) {
                tracing::warn!(thread = thread_id, %error, "a No project thread was not moved");
                continue;
            }
            moved.push(Moved {
                kind: "thread",
                id: thread_id,
                from: folder,
                to,
                files: Some(files),
            });
        }
        std::fs::create_dir_all(&scratch)
            .map_err(|error| Failure::operation("make-scratch", error))?;
        self.move_project(
            &no_project.project_id,
            &no_project.workspace_root,
            &scratch_text,
        )?;
        moved.push(Moved {
            kind: "project",
            id: no_project.project_id.clone(),
            from: no_project.workspace_root.clone(),
            to: scratch_text,
            files: None,
        });
        for entry in moved.iter() {
            tracing::info!(
                kind = entry.kind,
                id = entry.id,
                from = entry.from,
                to = entry.to,
                files = ?entry.files,
                "moved to this base's scratch"
            );
        }
        Ok(())
    }

    /// `project.meta.update` with the project's new folder, as the server dispatches it.
    fn move_project(&self, project_id: &str, from: &str, to: &str) -> Result<(), Failure> {
        let command = Command::MetaUpdate {
            command_id: format!("server:scratch-root:{}", uuid::Uuid::new_v4()),
            project_id: project_id.to_owned(),
            title: None,
            workspace_root: Some(to.to_owned()),
            tracked_folders: None,
            defaults: Vec::new(),
        };
        self.commit(command, None)?;
        self.enrichment.invalidate([from, to]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;
    use tern_server_paths::testing::{snapshot, under};

    use super::*;

    fn thread_payload(id: &str, project: &str, folder: &Path, deleted: bool) -> String {
        let deleted_at = deleted.then_some("2026-12-01T00:00:00.000Z");
        json!({
            "createdBy": "user", "creationSource": "web", "id": id, "projectId": project,
            "title": "Thread", "providerInstanceId": "codex",
            "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
            "runtimeMode": "full-access", "interactionMode": "default", "branch": null,
            "worktreePath": folder, "pullRequests": [], "activeProviderThreadId": null,
            "lineage": { "parentThreadId": null, "relationshipToParent": null, "rootThreadId": id },
            "forkedFrom": null, "createdAt": "2026-11-29T07:56:46.080Z",
            "updatedAt": "2026-11-29T07:56:46.080Z", "archivedAt": null, "settledOverride": null,
            "settledAt": null, "snoozedUntil": null, "snoozedAt": null, "lastVisitedAt": null,
            "deletedAt": deleted_at,
        })
        .to_string()
    }

    fn insert_thread(projects: &Projects, id: &str, project: &str, folder: &Path, deleted: bool) {
        let payload = thread_payload(id, project, folder, deleted);
        let deleted_at = deleted.then_some("2026-12-01T00:00:00.000Z");
        projects
            .db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, \
                     title, default_provider, runtime_mode, interaction_mode, created_at, \
                     updated_at, deleted_at, payload_json) VALUES (?1, ?2, 'Thread', 'codex', \
                     'full-access', 'default', '2026-11-29T07:56:46.080Z', \
                     '2026-11-29T07:56:46.080Z', ?3, ?4)",
                    rusqlite::params![id, project, deleted_at, payload],
                )
            })
            .unwrap();
    }

    async fn create(projects: &Arc<Projects>, id: &str, title: &str, root: &Path) {
        projects
            .mutate(&json!({
                "type": "project.create", "commandId": format!("c-{id}"), "projectId": id,
                "title": title, "workspaceRoot": root,
            }))
            .await
            .unwrap();
    }

    fn root_of(projects: &Projects, id: &str) -> String {
        projects
            .db
            .read(|tx| {
                tx.query_row(
                    "SELECT workspace_root FROM projection_projects WHERE project_id = ?1",
                    [id],
                    |row| row.get(0),
                )
            })
            .unwrap()
    }

    fn thread(projects: &Projects, id: &str) -> Value {
        let payload: String = projects
            .db
            .read(|tx| {
                tx.query_row(
                    "SELECT payload_json FROM orchestration_v2_projection_threads \
                     WHERE thread_id = ?1",
                    [id],
                    |row| row.get(0),
                )
            })
            .unwrap();
        serde_json::from_str(&payload).unwrap()
    }

    #[tokio::test]
    async fn a_copied_no_project_moves_into_this_base_and_leaves_the_other_untouched() {
        let (dir, projects) = crate::tests::projects();
        let base = dir.path().to_path_buf();
        let other_dir = tempfile::tempdir().unwrap();
        let other = tern_server_files::canonicalize(other_dir.path()).unwrap();
        let old = other.join("scratch");
        let notes = old.join("2026-11-29-notes-abcd1234");
        std::fs::create_dir_all(notes.join("src")).unwrap();
        std::fs::write(notes.join("src/main.rs"), "fn main() {}\n").unwrap();
        let promoted = old.join("2026-11-29-app-ef567890");
        std::fs::create_dir_all(&promoted).unwrap();
        std::fs::write(promoted.join("README.md"), "# App\n").unwrap();
        // A folder named scratch that is somebody's own project.
        let own_scratch = under(&other, "code/scratch");
        std::fs::create_dir_all(&own_scratch).unwrap();

        create(&projects, "np", "No project", &old).await;
        create(&projects, "app", "App", &promoted).await;
        create(&projects, "mine", "scratch", &own_scratch).await;
        insert_thread(&projects, "t-notes", "np", &notes, false);
        insert_thread(&projects, "t-notes-2", "np", &notes, false);
        insert_thread(&projects, "t-app", "app", &promoted, false);
        insert_thread(
            &projects,
            "t-gone",
            "np",
            &old.join("2026-11-30-gone-1"),
            false,
        );
        insert_thread(
            &projects,
            "t-deleted",
            "np",
            &old.join("2026-11-30-deleted-2"),
            true,
        );
        let before = snapshot(&other).unwrap();

        let moved = projects.repair_scratch(&base);

        assert_eq!(
            snapshot(&other).unwrap(),
            before,
            "the other base's files are only read"
        );
        let scratch = base.join(".tern").join("scratch");
        let new = |name: &str| scratch.join(name).to_string_lossy().into_owned();
        assert_eq!(root_of(&projects, "np"), scratch.to_string_lossy());
        assert_eq!(root_of(&projects, "app"), new("2026-11-29-app-ef567890"));
        assert_eq!(root_of(&projects, "mine"), own_scratch.to_string_lossy());
        for (id, name) in [
            ("t-notes", "2026-11-29-notes-abcd1234"),
            ("t-notes-2", "2026-11-29-notes-abcd1234"),
            ("t-app", "2026-11-29-app-ef567890"),
            ("t-gone", "2026-11-30-gone-1"),
        ] {
            let thread = thread(&projects, id);
            assert_eq!(thread["worktreePath"], json!(new(name)), "{id}");
            // Nobody worked in it, so it keeps its place.
            assert_eq!(thread["updatedAt"], "2026-11-29T07:56:46.080Z", "{id}");
        }
        assert_eq!(
            thread(&projects, "t-deleted")["worktreePath"],
            json!(old.join("2026-11-30-deleted-2"))
        );
        // The files came along.
        let copy = scratch.join("2026-11-29-notes-abcd1234");
        assert_eq!(
            std::fs::read_to_string(copy.join("src/main.rs")).unwrap(),
            "fn main() {}\n"
        );
        assert_eq!(
            std::fs::read_to_string(scratch.join("2026-11-29-app-ef567890/README.md")).unwrap(),
            "# App\n"
        );
        assert!(scratch.join("2026-11-30-gone-1").is_dir());
        assert!(!scratch.join("2026-11-30-deleted-2").exists());
        let files: Vec<_> = moved
            .iter()
            .map(|moved| (moved.kind, moved.id.as_str(), moved.files.clone()))
            .collect();
        assert_eq!(
            files,
            [
                ("project", "app", Some(Files::Copied)),
                ("thread", "t-app", Some(Files::Kept)),
                ("thread", "t-gone", Some(Files::Empty)),
                ("thread", "t-notes", Some(Files::Copied)),
                ("thread", "t-notes-2", Some(Files::Kept)),
                ("project", "np", None),
            ]
        );

        // The moves are events, as a server dispatches them.
        let events: i64 = projects
            .db
            .read(|tx| {
                tx.query_row(
                    "SELECT COUNT(*) FROM orchestration_events WHERE command_id LIKE 'server:%' \
                     AND (json_extract(payload_json, '$.workspaceRoot') IS NOT NULL \
                     OR event_type = 'thread.metadata-updated')",
                    [],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(events, 6);
        // A second start finds nothing to move.
        assert_eq!(projects.repair_scratch(&base), []);
    }

    #[tokio::test]
    async fn a_base_that_has_its_own_no_project_keeps_the_copied_one_where_it_is() {
        let (dir, projects) = crate::tests::projects();
        let base = tern_server_files::canonicalize(dir.path()).unwrap();
        let other_dir = tempfile::tempdir().unwrap();
        let old = other_dir.path().join("scratch");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(base.join(".tern").join("scratch")).unwrap();
        create(
            &projects,
            "mine",
            "No project",
            &base.join(".tern").join("scratch"),
        )
        .await;
        create(&projects, "copied", "No project", &old).await;
        assert_eq!(projects.repair_scratch(&base), []);
        assert_eq!(root_of(&projects, "copied"), old.to_string_lossy());
    }

    // A home behind a link, or under a short name of Windows, spells the same folder two ways.
    #[tokio::test]
    async fn its_own_no_project_is_known_by_the_folder_behind_a_link() {
        let (dir, projects) = crate::tests::projects();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let elsewhere = tern_server_files::canonicalize(&elsewhere).unwrap();
        std::fs::create_dir(dir.path().join(".tern")).unwrap();
        let linked = dir.path().join(".tern").join("scratch");
        tern_server_paths::testing::link(&elsewhere, &linked).unwrap();
        create(&projects, "mine", "No project", &elsewhere).await;
        let other_dir = tempfile::tempdir().unwrap();
        let old = other_dir.path().join("scratch");
        std::fs::create_dir(&old).unwrap();
        create(&projects, "copied", "No project", &old).await;
        assert_eq!(projects.repair_scratch(dir.path()), []);
        assert_eq!(root_of(&projects, "copied"), old.to_string_lossy());
    }

    #[tokio::test]
    async fn an_earlier_no_project_points_at_home_scratch_without_moving_its_threads() {
        let (dir, projects) = crate::tests::projects();
        let base = dir.path().to_path_buf();
        let former = base.join("scratch");
        let existing_thread = former.join("2026-11-29-notes-abcd1234");
        let promoted = former.join("2026-11-29-app-ef567890");
        std::fs::create_dir_all(&existing_thread).unwrap();
        std::fs::write(existing_thread.join("notes.md"), "keep me here\n").unwrap();
        std::fs::create_dir_all(&promoted).unwrap();
        std::fs::write(promoted.join("README.md"), "# App\n").unwrap();

        // Even a No project the user renamed keeps its id and title when pointed at the new root.
        create(&projects, "np", "Quick questions", &former).await;
        create(&projects, "app", "App", &promoted).await;
        insert_thread(&projects, "t-old", "np", &existing_thread, false);
        let before = snapshot(&former).unwrap();

        let moved = projects.repair_scratch(&base);

        let home_scratch = base.join(".tern").join("scratch");
        assert_eq!(root_of(&projects, "np"), home_scratch.to_string_lossy());
        assert_eq!(root_of(&projects, "app"), promoted.to_string_lossy());
        assert_eq!(
            thread(&projects, "t-old")["worktreePath"],
            json!(existing_thread)
        );
        assert_eq!(snapshot(&former).unwrap(), before);
        assert!(!home_scratch.join("2026-11-29-notes-abcd1234").exists());
        assert_eq!(
            moved,
            [Moved {
                kind: "project",
                id: "np".into(),
                from: former.to_string_lossy().into_owned(),
                to: home_scratch.to_string_lossy().into_owned(),
                files: None,
            }]
        );
        // A second start is a no-op and makes no second No project.
        assert_eq!(projects.repair_scratch(&base), []);
        assert_eq!(projects.ensure_scratch().await.unwrap(), "np");
    }
}
