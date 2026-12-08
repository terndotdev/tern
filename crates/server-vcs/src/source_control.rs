//! Upstream's source control providers, which run in the provider bridge
//! (`bridge/src/sourceControl.ts`): the pull request in a Git status, `pullRequests.checks`,
//! `git.resolvePullRequest`, and the refine of a repository identity or status provider on a host
//! no definition claims. Why they run there and not in Rust is in
//! `docs/server-orchestration.md` ("Source control in own mode").
//!
//! Own mode started without a bridge has none to ask, and answers as upstream does when no
//! source control CLI answers.

pub mod github;
mod process;
mod pulls;
mod repository;

use std::future::Future;
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tokio::runtime::Handle;

use tern_server_bridge::{self as bridge, BridgeError};

#[derive(Default)]
pub struct SourceControl {
    bridge: OnceLock<(Arc<bridge::Bridge>, Handle)>,
    github: OnceLock<(Arc<repository::Reads>, Handle)>,
}

/// How the bridge answered a request that runs one of upstream's RPC handlers.
pub enum Exit {
    Success(Value),
    /// The failure, encoded with the RPC's error schema.
    Failure(Value),
    /// The payload does not match the RPC's schema.
    Invalid,
}

impl SourceControl {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Asks `bridge` from now on. Call it on the runtime the bridge runs on.
    pub fn attach(&self, bridge: Arc<bridge::Bridge>) {
        let _ = self.bridge.set((bridge, Handle::current()));
    }

    /// Install the opt-in Rust reads using the runtime that owns their connections.
    pub fn enable_github(&self, client: github::Client) {
        let _ = self
            .github
            .set((Arc::new(repository::Reads::new(client)), Handle::current()));
    }

    pub fn enable_github_from_environment(&self) -> Result<(), github::Error> {
        if self.github.get().is_none()
            && std::env::var("TERN_RUST_SOURCE_CONTROL").as_deref() == Ok("1")
        {
            let http = github::Http::new(
                github::load_roots(None)?,
                hyper_util::client::proxy::matcher::Matcher::from_env(),
            );
            self.enable_github(github::Client::new(
                http,
                github::Credentials::from_environment(),
            ));
        }
        Ok(())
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

    pub fn attached(&self) -> bool {
        self.bridge.get().is_some()
    }

    /// Sends a request, starting the bridge when needed; `None` without a bridge.
    pub async fn request(&self, method: &str, params: Value) -> Option<Result<Value, BridgeError>> {
        let (bridge, _) = self.bridge.get()?;
        Some(bridge.request(method, params).await)
    }

    /// [`request`](Self::request) from a thread outside the runtime, which it blocks.
    pub fn request_blocking(
        &self,
        method: &str,
        params: Value,
    ) -> Option<Result<Value, BridgeError>> {
        let (bridge, handle) = self.bridge.get()?;
        let bridge = bridge.clone();
        let method = method.to_owned();
        let (done, wait) = std::sync::mpsc::channel();
        handle.spawn(async move {
            let _ = done.send(bridge.request(&method, params).await);
        });
        Some(
            wait.recv()
                .unwrap_or(Err(BridgeError::Call(bridge::CallError::Closed))),
        )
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

    /// Runs upstream's handler for `method` on `payload` (`pullRequests.checks`,
    /// `git.resolvePullRequest`); `None` without a bridge.
    pub async fn rpc(&self, method: &str, payload: Option<Value>) -> Option<Result<Exit, String>> {
        let answer = self
            .request(method, json!({ "payload": payload.unwrap_or(Value::Null) }))
            .await?;
        Some(match answer {
            Ok(answer) => {
                exit(answer).ok_or_else(|| format!("{method}: the bridge answered oddly"))
            }
            Err(BridgeError::Call(bridge::CallError::Failed(error)))
                if error.code == bridge::RpcError::INVALID_PARAMS =>
            {
                Ok(Exit::Invalid)
            }
            Err(error) => Err(error.to_string()),
        })
    }

    /// `sourceControl.remoteStatus`: the remote part of a status from the details Rust read.
    /// `None` without a bridge or when it could not answer, which is logged.
    pub fn remote_status(&self, cwd: &str, details: Value) -> Option<Exit> {
        if self.github.get().is_some() {
            let cwd = cwd.to_owned();
            return self.github_blocking(move |github| async move {
                Exit::Success(github.remote_status(&cwd, details).await)
            });
        }
        let answer = self.request_blocking(
            "sourceControl.remoteStatus",
            json!({ "cwd": cwd, "details": details }),
        )?;
        match answer.map(exit) {
            Ok(Some(exit)) => Some(exit),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, "the bridge did not look the pull request up");
                None
            }
        }
    }

