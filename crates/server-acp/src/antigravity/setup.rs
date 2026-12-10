//! The runtimes the provider registry starts for itself (`makeDisposableRuntime` and
//! `makeAntigravityAcpRuntime` in upstream's driver): a model refresh, a sign-in, a sign-out or a
//! version check, in a temporary folder, with no MCP servers, no client file access and no
//! system prompt of tern's. Nothing the agent asks of the client is answered.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;

use super::auth::{
    AuthorizationUrlSink, antigravity_stderr_handler_to, antigravity_stdout_filter_to,
};
use super::{
    antigravity_runtime_options, antigravity_session_meta, antigravity_session_mode,
    normalize_antigravity_session_update,
};
use crate::rpc::{AcpError, Spawn};
use crate::runtime::{CancelBehavior, ClientHandler, Options, ResumeMethod};

/// What a setup runtime runs.
#[derive(Debug, Clone)]
pub struct SetupLaunch {
    pub command: String,
    pub args: Vec<String>,
    /// The complete environment.
    pub env: HashMap<String, String>,
    pub cwd: PathBuf,
    /// The instance's sign-in method, which `authenticate` names.
    pub auth_method: String,
    /// `clientInfo.version`.
    pub client_version: String,
}

/// The options of a setup runtime: a sign-in link agy prints goes to `sink`, or without one
/// fails the runtime as "sign in first".
pub fn setup_runtime_options(launch: SetupLaunch, sink: Option<AuthorizationUrlSink>) -> Options {
    let antigravity = antigravity_runtime_options(
        Some(&launch.auth_method),
        false,
        None,
        &launch.client_version,
    );
    let mut options = Options {
        spawn: Spawn {
            command: launch.command,
            args: launch.args,
            cwd: Some(launch.cwd.clone()),
            env: Some(launch.env),
        },
        cwd: launch.cwd.display().to_string(),
        auth_method_id: Some(antigravity.auth_method_id),
        authenticate_eagerly: antigravity.authenticate_eagerly,
        resume_method: Some(ResumeMethod::Resume),
        cancel_behavior: CancelBehavior::WaitForPrompt,
        client_info: antigravity.client_info,
        client_capabilities: antigravity.client_capabilities,
        ..Options::default()
    };
    options.hooks.session_meta = Some(Arc::new(|initialize: &Value| {
        antigravity_session_meta(initialize, None)
    }));
    options.hooks.stdout = Some(antigravity_stdout_filter_to(sink.clone()));
    options.hooks.on_stderr = Some(Arc::new(move || {
        antigravity_stderr_handler_to(sink.clone())
    }));
    options.hooks.transform_session_update = Some(Arc::new(normalize_antigravity_session_update));
    options.hooks.session_mode = Some(Arc::new(antigravity_session_mode));
    options
}

/// Refuses whatever a setup runtime's agent asks; it has no thread to ask in.
pub struct NoClient;

impl ClientHandler for NoClient {
    fn request(
        &self,
        _request_id: String,
        method: String,
        _params: Value,
    ) -> BoxFuture<'static, Result<Value, AcpError>> {
        Box::pin(async move { Err(AcpError::method_not_found(&method)) })
    }
}
