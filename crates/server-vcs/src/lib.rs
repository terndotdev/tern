//! Git in own mode: the methods tern sends about a folder's repository (`vcs.listRefs`,
//! `vcs.refreshStatus`, `vcs.switchRef` and `vcs.createRef`), answered as upstream's
//! `GitWorkflowService` and `VcsStatusBroadcaster` answer them
//! (`upstream/apps/server/src/git`, `upstream/apps/server/src/vcs`).
//!
//! Upstream's broadcaster keeps each folder's status for its subscribers and refreshes it after
//! turns, its own Git actions and background fetches. tern subscribes to none of it: it asks
//! `vcs.refreshStatus`, which reads the repository again every time. So own mode keeps only what a
//! later call reads back, the remote part a `localOnly` refresh returns, and reads the rest on
//! every call. What it leaves out is in `docs/server-orchestration.md` ("Git in own mode").
//!
//! [`SourceControl`] reads GitHub for branch status, checks, explicit pull request
//! references and provider discovery.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod checkout;
pub mod checkpoints;
pub mod git;
mod git_actions;
mod provider;
pub mod pull_requests;
pub mod source_control;
mod status;
pub mod worktrees;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub use crate::git_actions::Writer as GitActionWriter;
use crate::source_control::SourceControl;
pub use crate::status::default_branch_of;
use git::Fail;
use tern_server_files::{Outcome, node, real_path, refs, wire};
use tern_server_store::db::Database;
use tern_server_store::settings::Settings;
use tern_server_wire::Answer;

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `STATUS_UPSTREAM_REFRESH_INTERVAL`: how long a fetch for status stays fresh.
const FETCH_FRESH: Duration = Duration::from_secs(15);
/// `STATUS_UPSTREAM_REFRESH_TIMEOUT`: how long status waits for a fetch, which goes on after.
const FETCH_WAIT: Duration = Duration::from_secs(5);
/// `STATUS_UPSTREAM_FETCH_TIMEOUT`.
const FETCH_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// `STATUS_UPSTREAM_REFRESH_ENV`: a fetch for status never asks for credentials.
const FETCH_ENV: &[(&str, &str)] = &[
    ("GCM_INTERACTIVE", "never"),
    ("GIT_ASKPASS", ""),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("SSH_ASKPASS", ""),
    ("SSH_ASKPASS_REQUIRE", "never"),
];

pub struct Vcs {
    db: Arc<Database>,
    settings: Arc<Settings>,
    /// When each repository's remote was last fetched for status, by common dir and remote.
    fetched: Arc<Mutex<HashMap<(String, String), Instant>>>,
    /// The remote part each folder's last full refresh read, with the branch it was read on.
    remotes: Mutex<HashMap<String, (Option<String>, status::Remote)>>,
    source_control: Arc<SourceControl>,
    git_actions: git_actions::GitActions,
}

