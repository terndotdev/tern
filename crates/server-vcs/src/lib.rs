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
//! The pull request in a status, `pullRequests.checks`, `git.resolvePullRequest` and the refine of
//! a status provider ask upstream's source control providers in the bridge
//! ([`SourceControl`]).

mod checkout;
pub mod checkpoints;
pub mod git;
mod provider;
pub mod pull_requests;
pub mod source_control;
mod status;
pub mod worktrees;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::source_control::{Exit, SourceControl};
use git::Fail;
use tern_server_files::{Outcome, node, real_path, refs, wire};
use tern_server_store::db::Database;
use tern_server_store::settings::Settings;
use tern_server_wire::Answer;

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
                "a folder whose .t3code/vcs.json picks the VCS".to_owned(),
            ));
        }
        let Some(detected) = refs::detect(cwd) else {
            return Err(Fail::Unported("a folder Git could not inspect".to_owned()));
        };
        let Some(layout) = detected else {
            self.forget(cwd);
            return Ok(status::merge(&status::Local::not_a_repository(), None));
        };
        if local_only {
            let local = self.local(cwd)?;
            let remotes = self.remotes.lock().unwrap_or_else(|e| e.into_inner());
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
                fetch_for_status(&fetched, common_dir, remote);
            }
        })?;
        let local = self.local(cwd)?;
        if !remote.is_repo {
            self.forget(cwd);
            return Ok(status::merge(&local, None));
        }
        let remote = match self.source_control.remote_status(cwd, remote.details) {
            Some(Exit::Success(value)) => match status::Remote::from_wire(&value) {
                Some(found) => found,
                // `GitWorkflowService.remoteStatus` found no repository since.
                None if value.is_null() => {
                    self.forget(cwd);
                    return Ok(status::merge(&local, None));
                }
                None => remote.remote,
            },
            Some(Exit::Failure(error)) => return Err(Fail::Git(error)),
            // No bridge, or one that could not answer: no source control CLI answered.
            Some(Exit::Invalid) | None => remote.remote,
        };
        let value = status::merge(&local, Some(&remote));
        self.remotes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cwd.to_owned(), (local.ref_name.clone(), remote));
        Ok(value)
    }

    /// The local part, with a provider no definition claims refined as
    /// `GitManager.resolveHostingProvider` refines it.
    fn local(&self, cwd: &str) -> git::Result<status::Local> {
        let mut local = status::local(cwd)?;
        if let (Some(provider), Some((remote_name, remote_url))) =
            (&local.provider, &local.provider_remote)
            && provider.get("kind").and_then(Value::as_str) == Some("unknown")
            && let Some(refined) =
                self.source_control
                    .refine_provider(cwd, provider, remote_name, remote_url)
        {
            local.provider = Some(refined);
        }
        Ok(local)
    }

    /// `pullRequests.checks`, answered by upstream's `PullRequestService` in the bridge.
    pub async fn checks(&self, payload: Option<Value>) -> Answer {
        if let Some(answer) = self
            .source_control
            .github_checks(self.db.clone(), payload.clone())
            .await
        {
            return answer;
        }
        let detail = "tern-server reads pull request checks through the provider bridge, which is not running.";
        self.through_bridge("pullRequests.checks", payload, || {
            json!({ "_tag": "PullRequestOperationError", "operation": "checks", "detail": detail })
        })
        .await
    }

    /// `git.resolvePullRequest`, answered by upstream's `GitWorkflowService` in the bridge.
    pub async fn resolve_pull_request(&self, payload: Option<Value>) -> Answer {
        if let Some(answer) = self.source_control.github_resolve(payload.clone()).await {
            return answer;
        }
        let cwd = payload
            .as_ref()
            .and_then(|payload| payload.get("cwd"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        self.through_bridge("git.resolvePullRequest", payload, || {
            refusal(
                "GitWorkflowService.resolvePullRequest",
                &cwd,
                "pull requests without the provider bridge",
            )
        })
        .await
    }

    /// `git.runStackedAction` when no bridge runs it: refused with a `GitCommandError` that says
    /// so. `None` when the bridge runs it, as upstream's `ws.ts` handler with its stores.
    pub fn git_action_refusal(&self, payload: Option<&Value>) -> Option<Answer> {
        if self.source_control.attached() {
            return None;
        }
        let cwd = payload
            .and_then(|payload| payload.get("cwd"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        Some(Answer::Exit(Err(without_bridge(
            "GitWorkflowService.runStackedAction",
            cwd,
        ))))
    }

    /// `git.preparePullRequestThread`: a checkout a running thread works in is not moved
    /// (`assertCheckoutIdle`, local mode only), then upstream's `GitWorkflowService` in the bridge
    /// checks the pull request out, in the checkout or a worktree, and runs the project's setup
    /// script there for the thread.
    pub async fn prepare_pull_request_thread(&self, payload: Option<Value>) -> Answer {
        let method = "git.preparePullRequestThread";
        let operation = "GitWorkflowService.preparePullRequestThread";
        let Some((cwd, local)) = payload.as_ref().and_then(|payload| {
            let fields = wire::Fields::of(payload)?;
            let mode = fields.string("mode")?;
            let cwd = fields.trimmed_non_empty("cwd")?.to_owned();
            matches!(mode, "local" | "worktree").then(|| (cwd, mode == "local"))
        }) else {
            return defect(method);
        };
        if local {
            let (db, at) = (self.db.clone(), cwd.clone());
            let idle =
                tokio::task::spawn_blocking(move || checkout::assert_idle(&db, operation, &at))
                    .await;
            match idle {
                Ok(Ok(())) => {}
                Ok(Err(fail)) => return answer(Err(fail), operation, &cwd),
                Err(error) => return Answer::Defect(error.to_string()),
            }
        }
        self.through_bridge(method, payload, || without_bridge(operation, &cwd))
            .await
    }

    async fn through_bridge(
        &self,
        method: &str,
        payload: Option<Value>,
        without: impl FnOnce() -> Value,
    ) -> Answer {
        match self.source_control.rpc(method, payload).await {
            Some(Ok(Exit::Success(value))) => Answer::Exit(Ok(value)),
            Some(Ok(Exit::Failure(error))) => Answer::Exit(Err(error)),
            Some(Ok(Exit::Invalid)) => defect(method),
            Some(Err(why)) => {
                Answer::Defect(format!("{method} failed in the provider bridge: {why}"))
            }
            None => Answer::Exit(Err(without())),
        }
    }

    fn forget(&self, cwd: &str) {
        self.remotes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(cwd);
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
        self.forget(&cwd);
    }
}

/// `ensureGitCommand`: the folder must be in a Git repository.
fn resolve(operation: &str, cwd: &str) -> git::Result<()> {
    if refs::picks_vcs(cwd) {
        return Err(Fail::Unported(
            "a folder whose .t3code/vcs.json picks the VCS".to_owned(),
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

/// A Git action without the bridge, which runs it.
fn without_bridge(operation: &str, cwd: &str) -> Value {
    git::error(
        operation,
        "git",
        cwd,
        &[(
            "detail",
            "tern-server runs Git actions in the provider bridge, which is not running.".into(),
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
) {
    let key = (common_dir.to_owned(), remote.to_owned());
    {
        let mut fetched = fetched.lock().unwrap_or_else(|e| e.into_inner());
        if fetched
            .get(&key)
            .is_some_and(|at| at.elapsed() < FETCH_FRESH)
        {
            return;
        }
        fetched.insert(key, Instant::now());
    }
    let common_dir = common_dir.to_owned();
    let remote = remote.to_owned();
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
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
    });
    let _ = wait.recv_timeout(FETCH_WAIT);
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
