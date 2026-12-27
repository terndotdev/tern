//! The pull requests workflows publish from their worktrees, each as it was confirmed ([`Draft`]).
//!
//! - What is pushed is the commit with exactly the confirmed files, by its id. What an agent or a
//!   person did in the worktree since is not in it. When some of the files were not committed, tern
//!   commits them first, on the branch of the worktree.
//! - Nothing is overwritten: a branch that moved on elsewhere refuses the push.
//! - None of the repository's hooks run. The run's agents can have changed them, and the person
//!   who confirmed was asked about a pull request.
//! - Each part is done only when it was not yet, so a try that was cut short is finished by the
//!   next one.

use tern_server_files::wire;
use tern_server_workflow_model::github::{Boxed, Unread};
use tern_server_workflow_model::pull_request::{
    Draft, Planned, Published, PullRequests, Route, Seen, Watch,
};

use super::pull::PullPlan;
use super::push::Destination;
use super::{Failure, GitActions, command};
use crate::Vcs;
use crate::source_control::github::Error;

const OPERATION: &str = "WorkflowPullRequest";
/// More than a question names.
const COMMITS_READ: &str = "--max-count=1000";
/// No hook is in what is no folder.
const NO_HOOKS: [&str; 2] = ["-c", "core.hooksPath=/dev/null"];

impl PullRequests for Vcs {
    fn plan<'a>(
        &'a self,
        path: &'a str,
        [commit, tree]: [&'a str; 2],
        base: Option<&'a str>,
        draft: bool,
    ) -> Boxed<'a, Result<Planned, String>> {
        Box::pin(async move {
            let (branch, to) = self.git_actions.place(path).await?;
            let plan = self.pull_of(path, &branch, &to).await?;
            let existing = plan.writer.existing_or_draft().await;
            let (existing, draft) = match existing.map_err(|error| read(&error))? {
                Some((pull, is_draft)) => (Some(pull), is_draft),
                None => (None, draft),
            };
            let current = existing
                .as_ref()
                .and_then(|pull| pull["baseBranch"].as_str());
            let base = base.or(current).unwrap_or(&plan.base);
            let [repository, head] = plan.writer.repositories();
            let has_base = plan.writer.has_branch(base).await;
            if !has_base.map_err(|error| read(&error))? {
                return Err(format!(
                    "{repository} has no branch {base} that the pull request could go into. Name \
                     one that it has as the base."
                ));
            }
            if repository == head && base == to.branch {
                return Err(format!(
                    "{base} is the branch the pull request would go into. Give the worktree's \
                     branch another name."
                ));
            }
            let log = [
                "log",
                "--format=%h %s",
                COMMITS_READ,
                commit,
                "--not",
                "--remotes",
            ];
            let commits = self.git_actions.said(path, &log).await?;
            let route = Route {
                repository,
                head,
                branch: to.branch,
                base: base.to_owned(),
                number: existing.and_then(|pull| pull["number"].as_u64()),
                draft,
            };
            let committed = self.git_actions.resolved(path, commit, "^{tree}").await?;
            Ok(Planned {
                route,
                commits: commits.lines().map(str::to_owned).collect(),
                uncommitted: committed != tree,
            })
        })
    }

    fn publish<'a>(
        &'a self,
        path: &'a str,
        draft: &'a Draft,
        only_drafts: bool,
    ) -> Boxed<'a, Result<Published, String>> {
        Box::pin(async move {
            let actions = &self.git_actions;
            let _checkout = actions.checkout(path).await.map_err(|error| said(&error))?;
            let (branch, to) = actions.place(path).await?;
            let pull = self.pull_of(path, &branch, &to).await?.writer;
            let route = &draft.route;
            let [repository, head] = pull.repositories();
            if (&repository, &head, &to.branch) != (&route.repository, &route.head, &route.branch) {
                return Err(format!(
                    "it would now go from {} in {head} to {repository}, which is not what was \
                     confirmed. Nothing was published.",
                    to.branch
                ));
            }
            let existing = pull.existing_or_draft().await;
            let (existing, is_draft) = existing.map_err(|error| read(&error))?.unzip();
            let number = existing.as_ref().and_then(|pull| pull["number"].as_u64());
            match (route.number, &existing) {
                (Some(confirmed), _) if number != Some(confirmed) => {
                    return Err(format!(
                        "the pull request #{confirmed} that would be updated is no longer open. \
                         Nothing was published."
                    ));
                }
                // One with the confirmed title is what a try that was cut short opened.
                (None, Some(other)) if other["title"] != draft.title => {
                    return Err(format!(
                        "someone opened the pull request #{} for the branch since it was \
                         confirmed. Nothing was published.",
                        other["number"]
                    ));
                }
                (_, Some(ready)) if only_drafts && is_draft == Some(false) => {
                    return Err(format!(
                        "the pull request #{} is no draft any more, so a person has to confirm it. \
                         Nothing was published.",
                        ready["number"]
                    ));
                }
                _ => {}
            }
            let commit = actions.commit_confirmed(path, &branch, draft).await?;
            actions.push_commit(path, &commit, &branch, &to).await?;
            let row = pull.save(existing.as_ref(), draft).await.map_err(|error| {
                format!(
                    "the branch {} was pushed, but GitHub did not take the pull request: {error}.",
                    route.branch
                )
            })?;
            let published = || {
                Some(Published {
                    number: row["number"].as_u64()?,
                    url: row["html_url"].as_str()?.to_owned(),
                    at: row["updated_at"].as_str()?.parse().ok()?,
                    commit,
                })
            };
            published().ok_or_else(|| {
                "GitHub took the pull request, but did not say which one it is.".to_owned()
            })
        })
    }

    fn look<'a>(&'a self, watch: &'a Watch) -> Boxed<'a, Result<Seen, Unread>> {
        Box::pin(self.source_control.awaited(watch))
    }
}