impl Vcs {
    pub fn new(
        db: Arc<Database>,
        settings: Arc<Settings>,
        source_control: Arc<SourceControl>,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            settings,
            fetched: Arc::default(),
            remotes: Mutex::default(),
            source_control,
            git_actions: git_actions::GitActions::default(),
        })
    }

    /// `vcs.listRefs` (`reads::refs`).
    pub fn list_refs(&self, payload: Option<&Value>) -> Answer {
        let Some(payload) = payload else {
            return defect("vcs.listRefs");
        };
        match refs::list(payload) {
            Outcome::Value(value) => Answer::Exit(Ok(value)),
            Outcome::Failure(error) => Answer::Exit(Err(error)),
            Outcome::Defect(message) => Answer::Defect(message.to_owned()),
            Outcome::Unanswered => {
                let Some(cwd) = wire::Fields::of(payload).and_then(|f| f.trimmed_non_empty("cwd"))
                else {
                    return defect("vcs.listRefs");
                };
                Answer::Exit(Err(refusal(
                    "GitWorkflowService.listRefs",
                    cwd,
                    "this folder's refs",
                )))
            }
        }
    }

    /// `vcs.refreshStatus`.
    pub fn refresh_status(&self, payload: Option<&Value>) -> Answer {
        let Some((raw_cwd, local_only)) = payload.and_then(|payload| {
            let fields = wire::Fields::of(payload)?;
            Some((
                fields.trimmed_non_empty("cwd")?,
                fields.optional_boolean("localOnly")?.unwrap_or(false),
            ))
        }) else {
            return defect("vcs.refreshStatus");
        };
        let cwd = real_path(raw_cwd).unwrap_or_else(|_| raw_cwd.to_owned());
        match self.status(&cwd, local_only) {
            Ok(value) => Answer::Exit(Ok(value)),
            Err(Fail::Git(error)) => Answer::Exit(Err(error)),
            Err(Fail::Unported(what)) => {
                Answer::Exit(Err(refusal("GitWorkflowService.localStatus", &cwd, &what)))
            }
        }
    }

    fn status(&self, cwd: &str, local_only: bool) -> git::Result<Value> {
        if !node::is_absolute(cwd) || refs::picks_vcs(cwd) {
            return Err(Fail::Unported(
                "a folder whose vcs.json picks the VCS".to_owned(),
            ));
        }
        let Some(detected) = refs::detect(cwd) else {
            return Err(Fail::Unported("a folder Git could not inspect".to_owned()));
        };
        let Some(layout) = detected else {
            self.forget(cwd)?;
            return Ok(status::merge(&status::Local::not_a_repository(), None));
        };
        if local_only {
            let local = self.local(cwd)?;
            let remotes = self.remotes.lock().map_err(|_| status_unavailable(cwd))?;
            let remote = remotes
                .get(cwd)
                .filter(|(branch, _)| *branch == local.ref_name)
                .map(|(_, remote)| remote);
            return Ok(status::merge(&local, remote));
        }
        // The remote part first, so the local part reads the refs a fetch moved, as upstream
        // reads it again when the fetch changed them.
        let common_dir = refs::repository_paths(cwd, &layout).map(|paths| paths.git_common_dir);
        let fetch_enabled = self.fetch_interval_ms() != 0;
        let fetched = self.fetched.clone();
        let remote = status::remote(cwd, |_, remote| {
            if let (true, Some(common_dir)) = (fetch_enabled, common_dir.as_deref()) {
                fetch_for_status(&fetched, common_dir, remote)?;
            }
            Ok(())
        })?;
        let local = self.local(cwd)?;
        if !remote.is_repo {
            self.forget(cwd)?;
            return Ok(status::merge(&local, None));
        }
        let remote = match self
            .source_control
            .remote_status(cwd, remote.details)
            .map_err(|_| status_unavailable(cwd))?
        {
            Some(value) if value.is_null() => {
                self.forget(cwd)?;
                return Ok(status::merge(&local, None));
            }
            Some(value) => status::Remote::from_wire(&value).unwrap_or(remote.remote),
            None => remote.remote,
        };
        let value = status::merge(&local, Some(&remote));
        self.remotes
            .lock()
            .map_err(|_| status_unavailable(cwd))?
            .insert(cwd.to_owned(), (local.ref_name.clone(), remote));
        Ok(value)
    }

    /// The local part, with a provider no definition claims refined as
    /// `GitManager.resolveHostingProvider` refines it.
    fn local(&self, cwd: &str) -> git::Result<status::Local> {
        let mut local = status::local(cwd)?;
        if let (Some(provider), Some((_, remote_url))) = (&local.provider, &local.provider_remote)
            && provider.get("kind").and_then(Value::as_str) == Some("unknown")
            && let Some(refined) = self.source_control.refine_provider(provider, remote_url)
        {
            local.provider = Some(refined);
        }
        Ok(local)
    }

    /// Read the checks on the requested GitHub pull request.
    pub async fn checks(&self, payload: Option<Value>) -> Answer {
        self.source_control
            .github_checks(self.db.clone(), payload)
            .await
            .unwrap_or_else(|| {
                Answer::Exit(Err(json!({
                    "_tag": "PullRequestOperationError", "operation": "checks",
                    "detail": "GitHub reads are unavailable.",
                })))
            })
    }

    /// List the open issues of a project's GitHub repository for the work
    /// board.
    pub async fn work_board_issues(&self, payload: Option<Value>) -> Answer {
        self.source_control
            .github_work_board_issues(self.db.clone(), payload)
            .await
            .unwrap_or_else(|| {
                Answer::Exit(Err(json!({
                    "_tag": "WorkBoardIssuesError", "reason": "failed",
                    "message": "GitHub reads are unavailable.",
                })))
            })
    }

    /// List the pull requests of every project in the workspace.
    pub async fn pull_request_list(&self, payload: Option<Value>) -> Answer {
        self.source_control
            .github_pull_request_list(self.db.clone(), payload)
            .await
            .unwrap_or_else(|| {
                Answer::Exit(Err(json!({
                    "_tag": "PullRequestOperationError", "operation": "list",
                    "detail": "GitHub reads are unavailable.",
                })))
            })
    }

    /// Read the line counts a pull request listing leaves at zero.
    pub async fn pull_request_list_stats(&self, payload: Option<Value>) -> Answer {
        self.source_control
            .github_pull_request_list_stats(self.db.clone(), payload)
            .await
            .unwrap_or_else(|| {
                Answer::Exit(Err(json!({
                    "_tag": "PullRequestOperationError", "operation": "listStats",
                    "detail": "GitHub reads are unavailable.",
                })))
            })
    }

    /// List the GitHub issues of every project in the workspace.
    pub async fn issue_list(&self, payload: Option<Value>) -> Answer {
        self.source_control
            .github_issue_list(self.db.clone(), payload)
            .await
            .unwrap_or_else(|| {
                Answer::Exit(Err(json!({
                    "_tag": "IssueOperationError", "operation": "list",
                    "detail": "GitHub reads are unavailable.",
                })))
            })
    }

    /// Read a GitHub issue's body, comments and the pull requests that close
    /// it.
    pub async fn issue_detail(&self, payload: Option<Value>) -> Answer {
        self.source_control
            .github_issue_detail(self.db.clone(), payload)
            .await
            .unwrap_or_else(|| {
                Answer::Exit(Err(json!({
                    "_tag": "IssueOperationError", "operation": "detail",
                    "detail": "GitHub reads are unavailable.",
                })))
            })
    }

    /// Read a pull request as upstream's `pullRequests.detail` answers it.
    pub async fn pull_request_detail(&self, payload: Option<Value>) -> Answer {
        let Some(input) = payload.filter(Value::is_object) else {
            return Answer::Defect("pullRequests.detail payload does not match its schema".into());
        };
        let read = self
            .source_control
            .read_pull_request(&self.db, "detail", input, Value::Null)
            .await;
        match read {
            Some(Ok(detail)) => Answer::Exit(Ok(detail)),
            Some(Err(failure)) => Answer::Exit(Err(json!({
                "_tag": if failure.tag.is_empty() { "PullRequestOperationError" } else { failure.tag.as_str() },
                "operation": "detail",
                "reason": failure.reason,
                "detail": failure.message,
            }))),
            None => Answer::Exit(Err(json!({
                "_tag": "PullRequestOperationError", "operation": "detail",
                "detail": "GitHub reads are unavailable.",
            }))),
        }
    }

    /// Resolve a pull request number or URL from a local Git repository.
    pub async fn resolve_pull_request(&self, payload: Option<Value>) -> Answer {
        let cwd = payload
            .as_ref()
            .and_then(|input| input["cwd"].as_str())
            .unwrap_or_default()
            .to_owned();
        self.source_control
            .github_resolve(payload)
            .await
            .unwrap_or_else(|| {
                Answer::Exit(Err(refusal(
                    "GitWorkflowService.resolvePullRequest",
                    &cwd,
                    "pull requests without GitHub credentials",
                )))
            })
    }

    pub async fn run_git_action(
        &self,
        payload: &Value,
        writer: GitActionWriter<'_>,
        mut emit: impl FnMut(Value) + Send,
    ) -> Answer {
        let answer = self
            .git_actions
            .run_boxed(payload, writer, &self.source_control, &mut emit)
            .await;
        drop(emit);
        if let Some(cwd) = payload["cwd"]
            .as_str()
            .filter(|_| !matches!(answer, Answer::Defect(_)))
        {
            self.after_checkout(wire::js_trim(cwd));
        }
        answer
    }

    /// Prepare the local checkout or the pull request's worktree. A running thread's local
    /// checkout stays in place. The caller starts setup after a worktree is created or moved.
    pub fn prepare_pull_request_thread<'a>(
        &'a self,
        payload: Option<Value>,
        worktrees: &'a worktrees::Worktrees,
        project: Option<&'a str>,
    ) -> BoxFuture<'a, (Answer, bool)> {
        Box::pin(self.prepare_pull_request_thread_inner(payload, worktrees, project))
    }

    async fn prepare_pull_request_thread_inner(
        &self,
        payload: Option<Value>,
        worktrees: &worktrees::Worktrees,
        project: Option<&str>,
    ) -> (Answer, bool) {
        let method = "git.preparePullRequestThread";
        let operation = "GitWorkflowService.preparePullRequestThread";
        let Some(payload) = payload else {
            return (defect(method), false);
        };
        let Some((cwd, local)) = wire::Fields::of(&payload).and_then(|fields| {
            let mode = fields.string("mode")?;
            let cwd = fields.trimmed_non_empty("cwd")?.to_owned();
            matches!(mode, "local" | "worktree").then(|| (cwd, mode == "local"))
        }) else {
            return (defect(method), false);
        };
        if local {
            let (db, at) = (self.db.clone(), cwd.clone());
            let idle =
                tokio::task::spawn_blocking(move || checkout::assert_idle(&db, operation, &at))
                    .await;
            match idle {
                Ok(Ok(())) => {}
                Ok(Err(fail)) => return (answer(Err(fail), operation, &cwd), false),
                Err(error) => return (Answer::Defect(error.to_string()), false),
            }
        }
        let prepared = self
            .git_actions
            .prepare_pull(
                &payload,
                &self.source_control,
                worktrees,
                &self.settings.current(),
                project.unwrap_or_default(),
            )
            .await;
        self.after_checkout(&cwd);
        match prepared {
            Ok(item) => (Answer::Exit(Ok(item.answer)), item.run_setup),
            Err(answer) => (answer, false),
        }
    }

    fn forget(&self, cwd: &str) -> git::Result<()> {
        self.remotes
            .lock()
            .map_err(|_| status_unavailable(cwd))?
            .remove(cwd);
        Ok(())
    }

    /// The resolved `automaticGitFetchInterval`, as `resolveServerBackgroundActivitySettings`
    /// reads it from the settings and their older keys.
    fn fetch_interval_ms(&self) -> u64 {
        fetch_interval_ms(&self.settings.current())
    }

    /// `vcs.switchRef`.
    pub fn switch_ref(&self, payload: Option<&Value>) -> Answer {
        let Some((cwd, ref_name)) = payload.and_then(|payload| {
            let fields = wire::Fields::of(payload)?;
            Some((fields.trimmed_non_empty("cwd")?, ref_name(&fields)?))
        }) else {
            return defect("vcs.switchRef");
        };
        let operation = "GitWorkflowService.switchRef";
        let result = checkout::assert_idle(&self.db, operation, cwd)
            .and_then(|()| resolve(operation, cwd))
            .and_then(|()| checkout::switch_ref(cwd, ref_name));
        self.after_checkout(cwd);
        answer(result, operation, cwd)
    }

    /// `vcs.createRef`.
    pub fn create_ref(&self, payload: Option<&Value>) -> Answer {
        let Some((cwd, ref_name, switch)) = payload.and_then(|payload| {
            let fields = wire::Fields::of(payload)?;
            Some((
                fields.trimmed_non_empty("cwd")?,
                ref_name(&fields)?,
                fields.optional_boolean("switchRef")?.unwrap_or(false),
            ))
        }) else {
            return defect("vcs.createRef");
        };
        let operation = "GitWorkflowService.createRef";
        let result = if switch {
            checkout::assert_idle(&self.db, operation, cwd)
        } else {
            Ok(())
        }
        .and_then(|()| resolve(operation, cwd))
        .and_then(|()| checkout::create_ref(cwd, ref_name, switch));
        if switch {
            self.after_checkout(cwd);
        }
        answer(result, operation, cwd)
    }

    /// A checkout moved the branch, so the remote part read for the old one no longer holds.
    fn after_checkout(&self, cwd: &str) {
        let cwd = real_path(cwd).unwrap_or_else(|_| cwd.to_owned());
        if self.forget(&cwd).is_err() {
            tracing::warn!(
                "Could not invalidate Git status after checkout. Restart the server before refreshing status."
            );
        }
    }
}

