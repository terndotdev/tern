//! The No project's folders, ported from `project/ManagedProjectFolders.ts`
//! (`scratchFolderRoot`, `folderForThread`) and `@t3tools/shared/path`
//! (`foldLatinDiacritics`, which `tern-server-text-generation` keeps for branch names too):
//! each new No project thread works in a folder of its own, directly in
//! `~/.tern/scratch` (or `<base dir>/scratch` when there is no home).
//!
//! Earlier threads stay in `<base dir>/scratch` where they were made so their agent sessions keep
//! working. A database copied from another base dir keeps that base's scratch folders; own mode
//! moves what it finds there into this server's scratch when it opens (`repoint_worktree`, and
//! the project side in `tern-server-projects`), and never writes under the other base.

use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rusqlite::Transaction;
use serde_json::json;

use super::decide::{Event, Plan, Refusal};
use super::launch::{commit_internal, project_root};
use super::{Threads, thread};

/// The base dir's `scratch`, where No project threads kept their folders before
/// `~/.tern/scratch`, and where new ones still go when there is no home.
pub fn former_scratch_root(state_dir: &Path) -> Option<PathBuf> {
    Some(state_dir.parent()?.join("scratch"))
}

/// `scratchFolderRoot`: where new No project threads keep their folders: `~/.tern/scratch`
/// beside `~/.tern/worktrees`, or `<base dir>/scratch` without a home.
pub fn scratch_root(state_dir: &Path, home: Option<&Path>) -> Option<PathBuf> {
    match home.filter(|home| !home.as_os_str().is_empty()) {
        Some(home) => Some(home.join(".tern").join("scratch")),
        None => former_scratch_root(state_dir),
    }
}

/// `folderWords`: up to five ASCII words of the text, at most 48 characters.
fn folder_words(text: &str) -> String {
    let lower = tern_server_text_generation::fold_latin_diacritics(text).to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|word| !word.is_empty())
        .take(5)
        .collect();
    let joined = words.join("-");
    // ASCII only, so a byte slice is a character slice.
    joined[..joined.len().min(48)]
        .trim_end_matches('-')
        .to_owned()
}

/// `folderForThread`: claims a new folder for a No project thread directly in `root`, named for
/// the day, the first words of `text` and the thread's id. A non-recursive create claims a name
/// atomically, so a racer moves on to the next one.
pub fn folder_for_thread(root: &Path, thread_id: &str, text: &str) -> io::Result<PathBuf> {
    let date = super::thread::iso(Timestamp::now().as_millisecond());
    let date = &date[..10];
    let words = folder_words(text);
    let id: String = thread_id
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    let folder_for = |id_part: &str| {
        let parts: Vec<&str> = [date, words.as_str(), id_part]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
        root.join(parts.join("-"))
    };
    std::fs::create_dir_all(root)?;
    let full = folder_for(&id);
    for attempt in 1.. {
        let folder = match attempt {
            1 => folder_for(&id[id.len().saturating_sub(8)..]),
            2 => full.clone(),
            _ => {
                let uuid = uuid::Uuid::new_v4().to_string();
                PathBuf::from(format!("{}-{}", full.display(), &uuid[..8]))
            }
        };
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    unreachable!("the attempts never end")
}

/// The thread's recorded folder moved from `from` to `to`, as a `thread.metadata-updated`
/// event. It keeps the thread's `updatedAt`, since nobody worked in the thread.
pub(super) fn repoint(
    transaction: &Transaction<'_>,
    thread_id: &str,
    from: &str,
    to: &str,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let mut thread = match thread::read(transaction, thread_id)? {
        None => return Ok(Err(Refusal::Missing)),
        Some(Err(_)) => {
            return Ok(Err(Refusal::NotApplied(
                "a thread whose stored payload Rust cannot write back exactly".to_owned(),
            )));
        }
        Some(Ok(thread)) => thread,
    };
    if thread.deleted() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} is deleted."
        ))));
    }
    if thread.text("worktreePath") != Some(from) {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} worktree changed before the metadata update could be applied."
        ))));
    }
    thread.set("worktreePath", json!(to));
    let Ok(payload) = thread.encode() else {
        return Ok(Err(Refusal::NotApplied(
            "a thread Rust cannot write exactly".to_owned(),
        )));
    };
    Ok(Ok(Plan {
        events: vec![Event {
            kind: "thread.metadata-updated",
            thread_id: thread_id.to_owned(),
            provider_instance_id: thread.provider_instance_id().map(str::to_owned),
            occurred_at: super::thread::iso(Timestamp::now().as_millisecond()),
            thread: Some(payload.clone()),
            payload,
            ..Event::default()
        }],
        ..Plan::default()
    }))
}

