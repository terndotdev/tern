//! `GitVcsDriverCore.createWorktree` as `GitManager.createWorktree` calls it for a launch: the
//! project folder must be the repository or a tracked folder in it, the worktree goes to a
//! stable folder per branch under the worktrees folder, its branch is created from the start
//! ref, the checkout honors `tern.json`'s sparse patterns, submodules are initialized as the
//! settings or `tern.json` say, the index is refreshed, and the branch records its base.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use super::Worktrees;
use super::create::Start;
use super::project_file::{self, ProjectFile};
use super::remote::split_remote_ref;
use super::run::{Call, Error, NO_TIMEOUT, Result};
use crate::git::trim;
use tern_server_files::node;
use tern_server_files::project_file::NAMES;

/// What a branch's base is recorded as: the ref and the branch it names.
struct BranchBase {
    base_ref: String,
    branch_name: String,
}

/// How a worktree's files are checked out and what its branch records, read before anything is made.
pub(super) struct Checkout {
    /// `checkout.workers` as a config argument.
    workers: String,
    /// The sparse patterns of the start ref's project file; `None` for every file.
    sparse: Option<String>,
    base: Option<BranchBase>,
}

pub(super) struct TaskDestination<'a> {
    pub path: &'a str,
    /// The outer rollback must keep this path and any checkout containing it when Git
    /// could not remove a partial checkout here.
    pub kept: &'a mut Option<String>,
}

/// `resolveWorktreesDirectory`: the setting when it is an absolute folder that is not a root,
/// the server's own folder when it is empty, and `None` otherwise.
pub(super) fn worktrees_directory(setting: &str, default: &str, home: &str) -> Option<String> {
    if setting.is_empty() {
        return Some(default.to_owned());
    }
    let expanded = node::expand_home(setting, home);
    if !node::is_absolute(&expanded) {
        return None;
    }
    let resolved = node::resolve(&[&expanded])?;
    (node::dirname(&resolved) != resolved).then_some(resolved)
}

