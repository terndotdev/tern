//! Native GitHub reads and writes. The bridge resolves hosted secret references.

pub mod github;
mod links;
mod materialize;
mod process;
pub(crate) mod pull_write;
pub(crate) use materialize::PullHead;
mod pulls;
mod repository;

use std::future::Future;
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tokio::runtime::Handle;

use tern_server_bridge::{self as bridge, BridgeError};

#[derive(Default)]
pub struct SourceControl {
    bridge: OnceLock<Arc<bridge::Bridge>>,
    github: OnceLock<(Arc<repository::Reads>, Handle)>,
}

impl SourceControl {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Asks `bridge` from now on. Call it on the runtime the bridge runs on.
    pub fn attach(&self, bridge: Arc<bridge::Bridge>) {
        let _ = self.bridge.set(bridge);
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
            let source_control = Arc::downgrade(self);
            let credentials = github::Credentials::from_environment().with_settings(
                settings,
                Arc::new(move |host| {
                    let source_control = source_control.clone();
                    Box::pin(async move {
                        let source_control = source_control.upgrade()?;
                        let reply = source_control
                            .request(
                                "settings.resolveGitHubToken",
                                json!({"host": host.as_str()}),
                            )
                            .await?
                            .ok()?;
                        reply.as_str().map(str::to_owned)
                    })
                }),
            );
            self.enable_github(github::Client::new(http, credentials));
        }
        Ok(())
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
    /// Submit the GitHub work to the runtime as with the bridge asks below.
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

    async fn request(&self, method: &str, params: Value) -> Option<Result<Value, BridgeError>> {
        Some(self.bridge.get()?.request(method, params).await)
    }

    pub(crate) async fn github_checks(
        &self,
        db: Arc<tern_server_store::db::Database>,
        input: Option<Value>,
    ) -> Option<tern_server_wire::Answer> {
        let (github, _) = self.github.get()?;
        Some(github.checks(db, input).await)
    }

    pub(crate) async fn github_resolve(
        &self,
        input: Option<Value>,
    ) -> Option<tern_server_wire::Answer> {
        let (github, _) = self.github.get()?;
        Some(github.resolve_pr(input).await)
    }

    /// Enrich the local Git status with the current branch's pull request.
    pub fn remote_status(&self, cwd: &str, details: Value) -> Option<Value> {
        let cwd = cwd.to_owned();
        self.github_blocking(move |github| async move { github.remote_status(&cwd, details).await })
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
    /// `PullRequestUnavailableError` or `PullRequestOperationError`; empty when the bridge or its
    /// transport failed instead.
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
    pub async fn read_pull_request(
        &self,
        db: &Arc<tern_server_store::db::Database>,
        method: &str,
        input: Value,
        options: Value,
    ) -> Option<Result<Value, ReadFailure>> {
        let (github, _) = self.github.get()?;
        Some(github.read_pull_request(db, method, input, options).await)
    }
}