impl Vcs {
    async fn pull_of(
        &self,
        path: &str,
        branch: &str,
        to: &Destination,
    ) -> Result<PullPlan, String> {
        let pull = self
            .source_control
            .pull_writer(path, &to.remote, &to.branch);
        let pull = pull.await.map_err(|_| {
            "tern cannot tell which repository on GitHub it goes to. Check the project's Git \
             remotes, and the sign-in to GitHub."
                .to_owned()
        })?;
        Ok(self.git_actions.plan_pull(path, branch, pull).await)
    }
}

impl GitActions {
    /// The branch that is checked out, and where it is pushed.
    async fn place(&self, path: &str) -> Result<(String, Destination), String> {
        let branch = self.current_branch(path).await;
        let branch = branch.ok_or("its worktree has no branch checked out.")?;
        let to = self.destination(path, &branch).await;
        let to = to.ok_or("the repository has no remote to push to.")?;
        Ok((branch, to))
    }

    /// What Git says to `args`, without any of the repository's hooks.
    async fn said(&self, path: &str, args: &[&str]) -> Result<String, String> {
        let args = [&NO_HOOKS, args].concat();
        let out = self.git(OPERATION, path, &args).await;
        let out = out.map_err(|error| said(&error))?;
        Ok(wire::js_trim(&out.stdout).to_owned())
    }

    /// The id of `what` the commit is or has, such as its tree.
    async fn resolved(&self, path: &str, commit: &str, what: &str) -> Result<String, String> {
        let name = format!("{commit}{what}");
        let args = ["rev-parse", "--verify", "--quiet", &name];
        self.said(path, &args).await
    }

    /// The commit with the files the `draft` has: the one it was confirmed at when that has them
    /// all, and one more after it otherwise.
    async fn commit_confirmed(
        &self,
        path: &str,
        branch: &str,
        draft: &Draft,
    ) -> Result<String, String> {
        if self.resolved(path, &draft.commit, "^{tree}").await? == draft.tree {
            return Ok(draft.commit.clone());
        }
        let mut head = self.resolved(path, "HEAD", "^{commit}").await?;
        if head == draft.commit {
            let mut args = [&NO_HOOKS, &["commit-tree", "-p", &head, "-F", "-"][..]].concat();
            let signs = ["config", "--type=bool", "--get", "commit.gpgSign"];
            if self.read(path, &signs).await.as_deref() == Some("true") {
                args.push("-S");
            }
            args.push(&draft.tree);
            let mut input = command(OPERATION, path, &args);
            input.stdin = Some(draft.title.clone().into_bytes());
            let made = self.run_git(input).await.map_err(|error| {
                let why = said(&error);
                format!("tern could not commit the files that were not committed yet: {why}")
            })?;
            let made = wire::js_trim(&made.stdout).to_owned();
            // Refused when the branch moved meanwhile.
            let reference = format!("refs/heads/{branch}");
            let log = format!("commit: {}", draft.title);
            self.said(path, &["update-ref", "-m", &log, &reference, &made, &head])
                .await?;
            head = made;
        } else {
            // An earlier try may have made it.
            let after = self.resolved(path, "HEAD", "^").await.ok();
            let same = after.as_ref() == Some(&draft.commit);
            if !same || self.resolved(path, "HEAD", "^{tree}").await? != draft.tree {
                return Err(
                    "its branch moved on since the pull request was confirmed. Nothing was \
                     published."
                        .to_owned(),
                );
            }
        }
        // The files stay as they are, and what was committed of them is no change any more.
        self.said(path, &["reset", "--quiet"]).await?;
        Ok(head)
    }

    async fn push_commit(
        &self,
        path: &str,
        commit: &str,
        branch: &str,
        to: &Destination,
    ) -> Result<(), String> {
        let refs = format!("{commit}:refs/heads/{}", to.branch);
        let push = ["push", "--no-follow-tags", "--recurse-submodules=check"];
        let args = [&NO_HOOKS, &push[..], &["--", &to.remote, &refs]].concat();
        self.remote_git(OPERATION, path, &args)
            .await
            .map_err(|error| {
                let why = said(&error);
                format!(
                    "the branch {} could not be pushed: {why} tern runs no Git hooks for it, so \
                     push the branch yourself if it needs them, as Git LFS does.",
                    to.branch
                )
            })?;
        let upstream = to.name();
        let track = ["branch", "--quiet", "--set-upstream-to", &upstream, branch];
        if to.track
            && let Err(why) = self.said(path, &track).await
        {
            tracing::info!(
                why,
                branch,
                "a published branch does not follow its remote one"
            );
        }
        Ok(())
    }
}

/// Why GitHub could not be read, as a sentence.
fn read(error: &Error) -> String {
    format!("GitHub could not be read: {error}.")
}

/// Why Git failed, as a sentence.
fn said(error: &Failure) -> String {
    let detail = error.data["detail"].as_str().unwrap_or(&error.message);
    let detail = detail.trim_end_matches(['.', '\n']);
    format!("{detail}.")
}

#[cfg(test)]
mod tests;