    /// `sourceControl.resolveContext`: the provider the source control registry finds for a
    /// remote no definition claims, or `None` when none claims it or the bridge is not there.
    pub fn refine_provider(
        &self,
        cwd: &str,
        provider: &Value,
        remote_name: &str,
        remote_url: &str,
    ) -> Option<Value> {
        if self.github.get().is_some() {
            let (provider, remote_url) = (provider.clone(), remote_url.to_owned());
            return self
                .github_blocking(move |github| async move {
                    github.refine_provider(&provider, &remote_url).await
                })
                .flatten();
        }
        let context =
            json!({ "provider": provider, "remoteName": remote_name, "remoteUrl": remote_url });
        match self.request_blocking(
            "sourceControl.resolveContext",
            json!({ "cwd": cwd, "context": context }),
        )? {
            Ok(context) => context
                .get("provider")
                .filter(|provider| provider.is_object())
                .cloned(),
            Err(error) => {
                tracing::warn!(%error, "the bridge did not refine a status provider");
                None
            }
        }
    }

    /// `repositoryIdentity.refine`: the identity after the providers' refine, as
    /// `layerRepositoryIdentityResolver` runs it, or `None` when the bridge could not answer,
    /// where upstream keeps the identity as it was.
    pub fn refine_identity(&self, identity: &Value) -> Option<Value> {
        if self.github.get().is_some() {
            let identity = identity.clone();
            return self.github_blocking(move |github| async move {
                github.refine_identity(identity).await
            });
        }
        match self.request_blocking("repositoryIdentity.refine", json!({ "identity": identity }))? {
            Ok(identity) if identity.is_object() => Some(identity),
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(%error, "the bridge did not refine a repository identity");
                None
            }
        }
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

impl ReadFailure {
    fn transport(message: String) -> Self {
        Self {
            message,
            ..Self::default()
        }
    }
}

impl SourceControl {
    /// One of `PullRequestService`'s reads (`summary`, `detail`, `activity`, `threadComments`,
    /// `stack`, `watchFingerprint`, `batchesReads`) in the bridge (`pullRequests.read`); `None`
    /// without a bridge.
    pub async fn read_pull_request(
        &self,
        db: &Arc<tern_server_store::db::Database>,
        method: &str,
        input: Value,
        options: Value,
    ) -> Option<Result<Value, ReadFailure>> {
        if let Some((github, _)) = self.github.get()
            && matches!(method, "summary" | "detail")
        {
            return Some(github.watch_detail(db, method, input).await);
        }
        let answer = self
            .request(
                "pullRequests.read",
                json!({ "method": method, "input": input, "options": options }),
            )
            .await?;
        Some(match answer {
            Ok(answer) => match exit(answer) {
                Some(Exit::Success(value)) => Ok(value),
                Some(Exit::Failure(error)) => Err(ReadFailure {
                    tag: error["_tag"].as_str().unwrap_or_default().to_owned(),
                    reason: error["reason"].as_str().map(str::to_owned),
                    provider_reason: error["providerReason"].as_str().map(str::to_owned),
                    retry_at: error["retryAt"].as_f64(),
                    message: error["message"].as_str().unwrap_or_default().to_owned(),
                }),
                _ => Err(ReadFailure::transport(format!(
                    "pullRequests.read {method}: the bridge answered oddly"
                ))),
            },
            Err(error) => Err(ReadFailure::transport(error.to_string())),
        })
    }
}

fn exit(answer: Value) -> Option<Exit> {
    match answer.get("exit")?.as_str()? {
        "success" => Some(Exit::Success(answer.get("value")?.clone())),
        "failure" => Some(Exit::Failure(answer.get("error")?.clone())),
        _ => None,
    }
}