fn status_unavailable(cwd: &str) -> Fail {
    Fail::Git(git::error(
        "GitWorkflowService.localStatus",
        "git",
        cwd,
        &[(
            "detail",
            "Git status is unavailable. Restart the server and refresh status.".into(),
        )],
    ))
}

/// `ensureGitCommand`: the folder must be in a Git repository.
fn resolve(operation: &str, cwd: &str) -> git::Result<()> {
    if refs::picks_vcs(cwd) {
        return Err(Fail::Unported(
            "a folder whose vcs.json picks the VCS".to_owned(),
        ));
    }
    match refs::detect(cwd) {
        Some(Some(_)) => Ok(()),
        _ => {
            let mut error = git::error(
                operation,
                "vcs-route",
                cwd,
                &[(
                    "detail",
                    "Failed to resolve the VCS driver for this Git command.".into(),
                )],
            );
            error["cause"] = json!({
                "name": "VcsUnsupportedOperationError",
                "message": format!(
                    "VCS operation is unsupported for unknown in VcsDriverRegistry.resolve: No supported VCS repository was detected at {cwd}."
                ),
            });
            Err(Fail::Git(error))
        }
    }
}

fn answer(result: git::Result<Value>, operation: &str, cwd: &str) -> Answer {
    match result {
        Ok(value) => Answer::Exit(Ok(value)),
        Err(Fail::Git(error)) => Answer::Exit(Err(error)),
        Err(Fail::Unported(what)) => Answer::Exit(Err(refusal(operation, cwd, &what))),
    }
}

