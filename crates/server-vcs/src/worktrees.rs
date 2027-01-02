//! A launch's worktrees (step 18f of `docs/bridge-to-rust.md`), ported from upstream's
//! `GitWorkflowService`, `GitManager.createWorktree`, the worktree parts of `GitVcsDriverCore`
//! and `worktreeRemoval.ts`, and the Git half of `ThreadLaunchService` the bridge ran
//! (`checkWorktreeBase`, `prepareInBackground`'s worktree, `worktreeFallbackBase`):
//!
//! - [`Worktrees::check_base`], before a launch writes anything;
//! - [`Worktrees::create`], the branch, the base and the worktree;
//! - [`Worktrees::current_branch`] and [`Worktrees::rename_branch`], a worktree's branch;
//! - [`Worktrees::remove`], an abandoned worktree and its branch;
//! - [`Worktrees::make_owned`], [`Worktrees::check_owned`] and [`Worktrees::remove_owned`], the
//!   worktrees a workflow run keeps, removed only when nothing in them can be lost;
//! - [`Worktrees::contents`] and [`Worktrees::difference`], what a worktree holds at one moment, so
//!   a review and an approval can name it;
//! - [`legacy::copy`], a worktree another base dir made, copied into this base's.
//!
//! Every command runs through the crate's bounded runner. Upstream's fast checkout cache (the
//! `fastWorktreeCheckout` setting, off by default), its cancellation of a creation in flight and
//! git-annex worktrees are not ported: a worktree here is always checked out by `git worktree
//! add`, a creation runs to its end, and a racily clean index is refreshed again before the
//! worktree is answered rather than in the background.

mod add;
mod check;
mod contents;
mod create;
pub mod legacy;
mod owned;
mod project_file;
mod remote;
mod remove;
mod rename;
mod run;
mod submodules;
mod task_folders;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use regex::Regex;
use serde_json::Value;
use tokio::sync::OwnedMutexGuard;

use crate::checkpoints::process::VcsProcess;

pub use contents::{Contents, Difference};
pub use create::Created;
pub use owned::{Kept, Made, Owned, Removal, Revision, Unclear};
pub use run::Error;
pub use task_folders::{CreatedTaskFolder, TaskFolderPlan};

/// The project a launch prepares in.
#[derive(Clone, Copy, Debug)]
pub struct Project<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub workspace_root: &'a str,
}

/// What a launch into a new worktree asked for: the ref it starts from, the branch it names
/// (a temporary one when `None`), and whether the base is fetched from its remote first.
#[derive(Clone, Copy, Debug)]
pub struct Base<'a> {
    pub base_ref: &'a str,
    pub branch: Option<&'a str>,
    pub start_from_origin: bool,
}

/// `isTemporaryWorktreeBranch`: `tern/<8 hex>`, `tern-<8 hex>`, or the `t3` and older
/// `t3code` names from before #910.
pub fn is_temporary_branch(name: &str) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed branch alternatives use balanced groups and bounded hex repetitions"
    )]
    static TEMPORARY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            "^(?:(?:tern|t3)[-/][0-9a-f]{8}|t3code(?:[-/][0-9a-f]{8}|/[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}))$",
        )
        .expect("a valid pattern")
    });
    TEMPORARY.is_match(&crate::git::trim(name).to_lowercase())
}

/// A project's value of a project-scoped setting (`resolveProjectSettings`): its override when
/// it has one, else the server's.
pub fn project_setting<'a>(settings: &'a Value, project_id: &str, key: &str) -> &'a Value {
    match settings["projectSettingsOverrides"][project_id].get(key) {
        Some(value) => value,
        None => &settings[key],
    }
}

/// The server's worktrees: where new ones go, and the Git that makes and removes them.
pub struct Worktrees {
    process: VcsProcess,
    /// The server's own worktrees folder, used while `worktreesDirectory` is empty.
    worktrees_dir: String,
    home: String,
    /// `withSharedConfigLock`: one lock per repository's common Git folder, held by every write
    /// to the config that worktrees share and by a rename's choice of a free name.
    config_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    task_folders: tokio::sync::Mutex<()>,
}

impl Worktrees {
    pub fn new(worktrees_dir: impl Into<String>, home: impl Into<String>) -> Self {
        Self {
            process: VcsProcess::new(),
            worktrees_dir: worktrees_dir.into(),
            home: home.into(),
            config_locks: Mutex::new(HashMap::new()),
            task_folders: tokio::sync::Mutex::new(()),
        }
    }

    /// Where new worktrees go for the `worktreesDirectory` setting (`resolveWorktreesDirectory`),
    /// or `None` when the setting is not an absolute folder.
    pub fn folder(&self, setting: &str) -> Option<String> {
        add::worktrees_directory(setting, &self.worktrees_dir, &self.home)
    }

    /// The server's own worktrees folder, used while `worktreesDirectory` is empty.
    pub fn default_folder(&self) -> &str {
        &self.worktrees_dir
    }

    /// The home folder the server uses for managed folders (`~/.tern/...`), when it has one.
    pub fn home(&self) -> Option<&std::path::Path> {
        (!self.home.is_empty()).then(|| std::path::Path::new(&self.home))
    }

    /// The shared config lock of `cwd`'s repository, or `None` outside one.
    async fn config_lock(&self, cwd: &str) -> run::Result<Option<OwnedMutexGuard<()>>> {
        let Some(common_dir) = self.common_dir(cwd).await? else {
            return Ok(None);
        };
        let lock = self
            .config_locks
            .lock()
            .map_err(|_| {
                Error::git(
                    "GitVcsDriver.sharedConfigLock",
                    "git",
                    cwd,
                    "Git configuration locks are unavailable. Restart the server and retry.",
                    &[],
                )
            })?
            .entry(common_dir)
            .or_default()
            .clone();
        Ok(Some(lock.lock_owned().await))
    }
}

#[cfg(test)]
mod tests;