/// Upstream's `threadHasUnfinishedWork`: unfinished runs (including queued) or open runtime
/// requests block moving a thread to another project.
pub fn has_unfinished_work(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<bool> {
    let active_run: bool = transaction
        .prepare_cached(
            "SELECT EXISTS ( \
               SELECT 1 FROM orchestration_v2_projection_runs \
               WHERE thread_id = ?1 \
                 AND status NOT IN ('completed', 'failed', 'cancelled', 'interrupted', 'rolled_back') \
             ) OR EXISTS ( \
               SELECT 1 FROM orchestration_v2_projection_runtime_requests \
               WHERE thread_id = ?1 AND status = 'pending' \
             )",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    Ok(active_run)
}

/// Internal `thread.project.adopt-folder` command (`Orchestrator.ts`): moves a thread into a
/// project rooted at the folder the thread already works in, clearing `worktreePath`.
fn adopt_folder_plan(
    transaction: &Transaction<'_>,
    thread_id: &str,
    project_id: &str,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let mut thread = match thread::read(transaction, thread_id)? {
        None => return Ok(Err(Refusal::Missing)),
        Some(Err(_)) => {
            return Ok(Err(Refusal::NotApplied(
                "a thread whose stored payload Rust cannot write back exactly".to_owned(),
            )));
        }
        Some(Ok(thread)) => thread,
    };
    if thread.deleted() {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} is deleted."
        ))));
    }
    if has_unfinished_work(transaction, thread_id)? {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} still has work in progress. Finish or stop it first."
        ))));
    }
    let current_root = thread
        .text("projectId")
        .map(|id| project_root(transaction, id))
        .transpose()?
        .flatten();
    let Some(target_root) = project_root(transaction, project_id)? else {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} cannot move to missing project {project_id}."
        ))));
    };
    // The thread always lands in the project root, so the move must not change its cwd.
    let cwd = thread
        .text("worktreePath")
        .map(str::to_owned)
        .or(current_root);
    if cwd.as_deref() != Some(target_root.as_str()) {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {thread_id} does not work in {target_root}."
        ))));
    }
    let now = super::thread::iso(Timestamp::now().as_millisecond());
    thread.set("projectId", json!(project_id));
    thread.set("worktreePath", serde_json::Value::Null);
    thread.set("updatedAt", json!(now));
    let Ok(payload) = thread.encode() else {
        return Ok(Err(Refusal::NotApplied(
            "a thread Rust cannot write exactly".to_owned(),
        )));
    };
    Ok(Ok(Plan {
        events: vec![Event {
            kind: "thread.metadata-updated",
            thread_id: thread_id.to_owned(),
            provider_instance_id: thread.provider_instance_id().map(str::to_owned),
            occurred_at: now,
            thread: Some(payload.clone()),
            payload,
            ..Event::default()
        }],
        ..Plan::default()
    }))
}

impl Threads {
    /// The home folder this server uses for managed folders (`~/.tern/...`), when it has one.
    pub fn home(&self) -> Option<&Path> {
        self.worktrees.home()
    }

    /// Where new No project threads keep their folders on this server ([`scratch_root`]), as an
    /// absolute path.
    pub fn scratch_root(&self) -> io::Result<PathBuf> {
        let root = scratch_root(&self.state_dir, self.home())
            .ok_or_else(|| io::Error::other("the server's data folder has no parent folder"))?;
        std::path::absolute(root)
    }

    /// The base dir's `scratch`, where earlier No project threads kept their folders before
    /// `~/.tern/scratch`, as an absolute path.
    pub fn former_scratch_root(&self) -> io::Result<PathBuf> {
        let root = former_scratch_root(&self.state_dir)
            .ok_or_else(|| io::Error::other("the server's data folder has no parent folder"))?;
        std::path::absolute(root)
    }

    /// Moves a thread's recorded folder from `from` to `to` (`thread.metadata.update`, as the
    /// server dispatches it), unless the thread is deleted or works elsewhere by now. It only
    /// writes the database; the folder's files are the caller's.
    pub fn repoint_worktree(&self, thread_id: &str, from: &str, to: &str) -> Result<(), String> {
        self.repoint_folder("scratch-folder", thread_id, from, to)
    }

    /// [`Self::repoint_worktree`] under a command id that says which repair moved it.
    pub(super) fn repoint_folder(
        &self,
        repair: &str,
        thread_id: &str,
        from: &str,
        to: &str,
    ) -> Result<(), String> {
        let command_id = format!("server:{repair}:{}", uuid::Uuid::new_v4());
        self.db
            .write(|transaction| {
                let plan = repoint(transaction, thread_id, from, to)?;
                commit_internal(
                    transaction,
                    &command_id,
                    thread_id,
                    "thread.metadata.update",
                    plan,
                )
            })
            .map_err(|error| error.to_string())?
            .map(|_| ())
    }

    /// Internal `thread.project.adopt-folder`: moves `thread_id` into `project_id` whose
    /// `workspaceRoot` is the folder the thread already works in, clearing `worktreePath`.
    pub fn adopt_folder(
        &self,
        thread_id: &str,
        project_id: &str,
        command_id: &str,
    ) -> Result<(), String> {
        self.db
            .write(|transaction| {
                let plan = adopt_folder_plan(transaction, thread_id, project_id)?;
                commit_internal(
                    transaction,
                    command_id,
                    thread_id,
                    "thread.project.adopt-folder",
                    plan,
                )
            })
            .map_err(|error| error.to_string())?
            .map(|_| ())
    }
}
