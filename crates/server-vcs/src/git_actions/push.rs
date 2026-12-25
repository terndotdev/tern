use serde_json::{Value, json};

use super::{Failure, GitActions, Result, command, limit};

const PUSH: &str = "GitVcsDriver.pushCurrentBranch";

pub(super) struct Upstream {
    remote: String,
    pub branch: String,
}

impl Upstream {
    fn name(&self) -> String {
        format!("{}/{}", self.remote, self.branch)
    }

    fn reference(&self) -> String {
        if self.remote == "." {
            format!("refs/heads/{}", self.branch)
        } else {
            format!("refs/remotes/{}", self.name())
        }
    }
}

pub(super) struct Destination {
    pub remote: String,
    pub branch: String,
    pub track: bool,
    separate: bool,
    upstream: Option<Upstream>,
}

impl Destination {
    pub(super) fn name(&self) -> String {
        format!("{}/{}", self.remote, self.branch)
    }
}

impl GitActions {
    pub(super) async fn primary_remote(&self, cwd: &str) -> Option<String> {
        let remotes = self.read(cwd, &["remote"]).await?;
        remotes
            .lines()
            .find(|name| *name == "origin")
            .or_else(|| remotes.lines().next())
            .map(str::to_owned)
    }

    pub(super) async fn tracked(&self, cwd: &str, branch: &str) -> Option<Upstream> {
        let remote_key = format!("branch.{branch}.remote");
        let merge_key = format!("branch.{branch}.merge");
        let (remote, reference) =
            tokio::join!(self.config(cwd, &remote_key), self.config(cwd, &merge_key),);
        Some(Upstream {
            remote: remote?,
            branch: reference?.strip_prefix("refs/heads/")?.to_owned(),
        })
    }

    pub(super) async fn destination(&self, cwd: &str, branch: &str) -> Option<Destination> {
        let remote_key = format!("branch.{branch}.pushRemote");
        let (upstream, remote, fallback) = tokio::join!(
            self.tracked(cwd, branch),
            self.config(cwd, &remote_key),
            self.config(cwd, "remote.pushDefault"),
        );
        let own = upstream
            .as_ref()
            .filter(|up| up.remote != "." && (up.branch == branch || up.name() == branch));
        let remote = match remote
            .or(fallback)
            .or_else(|| own.map(|up| up.remote.clone()))
        {
            Some(remote) => remote,
            None => self.primary_remote(cwd).await?,
        };
        let name = if let Some(own) = own {
            own.branch.clone()
        } else if upstream.as_ref().is_some_and(|up| up.remote == ".") {
            branch.to_owned()
        } else {
            branch
                .strip_prefix(&format!("{remote}/"))
                .unwrap_or(branch)
                .to_owned()
        };
        let separates = own.is_some_and(|up| up.remote != remote);
        let track = !separates
            && (own.is_none()
                || self
                    .read(cwd, &["rev-parse", "--verify", "--quiet", "@{upstream}"])
                    .await
                    .is_none());
        Some(Destination {
            remote,
            branch: name,
            track,
            separate: separates,
            upstream,
        })
    }

    async fn same_push_url(&self, cwd: &str, remote: &str) -> bool {
        let fetch = ["remote", "get-url", "--", remote];
        let push = ["remote", "get-url", "--push", "--all", "--", remote];
        let (fetch, push) = tokio::join!(self.read(cwd, &fetch), self.read(cwd, &push));
        fetch.is_some() && fetch == push
    }

    async fn network_git(&self, cwd: &str, args: &[&str]) -> Result<String> {
        self.remote_git(PUSH, cwd, args).await
    }

    pub(super) async fn remote_git(
        &self,
        operation: &'static str,
        cwd: &str,
        args: &[&str],
    ) -> Result<String> {
        let mut input = command(operation, cwd, args);
        input
            .env
            .push(("GIT_TERMINAL_PROMPT".to_owned(), Some("0".to_owned())));
        input.timeout = std::time::Duration::from_secs(120);
        input.allow_non_zero_exit = true;
        // Git and remote hooks can print authenticated URLs and arbitrary credential text.
        let out = self.run_git(input).await?;
        if out.exit_code == 0 {
            return Ok(out.stdout);
        }
        let (reason, detail) = if out.stderr.contains("non-fast-forward")
            || out.stderr.contains("(fetch first)")
        {
            (
                "push_rejected_non_fast_forward",
                "The remote branch has changes that must be integrated before pushing.",
            )
        } else if out.stderr.contains("Authentication failed")
            || out.stderr.contains("Permission denied")
        {
            ("authentication_failed", "Git remote authentication failed.")
        } else if out.stderr.contains("remote rejected") {
            ("push_rejected_by_remote", "The remote rejected the push.")
        } else {
            (
                "remote_unreachable",
                "Git could not complete the remote operation. Check the remote and repository permissions.",
            )
        };
        let mut failure = Failure::git(operation, cwd, detail);
        failure.message.push_str(&format!(" ({reason})"));
        failure.data["reason"] = json!(reason);
        failure.data["exitCode"] = json!(out.exit_code);
        failure.data["argumentCount"] = json!(args.len());
        Err(failure)
    }

