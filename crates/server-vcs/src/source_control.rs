//! Native GitHub reads and writes, with the token the settings, the environment or the GitHub
//! CLI holds for each host.

pub mod github;
mod issue_detail;
pub use issue_detail::{IssueLinkMetadata, ProjectIssue};
mod issue_list;
mod issue_states;
mod issue_write;
pub use issue_write::{IssueMutation, IssueState, IssueWriteTarget, IssueWriter};
mod issues;
mod items;
pub use items::Items;
mod links;
mod materialize;
mod process;
mod pull_list;
pub(crate) mod pull_write;
pub(crate) use materialize::PullHead;
mod pulls;
mod repository;
mod search;
mod workspace;

use std::future::Future;
use std::sync::{Arc, OnceLock};

use serde_json::Value;
use tokio::runtime::Handle;

use crate::BoxFuture;

#[derive(Default)]
pub struct SourceControl {
    github: OnceLock<(Arc<repository::Reads>, Handle)>,
}

fn issue_write_unavailable() -> tern_server_wire::Answer {
    issue_write::failure(
        "write",
        "unavailable",
        "GitHub issue writes are unavailable.",
    )
}

impl SourceControl {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Install GitHub reads using the runtime that owns their connections.
    pub fn enable_github(&self, client: github::Client) {
        let _ = self
            .github
            .set((Arc::new(repository::Reads::new(client)), Handle::current()));
    }

    pub fn enable_github_from_environment(
        self: &Arc<Self>,
        settings: Arc<tern_server_store::settings::Settings>,
    ) -> Result<(), github::Error> {
        if self.github.get().is_none() {
            let http = github::Http::new(
                github::load_roots(None)?,
                hyper_util::client::proxy::matcher::Matcher::from_env(),
            );
            let credentials =
                github::Credentials::from_environment().with_settings(settings.clone());
            self.enable_github(github::Client::new(http, credentials).with_app(settings));
        }
        Ok(())
    }

    pub async fn settings_call(&self, method: &str, input: &Value) -> Result<Value, Value> {
        let (reads, _) = self.github.get().ok_or_else(|| {
            serde_json::json!({
                "_tag": "SourceControlSignInError", "provider": "github", "host": "github.com",
                "reason": "unsupported", "detail": "GitHub settings are unavailable on this server."
            })
        })?;
        match method {
            "server.discoverSourceControl" => Ok(reads.client.discovery().await),
            "sourceControl.starred" | "sourceControl.star" => {
                reads.client.star_call(method, input).await
            }
            _ => reads.client.app_sign_in(method, input).await,
        }
    }

    pub(crate) async fn pull_writer(
        &self,
        cwd: &str,
        remote: &str,
        branch: &str,
    ) -> Result<pull_write::PullWriter, github::Error> {
        let (reads, _) = self.github.get().ok_or(github::Error::InvalidRequest)?;
        pull_write::PullWriter::new(reads.clone(), cwd, remote, branch).await
    }