/// `GitRefName`: trimmed of Git's whitespace only, and not blank.
fn ref_name<'a>(fields: &wire::Fields<'a>) -> Option<&'a str> {
    let name = git::trim(fields.string("refName")?);
    (!name.is_empty()).then_some(name)
}

fn defect(method: &str) -> Answer {
    Answer::Defect(format!("{method} payload does not match its schema"))
}

/// What own mode does not port yet, as a `GitCommandError` whose detail names it.
fn refusal(operation: &str, cwd: &str, what: &str) -> Value {
    git::error(
        operation,
        "git",
        cwd,
        &[(
            "detail",
            format!("tern-server does not read {what} yet.").into(),
        )],
    )
}

/// Fetches `remote` into the repository, as upstream's status refresh does when its fetch is
/// older than [`FETCH_FRESH`], and waits for it at most [`FETCH_WAIT`]. Failures are ignored, as
/// upstream logs and ignores them; a failed fetch waits as long as a fresh one before the next.
fn fetch_for_status(
    fetched: &Arc<Mutex<HashMap<(String, String), Instant>>>,
    common_dir: &str,
    remote: &str,
) -> git::Result<()> {
    let key = (common_dir.to_owned(), remote.to_owned());
    {
        let mut fetched = fetched.lock().map_err(|_| status_unavailable(common_dir))?;
        if fetched
            .get(&key)
            .is_some_and(|at| at.elapsed() < FETCH_FRESH)
        {
            return Ok(());
        }
        fetched.insert(key, Instant::now());
    }
    let fetch_worker_error = || {
        Fail::Git(git::error(
            "GitVcsDriver.fetchRemoteForStatus.fetch",
            "git",
            common_dir,
            &[(
                "detail",
                "The background Git worker stopped. Refresh Git status and retry.".into(),
            )],
        ))
    };
    let common_dir = common_dir.to_owned();
    let remote = remote.to_owned();
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let cwd = if node::basename(&common_dir) == ".git" {
                node::dirname(&common_dir)
            } else {
                common_dir.clone()
            };
            let _ = git::Call::new(
                "GitVcsDriver.fetchRemoteForStatus.fetch",
                &cwd,
                &[
                    "--git-dir",
                    &common_dir,
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    // FETCH_HEAD is written without a lock; a user's `git pull` would fail on it.
                    "--no-write-fetch-head",
                    "--",
                    &remote,
                ],
            )
            .env(FETCH_ENV)
            .timeout(FETCH_TIMEOUT)
            .run();
            let _ = done.send(());
        })
        .map_err(|_| fetch_worker_error())?;
    match wait.recv_timeout(FETCH_WAIT) {
        Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Ok(()),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(fetch_worker_error()),
    }
}