/// The folder name a branch's worktree gets: the branch, dashed, cut to 23 UTF-8 bytes, then
/// the first 16 hex digits of the SHA-256 of `<common dir>\0<branch>`.
pub(super) fn folder_name(common_dir: &str, branch: &str) -> String {
    let identity = format!("{common_dir}\0{branch}");
    let digest = ring::digest::digest(&ring::digest::SHA256, identity.as_bytes());
    let hash: String = digest.as_ref()[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut prefix = String::new();
    for character in branch.replace('/', "-").chars() {
        if prefix.len() + character.len_utf8() > 23 {
            break;
        }
        prefix.push(character);
    }
    format!("{prefix}-{hash}")
}

impl Worktrees {
    /// Makes a worktree of `cwd` on `new_branch`, created from `start_ref`, and answers its
    /// path. `base_ref_name` is the base the branch records.
    pub(super) async fn add(
        &self,
        project_id: &str,
        cwd: &str,
        start_ref: &str,
        new_branch: &str,
        base_ref_name: &str,
        settings: &Value,
    ) -> Result<String> {
        self.add_branch(
            project_id,
            cwd,
            &Start {
                start_ref: start_ref.to_owned(),
                base_ref_name: base_ref_name.to_owned(),
            },
            (new_branch, false),
            None,
            settings,
        )
        .await
    }

    /// Check out an already materialized PR branch, preserving it on a failed worktree add.
    pub(crate) async fn add_pull_request(
        &self,
        project_id: &str,
        cwd: &str,
        branch: &str,
        settings: &Value,
    ) -> Result<String> {
        self.add_branch(
            project_id,
            cwd,
            &Start {
                start_ref: format!("refs/heads/{branch}"),
                base_ref_name: String::new(),
            },
            (branch, true),
            None,
            settings,
        )
        .await
    }

    pub(super) async fn add_branch(
        &self,
        project_id: &str,
        cwd: &str,
        start: &Start,
        (new_branch, exists): (&str, bool),
        task: Option<TaskDestination<'_>>,
        settings: &Value,
    ) -> Result<String> {
        const OPERATION: &str = "GitVcsDriver.createWorktree";
        let start_ref = start.start_ref.as_str();
        for name in [start_ref, new_branch] {
            if name != "-" && name.starts_with('-') {
                return Err(Error::git(
                    OPERATION,
                    "git",
                    cwd,
                    "Ref names cannot start with '-'.",
                    &[],
                ));
            }
        }
        self.refuse_untracked_folder(cwd).await?;
        let path = match &task {
            Some(task) => task.path.to_owned(),
            None => {
                self.worktree_path(cwd, new_branch, settings["worktreesDirectory"].as_str())
                    .await?
            }
        };
        // Read before the branch exists, so a missing pattern file leaves nothing behind.
        let checkout = self.read_checkout(cwd, start).await?;
        if !exists {
            self.create_branch_at(cwd, new_branch, start_ref).await?;
        }
        let timeout = if task.is_some() {
            Duration::from_secs(600)
        } else {
            NO_TIMEOUT
        };
        if let Err(error) = self
            .check_out(cwd, &path, new_branch, &checkout, timeout, task.is_none())
            .await
        {
            // Its branch goes too. A failed hook keeps its worktree, as Git does and upstream keeps
            // it, and Git then refuses to delete the branch checked out there.
            let cleanup = match (&task, exists) {
                (Some(task), false) => {
                    self.remove_task_checkout(cwd, task.path, new_branch, true)
                        .await
                }
                (None, false) => self.delete_branch(cwd, new_branch, true).await,
                _ => Ok(()),
            };
            if let Err(cleanup) = cleanup {
                if let Some(task) = task {
                    *task.kept = Some(path);
                }
                tracing::warn!(error = %cleanup.message, "could not clean up a failed worktree or its branch");
            }
            return Err(error);
        }

        self.complete_files(project_id, &path, settings, timeout)
            .await;
        self.record_base(cwd, new_branch, &checkout).await;
        Ok(path)
    }

    /// What checking out `start` needs, read without making anything.
    pub(super) async fn read_checkout(&self, cwd: &str, start: &Start) -> Result<Checkout> {
        let sparse = self.sparse_patterns(cwd, &start.start_ref).await?;
        let (workers, base) = tokio::join!(self.config_value(cwd, "checkout.workers"), async {
            match start.base_ref_name.is_empty() {
                true => Ok(None),
                false => self.branch_base(cwd, &start.base_ref_name).await,
            }
        });
        Ok(Checkout {
            workers: format!("checkout.workers={}", workers?.as_deref().unwrap_or("0")),
            sparse,
            base: base?,
        })
    }

    /// What follows a new worktree's checkout: its submodules, and an index Git need not read
    /// its files again for. It can run again on a worktree whose creation was cut short here.
    pub(super) async fn complete_files(
        &self,
        project_id: &str,
        path: &str,
        settings: &Value,
        timeout: Duration,
    ) {
        self.init_submodules(project_id, path, settings, timeout)
            .await;
        if let Err(error) = self.refresh_index(path).await {
            tracing::warn!(error = %error.message, "worktree index refresh failed; Git keeps re-reading its files until the index is rewritten");
        }
    }

    /// A tracked subfolder is a monorepo package; an untracked one only sits inside the
    /// repository, which has no worktree of it to make.
    pub(super) async fn refuse_untracked_folder(&self, cwd: &str) -> Result<()> {
        let quick = Duration::from_secs(5);
        let prefix = self
            .stdout(
                Call::new(
                    "GitVcsDriver.createWorktree.checkRoot",
                    cwd,
                    &["rev-parse", "--show-prefix"],
                )
                .timeout(quick),
            )
            .await?;
        if prefix.trim().is_empty() {
            return Ok(());
        }
        let tracked = self
            .git(
                Call::new(
                    "GitVcsDriver.createWorktree.checkTracked",
                    cwd,
                    &["rev-parse", "--verify", "--quiet", "HEAD:./"],
                )
                .lenient()
                .timeout(quick),
            )
            .await?;
        if tracked.exit_code == 0 {
            return Ok(());
        }
        let root = self.repository_root(cwd).await.ok().flatten();
        let root = root.as_deref().unwrap_or("an ancestor folder");
        Err(Error::git(
            "GitVcsDriver.createWorktree",
            "git worktree add",
            cwd,
            &format!(
                "Cannot create a worktree from \"{cwd}\" because it is not tracked by the Git repository at \"{root}\" that contains it. Add the repository root as a project to create a worktree of that repository, or run git init in the project folder to give it its own repository."
            ),
            &[],
        ))
    }

    /// `<worktrees folder>/<repository folder>/<folder name>`, with a numbered suffix while a
    /// folder an earlier worktree left is in the way.
    pub(super) async fn worktree_path(
        &self,
        cwd: &str,
        branch: &str,
        setting: Option<&str>,
    ) -> Result<String> {
        let setting = setting.unwrap_or_default();
        let Some(parent) = worktrees_directory(setting, &self.worktrees_dir, &self.home) else {
            return Err(Error::git(
                "GitVcsDriver.createWorktree",
                "git worktree add",
                cwd,
                &format!(
                    "The worktree location \"{setting}\" must be an absolute folder on this machine, not a drive root. Change it in Settings → Worktrees."
                ),
                &[],
            ));
        };
        let repository = node::basename(&node::resolve(&[cwd]).unwrap_or_else(|| cwd.to_owned()));
        let common_dir = self.common_dir(cwd).await?;
        let name = folder_name(common_dir.as_deref().unwrap_or("null"), branch);
        let base = node::join(&[&parent, &repository, &name]);
        let mut path = base.clone();
        let mut suffix = 2;
        while Path::new(&path).exists() {
            path = format!("{base}-{suffix}");
            suffix += 1;
        }
        Ok(node::resolve(&[cwd, &path]).unwrap_or(path))
    }

    /// `readWorktreeSparsePatterns`: the pattern file `tern.json` names on the start ref, or `None`
    /// for a full checkout. A named file that is missing fails the worktree.
    async fn sparse_patterns(&self, cwd: &str, start_ref: &str) -> Result<Option<String>> {
        let revision = super::check::revision(start_ref);
        let Some((name, file)) = self.project_file(cwd, revision).await? else {
            return Ok(None);
        };
        let Some(named) = file.sparse_patterns_path else {
            return Ok(None);
        };
        let relative = named.trim_start_matches("./");
        let patterns = match relative.split('/').any(|part| part == "..") {
            true => None,
            false => {
                let object = format!("{revision}:{relative}");
                let out = self
                    .git(
                        Call::new(
                            "GitVcsDriver.createWorktree.readSparsePatterns",
                            cwd,
                            &["cat-file", "blob", &object],
                        )
                        .lenient(),
                    )
                    .await?;
                (out.exit_code == 0).then_some(out.stdout)
            }
        };
        match patterns {
            Some(patterns) => Ok(Some(patterns)),
            None => Err(Error::git(
                "GitVcsDriver.createWorktree",
                "git worktree add",
                cwd,
                &format!(
                    "{name} names the sparse-checkout pattern file \"{named}\", which is not a file in {start_ref}."
                ),
                &[],
            )),
        }
    }

    /// `tern.json` as it is on `revision` with the name it goes by there, today's or the former
    /// `t3.json`, or `None` when it is missing or invalid.
    pub(super) async fn project_file(
        &self,
        cwd: &str,
        revision: &str,
    ) -> Result<Option<(&'static str, ProjectFile)>> {
        for name in NAMES {
            let object = format!("{revision}:{name}");
            let out = self
                .git(
                    Call::new(
                        "GitVcsDriver.createWorktree.readProjectFile",
                        cwd,
                        &["show", &object],
                    )
                    .lenient(),
                )
                .await?;
            if out.exit_code != 0 {
                continue;
            }
            let file = project_file::parse(&out.stdout);
            if file.is_none() {
                tracing::warn!(
                    cwd,
                    revision,
                    name,
                    "the project file is invalid; checking out the full worktree"
                );
            }
            return Ok(file.map(|file| (name, file)));
        }
        Ok(None)
    }

    /// `createBranchAt`: the branch without tracking, then tracking recorded by a write that
    /// retries when the start point is a remote's branch.
    pub(super) async fn create_branch_at(
        &self,
        cwd: &str,
        branch: &str,
        start_point: &str,
    ) -> Result<()> {
        const OPERATION: &str = "GitVcsDriver.createWorktree.createBranch";
        // `git branch` does not read a lone - as the previous checkout.
        let start_point = super::check::revision(start_point);
        self.git(
            Call::new(
                OPERATION,
                cwd,
                &["branch", "--no-track", "--", branch, start_point],
            )
            .fallback("git branch failed"),
        )
        .await?;
        let resolved = self
            .git(
                Call::new(
                    "GitVcsDriver.createWorktree.createBranch.resolveStartPoint",
                    cwd,
                    &["rev-parse", "--symbolic-full-name", start_point],
                )
                .lenient(),
            )
            .await;
        let start_ref = match resolved {
            Ok(resolved) if resolved.exit_code == 0 => trim(&resolved.stdout).to_owned(),
            _ => String::new(),
        };
        if !start_ref.starts_with("refs/remotes/") {
            return Ok(());
        }
        let upstream = format!("--set-upstream-to={start_ref}");
        let tracked = self
            .retry_while_config_locked(cwd, || {
                Call::new(
                    "GitVcsDriver.createWorktree.createBranch.track",
                    cwd,
                    &["branch", &upstream, "--", branch],
                )
            })
            .await;
        if let Err(error) = tracked {
            tracing::warn!(error = %error.message, "created the branch without tracking its start point");
        }
        Ok(())
    }

    /// `resolveBranchBase`: the branch a base ref names, local or a remote's.
    async fn branch_base(&self, cwd: &str, ref_name: &str) -> Result<Option<BranchBase>> {
        let out = self
            .git(
                Call::new(
                    "GitVcsDriver.resolveBranchName.resolveRef",
                    cwd,
                    &[
                        "rev-parse",
                        "--symbolic-full-name",
                        "--verify",
                        "--end-of-options",
                        ref_name,
                    ],
                )
                .lenient(),
            )
            .await?;
        if out.exit_code != 0 {
            let remote = self.primary_remote(cwd).await.ok().flatten();
            return Ok(match remote {
                Some(remote) if self.remote_branch_exists(cwd, &remote, ref_name).await? => {
                    Some(BranchBase {
                        base_ref: format!("refs/remotes/{remote}/{ref_name}"),
                        branch_name: ref_name.to_owned(),
                    })
                }
                _ => None,
            });
        }
        let reference = trim(&out.stdout).to_owned();
        if let Some(branch) = reference.strip_prefix("refs/heads/") {
            return Ok(Some(BranchBase {
                branch_name: branch.to_owned(),
                base_ref: reference,
            }));
        }
        let Some(remote_ref) = reference.strip_prefix("refs/remotes/") else {
            return Ok(None);
        };
        let mut names = self.remote_names(cwd).await?;
        names.sort_by_key(|name| std::cmp::Reverse(name.encode_utf16().count()));
        Ok(
            split_remote_ref(remote_ref, &names).map(|remote| BranchBase {
                base_ref: reference.clone(),
                branch_name: remote.branch_name,
            }),
        )
    }

    /// `git worktree add` on the new branch, then the sparse checkout when there are patterns;
    /// with `undo`, a worktree whose sparse checkout fails is removed.
    pub(super) async fn check_out(
        &self,
        cwd: &str,
        path: &str,
        branch: &str,
        checkout: &Checkout,
        timeout: Duration,
        undo: bool,
    ) -> Result<()> {
        let Checkout {
            workers, sparse, ..
        } = checkout;
        let mut args = vec!["-c", workers, "worktree", "add"];
        if sparse.is_some() {
            args.push("--no-checkout");
        }
        args.extend(["--", path, branch]);
        // Large checkouts and post-checkout hooks can run for many minutes.
        self.git(
            Call::new("GitVcsDriver.createWorktree", cwd, &args)
                .fallback("git worktree add failed")
                .timeout(timeout),
        )
        .await?;
        let Some(patterns) = sparse else {
            return Ok(());
        };
        let checked_out = async {
            // The first sparse checkout in a repository enables `extensions.worktreeConfig`.
            {
                let _guard = self.config_lock(path).await?;
                self.git(
                    Call::new(
                        "GitVcsDriver.createWorktree.sparseCheckout",
                        path,
                        &["sparse-checkout", "set", "--no-cone", "--stdin"],
                    )
                    .stdin(patterns),
                )
                .await?;
            }
            self.git(
                Call::new(
                    "GitVcsDriver.createWorktree.checkout",
                    path,
                    &["-c", workers, "checkout"],
                )
                .fallback("git checkout failed")
                .timeout(timeout),
            )
            .await
        }
        .await;
        if let Err(error) = checked_out {
            if undo {
                let _ = self.remove_worktree(cwd, path).await;
            }
            return Err(error);
        }
        Ok(())
    }

    /// The branch records its base for the Git actions, and the remote ref it came from. They
    /// go without it when it cannot be written.
    pub(super) async fn record_base(&self, cwd: &str, branch: &str, checkout: &Checkout) {
        let Some(base) = &checkout.base else { return };
        let recorded = async {
            let key = format!("branch.{branch}.tern-merge-base");
            self.write_config(cwd, &key, &base.branch_name).await?;
            if base.base_ref.starts_with("refs/remotes/") {
                let key = format!("branch.{branch}.tern-merge-base-ref");
                self.write_config(cwd, &key, &base.base_ref).await?;
            }
            Ok::<_, Error>(())
        };
        if let Err(error) = recorded.await {
            tracing::warn!(error = %error.message, "worktree base-ref configuration failed; using base-branch fallback");
        }
    }

    /// `refreshNewWorktreeIndex`: a checkout stamps its files in the second it writes the index,
    /// and Git re-reads every such "racily clean" file on each status. Refresh once, and when
    /// that still lands in the checkout's second, wait it out and refresh again.
    async fn refresh_index(&self, path: &str) -> Result<()> {
        let index = self
            .stdout(Call::new(
                "GitVcsDriver.createWorktree.indexPath",
                path,
                &["rev-parse", "--git-path", "index"],
            ))
            .await?;
        let index = node::resolve(&[path, index.trim()]).unwrap_or_default();
        let second = || {
            std::fs::metadata(&index)
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|since| since.as_secs())
        };
        let refresh = || {
            self.git(
                Call::new(
                    "GitVcsDriver.createWorktree.refreshIndex",
                    path,
                    &["update-index", "-q", "--refresh", "--force-write-index"],
                )
                .timeout(Duration::from_secs(5 * 60)),
            )
        };
        let checkout_second = second();
        refresh().await?;
        let (Some(checkout_second), Some(refreshed)) = (checkout_second, second()) else {
            return Ok(());
        };
        if refreshed > checkout_second {
            return Ok(());
        }
        let now = jiff::Timestamp::now().as_millisecond();
        let delay = (checkout_second as i64 + 1) * 1000 + 50 - now;
        // Two seconds or more means this clock does not match the file timestamps.
        if delay >= 2_000 {
            return Ok(());
        }
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay as u64)).await;
        }
        refresh().await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_server_paths::testing::local;

    #[test]
    fn a_worktree_folder_is_stable_per_repository_and_branch() {
        let name = folder_name("/r/.git", "feature/a-very-long-branch-name");
        assert!(name.starts_with("feature-a-very-long-bra-"), "{name}");
        assert_eq!(name.len(), 23 + 1 + 16);
        assert_eq!(
            name,
            folder_name("/r/.git", "feature/a-very-long-branch-name")
        );
        assert_ne!(
            name,
            folder_name("/s/.git", "feature/a-very-long-branch-name")
        );
        // A character that would pass 23 bytes is left out whole.
        assert!(folder_name("/r/.git", "가나다라마바사아").starts_with("가나다라마바사-"));
    }

    #[test]
    fn the_worktrees_folder_must_be_absolute_and_not_a_root() {
        let (default, home) = (local("/base/worktrees"), local("/home/me"));
        let directory = |setting: &str| worktrees_directory(setting, &default, &home);
        assert_eq!(directory(""), Some(default.clone()));
        assert_eq!(directory("~/trees/"), Some(local("/home/me/trees")));
        assert_eq!(directory(&local("/trees/../kept")), Some(local("/kept")));
        assert_eq!(directory("trees"), None);
        assert_eq!(directory(&local("/")), None);
    }
}
