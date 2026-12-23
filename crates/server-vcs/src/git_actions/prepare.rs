//! Materialize a GitHub pull request in the checkout or a worktree. Never force
//! an occupied branch onto the PR or discard an unpublished local commit.

use serde_json::{Value, json};
use tern_server_files::{node, wire};
use tern_server_wire::Answer;

use crate::source_control::{PullHead, SourceControl};
use crate::worktrees::Worktrees;

use super::{Failure, GitActions, Result};

const RPC: &str = "git.preparePullRequestThread";
const OP: &str = "preparePullRequestThread";

pub(crate) struct Prepared {
    pub answer: Value,
    pub run_setup: bool,
}

impl GitActions {
    pub(crate) async fn prepare_pull(
        &self,
        input: &Value,
        source: &SourceControl,
        worktrees: &Worktrees,
        settings: &Value,
        project: &str,
    ) -> std::result::Result<Prepared, Answer> {
        let fields = wire::Fields::of(input).ok_or_else(|| crate::defect(RPC))?;
        let (Some(cwd), Some(reference), Some(thread)) = (
            fields.trimmed_non_empty("cwd"),
            fields.trimmed_non_empty("reference"),
            fields.optional_trimmed_non_empty("threadId"),
        ) else {
            return Err(crate::defect(RPC));
        };
        if !node::is_absolute(cwd) || cwd.contains('\0') {
            return Err(crate::defect(RPC));
        }
        let root = self
            .read(cwd, &["rev-parse", "--show-toplevel"])
            .await
            .ok_or_else(|| {
                Answer::Exit(Err(super::workflow_not_repository(
                    "GitWorkflowService.preparePullRequestThread",
                    cwd,
                )))
            })?;
        let _checkout = self
            .checkout(&root)
            .await
            .map_err(|error| Answer::Exit(Err(error.data)))?;
        let head = source
            .pull_head(cwd, reference)
            .await
            .map_err(|error| Answer::Exit(Err(error)))?;
        let local = fields.string("mode") == Some("local");
        self.materialize(cwd, head, local, project, worktrees, settings)
            .await
            .map(|mut prepared| {
                prepared.run_setup &= thread.is_some();
                prepared
            })
            .map_err(|error| Answer::Exit(Err(error.data)))
    }