    /// VCS status and identity enrichment already run off the async runtime.
    /// Submit the GitHub work to the runtime that owns its connections.
    fn github_blocking<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
        &self,
        run: impl FnOnce(Arc<repository::Reads>) -> F,
    ) -> Option<T> {
        let (github, handle) = self.github.get()?;
        let (send, wait) = std::sync::mpsc::sync_channel(1);
        let task = run(github.clone());
        handle.spawn(async move {
            let _ = send.send(task.await);
        });
        wait.recv().ok()
    }

    pub(crate) async fn github_checks(
        &self,
        db: Arc<tern_server_store::db::Database>,
        input: Option<Value>,
    ) -> Option<tern_server_wire::Answer> {
        let (github, _) = self.github.get()?;
        Some(github.checks(db, input).await)
    }

    pub(crate) async fn github_work_board_issues(
        &self,
        db: Arc<tern_server_store::db::Database>,
        input: Option<Value>,
    ) -> Option<tern_server_wire::Answer> {
        let (github, _) = self.github.get()?;
        Some(github.work_board_issues(db, input).await)
    }

    pub(crate) async fn github_pull_request_list(
        &self,
        db: Arc<tern_server_store::db::Database>,
        input: Option<Value>,
    ) -> Option<tern_server_wire::Answer> {
        let (github, _) = self.github.get()?;
        Some(github.pull_request_list(db, input).await)
    }

    pub(crate) async fn github_pull_request_list_stats(
        &self,
        db: Arc<tern_server_store::db::Database>,
        input: Option<Value>,
    ) -> Option<tern_server_wire::Answer> {
        let (github, _) = self.github.get()?;
        Some(github.pull_request_list_stats(db, input).await)
    }

    pub(crate) async fn github_issue_list(
        &self,
        db: Arc<tern_server_store::db::Database>,
        input: Option<Value>,
    ) -> Option<tern_server_wire::Answer> {
        let (github, _) = self.github.get()?;
        Some(github.issue_list(db, input).await)
    }

    pub(crate) async fn github_issue_detail(
        &self,
        db: Arc<tern_server_store::db::Database>,
        input: Option<Value>,
    ) -> Option<tern_server_wire::Answer> {
        let (github, _) = self.github.get()?;
        Some(github.issue_detail(db, input).await)
    }

    /// List issues in one configured project for an authenticated MCP caller.
    pub async fn list_project_issues(
        &self,
        db: Arc<tern_server_store::db::Database>,
        input: Value,
    ) -> Option<tern_server_wire::Answer> {
        let (github, _) = self.github.get()?;
        Some(github.list_issues(db, Some(input), true).await)
    }

    /// Read an MCP issue only through a matching configured project binding.
    pub async fn read_project_issue(
        &self,
        db: &Arc<tern_server_store::db::Database>,
        project: Option<&str>,
        preferred: Option<&str>,
        input: &Value,
    ) -> Option<tern_server_wire::Answer> {
        let (github, _) = self.github.get()?;
        Some(
            github
                .read_project_issue(db, project, preferred, input)
                .await,
        )
    }

    /// Where the issues at `urls` stand, by address, read as the `project` reads its own. Empty
    /// without a GitHub client.
    pub async fn issue_states(
        &self,
        db: &Arc<tern_server_store::db::Database>,
        project: &str,
        urls: Vec<String>,
    ) -> std::collections::HashMap<String, Value> {
        match self.github.get() {
            Some((github, _)) => github.issue_states(db, project, urls).await,
            None => Default::default(),
        }
    }

    /// Resolve a thread link through a single configured project before any issue lookup.
    pub fn resolve_project_issue<'a>(
        &'a self,
        db: &'a Arc<tern_server_store::db::Database>,
        project: &'a str,
        input: &'a Value,
    ) -> BoxFuture<'a, Result<ProjectIssue, tern_server_wire::Answer>> {
        Box::pin(async move {
            let (github, _) = self.github.get().ok_or_else(issue_detail::unavailable)?;
            github
                .resolve_project_issue(db, Some(project), None, input)
                .await
        })
    }

    pub fn issue_link_metadata<'a>(
        &'a self,
        issue: &'a ProjectIssue,
    ) -> BoxFuture<'a, Result<IssueLinkMetadata, tern_server_wire::Answer>> {
        Box::pin(async move {
            let (github, _) = self.github.get().ok_or_else(issue_detail::unavailable)?;
            github.issue_link_metadata(issue).await
        })
    }

    pub fn resolve_issue_write<'a>(
        &'a self,
        db: &'a Arc<tern_server_store::db::Database>,
        project: &'a str,
        input: &'a Value,
        operation: &'a IssueMutation,
    ) -> BoxFuture<'a, Result<IssueWriteTarget, tern_server_wire::Answer>> {
        Box::pin(async move {
            let (github, _) = self.github.get().ok_or_else(issue_write_unavailable)?;
            issue_write::resolve(github, db, project, input, operation).await
        })
    }

    pub fn issue_writer<'a>(
        &'a self,
        target: &'a IssueWriteTarget,
        operation: &'a IssueMutation,
    ) -> BoxFuture<'a, Result<IssueWriter<'a>, tern_server_wire::Answer>> {
        Box::pin(async move {
            let (github, _) = self.github.get().ok_or_else(issue_write_unavailable)?;
            IssueWriter::authorize(github, target, operation).await
        })
    }

    pub(crate) async fn github_resolve(
        &self,
        input: Option<Value>,
    ) -> Option<tern_server_wire::Answer> {
        let (github, _) = self.github.get()?;
        Some(github.resolve_pr(input).await)
    }

    /// Enrich the local Git status with the current branch's pull request.
    pub(crate) fn remote_status(&self, cwd: &str, details: Value) -> Result<Option<Value>, ()> {
        let cwd = cwd.to_owned();
        self.github_blocking(move |github| async move { github.remote_status(&cwd, details).await })
            .transpose()
    }

    /// Check whether the GitHub CLI claims a host that static definitions did not identify.
    pub fn refine_provider(&self, provider: &Value, remote_url: &str) -> Option<Value> {
        let (provider, remote_url) = (provider.clone(), remote_url.to_owned());
        self.github_blocking(move |github| async move {
            github.refine_provider(&provider, &remote_url).await
        })
        .flatten()
    }

    /// Refine a repository identity using the GitHub CLI's known hosts.
    pub fn refine_identity(&self, identity: &Value) -> Option<Value> {
        let identity = identity.clone();
        self.github_blocking(move |github| async move { github.refine_identity(identity).await })
    }
}

/// Why a pull request read failed, as upstream's `PullRequestService` failed it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReadFailure {
    /// `PullRequestUnavailableError` or `PullRequestOperationError`; empty when the read failed
    /// otherwise.
    pub tag: String,
    /// `PullRequestOperationError`'s `not-found`, or `PullRequestUnavailableError`'s reason.
    pub reason: Option<String>,
    /// The reason of the `PullRequestProviderError` an operation error carries.
    pub provider_reason: Option<String>,
    /// When a rate limit anywhere in the cause lifts.
    pub retry_at: Option<f64>,
    pub message: String,
}

impl SourceControl {
    /// Read a GitHub pull request through Rust for the watch and sync reactors.
    pub fn read_pull_request<'a>(
        &'a self,
        db: &'a Arc<tern_server_store::db::Database>,
        method: &'a str,
        input: Value,
        options: Value,
    ) -> BoxFuture<'a, Option<Result<Value, ReadFailure>>> {
        Box::pin(async move {
            let (github, _) = self.github.get()?;
            Some(github.read_pull_request(db, method, input, options).await)
        })
    }
}