    async fn remote_tip(&self, cwd: &str, to: &Destination) -> Option<String> {
        let reference = format!("refs/heads/{}", to.branch);
        let refs = self
            .network_git(cwd, &["ls-remote", "--refs", "--", &to.remote, &reference])
            .await
            .ok()?;
        let (sha, _) = refs
            .lines()
            .find_map(|line| line.split_once('\t').filter(|(_, name)| *name == reference))?;
        (matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| sha.to_owned())
    }

    pub(super) async fn needs_push(&self, cwd: &str, to: &Destination) -> bool {
        if to.track || to.separate || !self.same_push_url(cwd, &to.remote).await {
            return true;
        }
        // A local tracking ref can survive a deletion or force-push.
        let Some(tip) = self.remote_tip(cwd, to).await else {
            return true;
        };
        self.git(PUSH, cwd, &["merge-base", "--is-ancestor", "HEAD", &tip])
            .await
            .is_err()
    }

    pub(super) async fn push(&self, cwd: &str, branch: &str) -> Result<Value> {
        let to = self.destination(cwd, branch).await.ok_or_else(|| {
            Failure::git(
                PUSH,
                cwd,
                "Cannot push because no git remote is configured for this repository.",
            )
        })?;
        // A config entry can be a URL. Only write to a configured, named remote.
        if self
            .read(cwd, &["remote", "get-url", "--push", "--", &to.remote])
            .await
            .is_none()
        {
            return Err(Failure::git(
                PUSH,
                cwd,
                "The configured push remote does not exist.",
            ));
        }
        let name = to.name();
        let full_ref = format!("refs/heads/{}", to.branch);
        self.git(PUSH, cwd, &["check-ref-format", &full_ref])
            .await?;
        let source = format!("refs/heads/{branch}");
        let refspec = format!("{source}:{full_ref}");

        if !to.track
            && self.same_push_url(cwd, &to.remote).await
            && let Some(tip) = self.remote_tip(cwd, &to).await
            && self
                .read(cwd, &["rev-parse", "--verify", &source])
                .await
                .as_deref()
                == Some(&tip)
        {
            return Ok(
                json!({"status": "skipped_up_to_date", "branch": branch, "upstreamBranch": name}),
            );
        }

        if to.track
            && let Some(up) = &to.upstream
            && (up.remote != to.remote || up.branch != to.branch)
            && self
                .branch_config(cwd, branch, "merge-base")
                .await
                .is_none()
        {
            let base = format!("branch.{branch}.tern-merge-base");
            self.git(PUSH, cwd, &["config", "--local", &base, &up.branch])
                .await?;
            let reference = format!("branch.{branch}.tern-merge-base-ref");
            if self
                .branch_config(cwd, branch, "merge-base-ref")
                .await
                .is_none()
            {
                self.git(
                    PUSH,
                    cwd,
                    &["config", "--local", &reference, &up.reference()],
                )
                .await?;
            }
        }
        let mut args = vec!["-c", "push.followTags=false", "push"];
        if to.track {
            args.push("--set-upstream");
        }
        args.extend(["--", &to.remote, &refspec]);
        self.network_git(cwd, &args).await?;
        Ok(
            json!({"status": "pushed", "branch": branch, "upstreamBranch": name, "setUpstream": to.track}),
        )
    }

    pub(super) async fn default_branch(&self, cwd: &str, remote: &str) -> Option<String> {
        let reference = self
            .read(
                cwd,
                &[
                    "symbolic-ref",
                    "--quiet",
                    &format!("refs/remotes/{remote}/HEAD"),
                ],
            )
            .await?;
        reference
            .strip_prefix(&format!("refs/remotes/{remote}/"))
            .map(str::to_owned)
    }

    pub(super) async fn push_toast(&self, cwd: &str, branch: &str, result: &Value) -> Value {
        if result["push"]["status"] != "pushed" {
            let mut toast = result["toast"].clone();
            toast["cta"] = json!({"kind": "none"});
            return toast;
        }
        let name = result["push"]["upstreamBranch"].as_str().unwrap_or(branch);
        let sha = result["commit"]["commitSha"]
            .as_str()
            .map_or(String::new(), |sha| format!(" {}", limit(sha, 7)));
        let remote = self.primary_remote(cwd).await;
        let default = match remote {
            Some(remote) => self.default_branch(cwd, &remote).await,
            None => None,
        };
        let cta = if default.as_deref() == Some(branch) {
            json!({"kind": "none"})
        } else {
            json!({"kind": "run_action", "label": "Create PR", "action": {"kind": "create_pr"}})
        };
        let title = format!("Pushed{sha} to {name}");
        match result["toast"]["description"].as_str() {
            Some(description) => json!({"title": title, "description": description, "cta": cta}),
            None => json!({"title": title, "cta": cta}),
        }
    }
}