    async fn materialize(
        &self,
        cwd: &str,
        mut head: PullHead,
        local: bool,
        project: &str,
        worktrees: &Worktrees,
        settings: &Value,
    ) -> Result<Prepared> {
        let number = head.summary["number"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| Failure::manager(OP, cwd, "The pull request number is invalid."))?;
        let head_branch = head.summary["headBranch"]
            .as_str()
            .ok_or_else(|| Failure::manager(OP, cwd, "The pull request has no head branch."))?;
        let head_ref = format!("refs/heads/{head_branch}");
        self.git(OP, cwd, &["check-ref-format", &head_ref]).await?;
        let branch = if head.fork {
            self.fork_branch(cwd, number, head_branch).await?
        } else {
            head_branch.to_owned()
        };
        let branch_ref = format!("refs/heads/{branch}");
        let at = self.branch_worktree(cwd, &branch_ref).await?;
        let root = self.read(cwd, &["rev-parse", "--show-toplevel"]).await;
        if !local && at.is_some() && at == root {
            return Err(Failure::manager(
                OP,
                cwd,
                "This PR branch is already checked out in the main repo. Use Local, or switch the main repo off that branch before creating a worktree thread.",
            ));
        }
        if local && at.is_some() && at != root {
            return Err(Failure::manager(
                OP,
                cwd,
                "This PR branch is already checked out in another worktree.",
            ));
        }
        if local && !self.tracked_clean(cwd).await? {
            return Err(Failure::manager(
                OP,
                cwd,
                format!(
                    "This repository has uncommitted changes. Commit or stash them before checking out pull request #{number} here, or check it out in its own folder."
                ),
            ));
        }

        let before = self
            .read(
                cwd,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{branch}@{{upstream}}"),
                ],
            )
            .await;
        let fetch_ref = format!("refs/pull/{number}/head");
        let fetched = self
            .remote_git(
                OP,
                cwd,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--",
                    &head.remote,
                    &fetch_ref,
                ],
            )
            .await;
        let fetched = match fetched {
            Ok(_) => {
                self.read(cwd, &["rev-parse", "--verify", "FETCH_HEAD"])
                    .await
            }
            Err(_) => None,
        };
        if fetched.as_deref() == Some(&head.oid)
            && let Some((owner, url)) = &head.fork_remote
        {
            head.tracking = self.add_fork_remote(cwd, owner, url).await;
        }
        let tracking = self.fetch_pull_tracking(cwd, &head, head_branch).await;
        if fetched.as_deref() != Some(&head.oid) && tracking.as_deref() != Some(&head.oid) {
            return Err(Failure::manager(
                OP,
                cwd,
                "The fetched ref does not match the pull request head.",
            ));
        }
        let args = ["show-ref", "--verify", "--quiet", &branch_ref];
        let mut input = super::command(OP, cwd, &args);
        input.allow_non_zero_exit = true;
        let out = self.run_git(input).await?;
        let exists = match out.exit_code {
            0 => true,
            1 => false,
            _ => return Err(Failure::command(OP, cwd, args.len(), &out)),
        };
        if !exists {
            self.git(OP, cwd, &["branch", "--no-track", "--", &branch, &head.oid])
                .await?;
        }
        if let (Some(remote), Some(_)) = (&head.tracking, tracking) {
            let tracked = format!("--set-upstream-to=refs/remotes/{remote}/{head_branch}");
            let _ = self
                .git(OP, cwd, &["branch", &tracked, "--", &branch])
                .await;
        }

        let created_worktree = !local && at.is_none();
        let path = if local {
            self.git(OP, cwd, &["switch", "--", &branch]).await?;
            None
        } else if let Some(path) = at {
            // Git prints `/` on Windows too, where a thread's folder is kept as the OS writes it.
            Some(node::normalize(&path))
        } else {
            Some(
                worktrees
                    .add_pull_request(project, cwd, &branch, settings)
                    .await
                    .map_err(|error| Failure {
                        message: error.message.clone(),
                        data: error.tagged(),
                    })?,
            )
        };
        let checkout = path.as_deref().unwrap_or(cwd);
        let (on_head, moved) = self
            .advance_pull(checkout, &head.oid, before.as_deref())
            .await?;
        let url = head.summary["url"].as_str().unwrap_or_default();
        let _ = self
            .git(
                OP,
                cwd,
                &[
                    "config",
                    "--local",
                    &format!("branch.{branch}.tern-pull-request"),
                    url,
                ],
            )
            .await;
        Ok(Prepared {
            answer: json!({"pullRequest": head.summary, "branch": branch, "worktreePath": path,
                "isOnPullRequestHead": on_head}),
            run_setup: !local && (created_worktree || moved),
        })
    }

    async fn tracked_clean(&self, cwd: &str) -> Result<bool> {
        let output = self
            .git(OP, cwd, &["status", "--porcelain", "--untracked-files=no"])
            .await?;
        Ok(output.stdout.is_empty())
    }

    async fn branch_worktree(&self, cwd: &str, branch_ref: &str) -> Result<Option<String>> {
        let output = self
            .git(OP, cwd, &["worktree", "list", "--porcelain", "-z"])
            .await?;
        for record in output.stdout.split("\0\0") {
            let mut fields = record.split('\0');
            if let Some(path) = fields
                .next()
                .and_then(|field| field.strip_prefix("worktree "))
                && fields.any(|field| field.strip_prefix("branch ") == Some(branch_ref))
            {
                return Ok(Some(path.to_owned()));
            }
        }
        Ok(None)
    }

    async fn add_fork_remote(&self, cwd: &str, owner: &str, url: &str) -> Option<String> {
        let remotes = self.git(OP, cwd, &["remote"]).await.ok()?;
        if remotes.stdout_truncated {
            return None;
        }
        let base = format!("fork-{owner}");
        let name = std::iter::once(base.clone())
            .chain((2..=usize::MAX).map(|suffix| format!("{base}-{suffix}")))
            .find(|name| !remotes.stdout.lines().any(|remote| remote == name))?;
        self.git(OP, cwd, &["remote", "add", "--", &name, url])
            .await
            .ok()?;
        Some(name)
    }

    async fn fetch_pull_tracking(
        &self,
        cwd: &str,
        head: &PullHead,
        branch: &str,
    ) -> Option<String> {
        let remote = head.tracking.as_deref()?;
        let tracking = format!("refs/remotes/{remote}/{branch}");
        self.git(OP, cwd, &["check-ref-format", &tracking])
            .await
            .ok()?;
        let refspec = format!("+refs/heads/{branch}:{tracking}");
        self.remote_git(
            OP,
            cwd,
            &[
                "fetch",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
                "--",
                remote,
                &refspec,
            ],
        )
        .await
        .ok()?;
        self.read(cwd, &["rev-parse", "--verify", &tracking]).await
    }

    async fn advance_pull(
        &self,
        cwd: &str,
        target: &str,
        previous_upstream: Option<&str>,
    ) -> Result<(bool, bool)> {
        let current = self.read(cwd, &["rev-parse", "--verify", "HEAD"]).await;
        if current.as_deref() == Some(target) {
            return Ok((true, false));
        }
        if !self.tracked_clean(cwd).await? {
            return Ok((false, false));
        }
        let can_advance = self
            .git(OP, cwd, &["merge-base", "--is-ancestor", "HEAD", target])
            .await
            .is_ok();
        if !can_advance && (current.is_none() || current.as_deref() != previous_upstream) {
            return Ok((false, false));
        }
        // --keep refuses to overwrite local or untracked files, including a change since status.
        self.git(OP, cwd, &["reset", "--keep", target]).await?;
        Ok((true, true))
    }

    pub(super) async fn fork_branch(&self, cwd: &str, number: u64, head: &str) -> Result<String> {
        let refs = self
            .git(
                OP,
                cwd,
                &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads"],
            )
            .await?;
        let fits = |candidate: &str| {
            !refs.stdout.lines().any(|branch| {
                candidate
                    .strip_prefix(branch)
                    .is_some_and(|tail| tail.starts_with('/'))
                    || branch
                        .strip_prefix(candidate)
                        .is_some_and(|tail| tail.starts_with('/'))
            })
        };
        // A pull request checked out before #910 keeps the branch it got then.
        let flat_head = head.replace('/', "-");
        let former = [
            format!("t3code/pr-{number}/{head}"),
            format!("t3code-pr-{number}-{flat_head}"),
        ];
        if let Some(branch) = refs
            .stdout
            .lines()
            .find(|branch| former.iter().any(|name| name == branch))
        {
            return Ok(branch.to_owned());
        }
        let hierarchical = format!("tern/pr-{number}/{head}");
        if fits(&hierarchical) {
            return Ok(hierarchical);
        }
        let flat = format!("tern-pr-{number}-{flat_head}");
        std::iter::once(flat.clone())
            .chain((2..=usize::MAX).map(|suffix| format!("{flat}-{suffix}")))
            .find(|name| fits(name))
            .ok_or_else(|| {
                Failure::manager(
                    OP,
                    cwd,
                    "No pull request branch name is free. Remove an unused branch and retry.",
                )
            })
    }
}