/// The background fetch interval in milliseconds: the `backgroundActivity` profile's, with a
/// custom override, else the older `automaticGitFetchInterval` key, else 30 s.
fn fetch_interval_ms(settings: &Value) -> u64 {
    const DEFAULT_MS: u64 = 30_000;
    let preset = |profile: &str| match profile {
        "performance" => Some(15_000),
        "balanced" => Some(DEFAULT_MS),
        "battery-saver" => Some(0),
        _ => None,
    };
    let activity = settings.get("backgroundActivity");
    let profile = activity
        .and_then(|activity| activity.get("profile"))
        .and_then(Value::as_str)
        .unwrap_or("balanced");
    let base_profile = activity
        .and_then(|activity| activity.get("baseProfile"))
        .and_then(Value::as_str);
    let overrides = activity
        .and_then(|activity| activity.get("overrides"))
        .and_then(Value::as_object)
        .filter(|overrides| !overrides.is_empty());
    let is_default = profile == "balanced" && base_profile.is_none() && overrides.is_none();
    if is_default {
        return settings
            .get("automaticGitFetchInterval")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_MS);
    }
    let base = if profile == "custom" {
        base_profile.unwrap_or("balanced")
    } else {
        profile
    };
    let custom = (profile == "custom")
        .then(|| overrides.and_then(|overrides| overrides.get("automaticGitFetchInterval")))
        .flatten()
        .and_then(Value::as_u64);
    custom.or_else(|| preset(base)).unwrap_or(DEFAULT_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_fetch_interval_from_profiles_and_older_keys() {
        assert_eq!(fetch_interval_ms(&json!({})), 30_000);
        assert_eq!(
            fetch_interval_ms(&json!({ "backgroundActivity": { "profile": "battery-saver" } })),
            0
        );
        assert_eq!(
            fetch_interval_ms(&json!({
                "backgroundActivity": {
                    "profile": "custom",
                    "baseProfile": "performance",
                    "overrides": { "automaticGitFetchInterval": 0 },
                }
            })),
            0
        );
        assert_eq!(
            fetch_interval_ms(&json!({
                "backgroundActivity": { "profile": "custom", "baseProfile": "performance" }
            })),
            15_000
        );
        assert_eq!(
            fetch_interval_ms(&json!({ "automaticGitFetchInterval": 0 })),
            0
        );
    }

    #[test]
    fn refusals_name_what_own_mode_does_not_read() {
        let error = refusal("op", "/repo", "this folder's refs");
        assert_eq!(error["_tag"], "GitCommandError");
        assert_eq!(
            error["detail"],
            "tern-server does not read this folder's refs yet."
        );
    }
}
