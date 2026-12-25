//! What a run changed in one of its worktrees, as a review reads it and a person approves it.
//!
//! - It is named by a [revision](REVISION): the commit the worktree is at and a tree of every file
//!   in it, committed or not (`Worktrees::contents`). A review reads the patch of that tree, and
//!   an approval of it holds only while the worktree has the same revision.
//! - It is read once no agent is at work in the worktree, a person's own turn there included.

use serde_json::{Value, json};

use super::{Workspaces, Worktree, at_work};
use crate::outcome::read_until;
use crate::workflows::plan::WORKTREES;
use crate::workflows::store::cut;
use crate::workflows::{WorktreeState, sentence};

/// The field of the changes that an approval names: the worktree, its commit and its tree.
pub const REVISION: &str = "revision";
/// The field with the patch a review reads. Clients do not get it: they can show the worktree.
pub const PATCH: &str = "patch";

/// How much of a patch a review gets, in UTF-16 units. What is before it still fits in a quote
/// ([`QUOTED_LIMIT`](crate::workflows::agent::QUOTED_LIMIT)).
const PATCH_LIMIT: usize = 40_000;
/// Enough bytes for more than [`PATCH_LIMIT`], so a patch cut there is known to be.
const PATCH_BYTES: usize = 256 * 1024;

/// How much `changes` are, in words.
pub fn size(changes: &Value) -> String {
    let files = match changes["files"].as_u64() {
        Some(1) => "1 file".to_owned(),
        files => format!("{} files", files.unwrap_or_default()),
    };
    let lines = |key: &str| changes[key].as_u64().unwrap_or_default();
    format!("+{} −{} lines in {files}", lines("added"), lines("deleted"))
}

impl Workspaces {
    /// What the run changed in its worktree `name` since the commit it started from, for a review.
    /// `Err` when it changed nothing or tern cannot tell all of it.
    pub(in crate::workflows) async fn changes(
        &self,
        run_id: &str,
        name: &str,
    ) -> Result<Value, String> {
        let changes = self.changed(run_id, name, PATCH_LIMIT).await?;
        if changes["files"] == 0 {
            return Err(format!(
                "the worktree {} has no changes. Read in the thread of the step before it why, and \
                 ask the agent there to go on if it should.",
                self.current(run_id, name).await?.path
            ));
        }
        Ok(changes)
    }

    /// The same of each of the run's worktrees `names`, with one patch that has the start of what
    /// was changed in each, and how much that is in all. `Err` when nothing changed in any of them.
    pub(in crate::workflows) async fn changes_in_all(
        &self,
        run_id: &str,
        names: &[&str],
    ) -> Result<Value, String> {
        let limit = PATCH_LIMIT / names.len().max(1);
        let (mut read, mut patches) = (Vec::new(), Vec::new());
        for name in names {
            let mut changes = self
                .changed(run_id, name, limit)
                .await
                .map_err(|why| format!("tern cannot tell what was changed in {name}: {why}"))?;
            let patch = changes
                .as_object_mut()
                .and_then(|fields| fields.shift_remove(PATCH));
            let branch = changes["branch"].as_str().unwrap_or_default();
            patches.push(format!(
                "In the worktree {name}, on the branch {branch}: {}",
                match changes["files"] == 0 {
                    true => "no changes.",
                    false => patch.as_ref().and_then(Value::as_str).unwrap_or_default(),
                }
            ));
            read.push(changes);
        }
        let sum = |key: &str| read.iter().filter_map(|one| one[key].as_u64()).sum::<u64>();
        let (files, added, deleted) = (sum("files"), sum("added"), sum("deleted"));
        if files == 0 && !names.is_empty() {
            return Err(format!(
                "the worktrees {} have no changes. Read in the threads of the steps before it why, \
                 and ask the agents there to go on if they should.",
                names.join(", ")
            ));
        }
        Ok(json!({
            WORKTREES: read, "files": files, "added": added, "deleted": deleted,
            PATCH: patches.join("\n\n"),
        }))
    }

    /// What the run changed in its worktree `name` since the commit it started from, which can be
    /// nothing, with at most `patch_limit` UTF-16 units of the patch. `Err` when tern cannot tell
    /// all of it.
    pub(in crate::workflows) async fn changed(
        &self,
        run_id: &str,
        name: &str,
        patch_limit: usize,
    ) -> Result<Value, String> {
        let path = self.current(run_id, name).await?.path;
        let quiet = read_until(self.threads.db(), move |transaction| {
            Ok(at_work(transaction, &path)?.is_none().then_some(()))
        });
        quiet
            .await
            .map_err(|error| sentence(&error))?
            .ok_or("the server closed its database.")?;

        let made = self.usable(run_id, name).await?;
        let unread = |error: tern_server_vcs::worktrees::Error| sentence(&error.message);
        let worktrees = self.threads.worktrees();
        let contents = worktrees.contents(&made.path).await.map_err(unread)?;
        let (base, tree) = (&made.base_commit, &contents.tree);
        let difference = worktrees
            .difference(&made.path, base, tree, PATCH_BYTES)
            .await
            .map_err(unread)?;
        let mut changes = json!({
            REVISION: { "worktree": name, "commit": contents.commit, "tree": tree },
            "branch": made.branch,
            "baseRef": made.base_ref,
            "baseCommit": base,
            "files": difference.files,
            "added": difference.added,
            "deleted": difference.deleted,
        });
        let start = cut(&difference.patch, patch_limit);
        let more = if start.len() < difference.patch.len() {
            "\n\nThe patch goes on. Read the rest with the command above."
        } else {
            ""
        };
        changes[PATCH] = json!(format!(
            "{}. All of it: git diff {base} {tree}\n\n{start}{more}",
            size(&changes)
        ));
        Ok(changes)
    }

    /// Whether the worktree still has the `approved` [revision](REVISION). `Err` says why not.
    pub(in crate::workflows) async fn unchanged(
        &self,
        run_id: &str,
        approved: &Value,
    ) -> Result<(), String> {
        let text = |key: &str| approved[key].as_str().unwrap_or_default();
        let made = self.usable(run_id, text("worktree")).await?;
        let path = made.path.clone();
        let busy = self
            .store
            .blocking(move |store| store.snapshot(|transaction| Ok(at_work(transaction, &path)?)))
            .await
            .map_err(|error| sentence(&error.to_string()))?;
        if let Some(thread) = busy {
            return Err(format!(
                "the thread \"{thread}\" is at work in the worktree {}, so what was reviewed can \
                 still change. Wait for it to finish, or stop it.",
                made.path
            ));
        }
        let now = self
            .threads
            .worktrees()
            .contents(&made.path)
            .await
            .map_err(|error| sentence(&error.message))?;
        let changed = if now.tree != text("tree") {
            "files in it were changed"
        } else if now.commit != text("commit") {
            "its branch is at another commit"
        } else {
            return Ok(());
        };
        Err(format!(
            "the worktree {} is not as it was reviewed, because {changed} since.",
            made.path
        ))
    }

    /// The run's worktree `name`, once it is surely still the run's.
    pub(super) async fn usable(&self, run_id: &str, name: &str) -> Result<Worktree, String> {
        let worktree = self.current(run_id, name).await?;
        let project = self
            .project(&worktree.project_id)
            .await
            .map_err(|error| sentence(&error.to_string()))?
            .ok_or_else(|| format!("its project {} is not in tern.", worktree.project_id))?;
        self.still_owned(run_id, &project, worktree).await
    }

    async fn current(&self, run_id: &str, name: &str) -> Result<Worktree, String> {
        let (id, wanted) = (run_id.to_owned(), name.to_owned());
        self.store
            .blocking(move |store| store.current_worktree(&id, &wanted))
            .await
            .map_err(|error| sentence(&error.to_string()))?
            .filter(|worktree| worktree.state == WorktreeState::Kept)
            .ok_or_else(|| format!("the run has no worktree {name}."))
    }
}
