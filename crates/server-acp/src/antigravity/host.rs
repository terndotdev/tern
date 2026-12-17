//! What Antigravity's flavor asks of the provider registry, which keeps the instance's sign-in,
//! installation, profile and model list (upstream's `AntigravityDriver` and tern's
//! `antigravityLocal.ts`): a managed instance's spawn and its version check, and what a session
//! tells the registry as it runs (`onSessionStarted`, `onSessionEvent`, `onAuthRequired`).

use std::collections::HashMap;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tern_server_acp_core::rpc::AcpError;
use tokio::sync::watch;

/// How a managed instance's agent starts (`prepareSpawn`): what to run, under a lease the
/// registry holds until [`AntigravityHost::release`].
#[derive(Debug, Clone)]
pub struct PreparedSpawn {
    pub command: String,
    pub args: Vec<String>,
    /// The complete environment.
    pub env: HashMap<String, String>,
    /// Names the lease: the installation's, the sign-in gate's hold and the run's temp folder.
    pub lease_id: String,
    /// The instance's profile, where agy keeps its app data in `antigravity-acp`.
    pub profile_directory: String,
    /// The sign-in method the instance's settings choose (`auth.authMethod`).
    pub auth_method: String,
    /// Turns true when the registry stops the process (a sign-in or sign-out).
    pub stop: Option<watch::Receiver<bool>>,
}

/// The provider registry's side of an Antigravity instance.
pub trait AntigravityHost: Send + Sync + 'static {
    /// `prepareSpawn`: the sign-in gate, the installation and the profile for a managed
    /// instance's agent in `cwd`, with the thread's variables.
    fn prepare_spawn(
        &self,
        instance_id: &str,
        cwd: &str,
        thread_env: Option<HashMap<String, String>>,
    ) -> BoxFuture<'static, Result<PreparedSpawn, AcpError>>;

    /// `runtimeIncompatibility` at the handshake: an error when the registry refuses the
    /// version the agent reported.
    fn check_version(
        &self,
        lease_id: &str,
        version: Option<String>,
    ) -> BoxFuture<'static, Result<(), AcpError>>;

    /// The agent is gone: the lease ends.
    fn release(&self, lease_id: &str);

    /// `onSessionStarted`: `started` is the runtime's start result as upstream encodes it.
    fn session_started(&self, instance_id: &str, started: Value, cwd: &str, resumed: bool);

    /// `onSessionEvent`: the events the registry watches (`ConfigOptionsUpdated`,
    /// `AvailableCommandsUpdated`), as upstream tags them.
    fn session_event(&self, instance_id: &str, event: Value, cwd: &str);

    /// A start failed because the agent needs a sign-in; `lease_id` is a managed runtime's
    /// lease, whose sign-in gate hears it.
    fn auth_required(&self, instance_id: &str, lease_id: Option<&str>);

    /// `defaultModel`: the model catalog's default chat model for the instance.
    fn default_model(&self, instance_id: &str) -> BoxFuture<'static, Option<String>>;

    /// The instance's provider snapshot (`ServerProvider`), when the registry has one.
    fn provider(&self, instance_id: &str) -> Option<Value>;
}

/// No registry: a managed instance cannot start, and nothing is told.
pub struct NoAntigravityHost;

impl AntigravityHost for NoAntigravityHost {
    fn prepare_spawn(
        &self,
        _instance_id: &str,
        _cwd: &str,
        _thread_env: Option<HashMap<String, String>>,
    ) -> BoxFuture<'static, Result<PreparedSpawn, AcpError>> {
        Box::pin(async {
            Err(AcpError::transport(
                "The provider registry cannot prepare Antigravity.",
            ))
        })
    }

    fn check_version(
        &self,
        _lease_id: &str,
        _version: Option<String>,
    ) -> BoxFuture<'static, Result<(), AcpError>> {
        Box::pin(async { Ok(()) })
    }

    fn release(&self, _lease_id: &str) {}

    fn session_started(&self, _instance_id: &str, _started: Value, _cwd: &str, _resumed: bool) {}

    fn session_event(&self, _instance_id: &str, _event: Value, _cwd: &str) {}

    fn auth_required(&self, _instance_id: &str, _lease_id: Option<&str>) {}

    fn default_model(&self, _instance_id: &str) -> BoxFuture<'static, Option<String>> {
        Box::pin(async { None })
    }

    fn provider(&self, _instance_id: &str) -> Option<Value> {
        None
    }
}

/// `supportsNativeGoals`: the snapshot lists a `/goal` command.
pub fn snapshot_supports_native_goals(provider: Option<&Value>) -> bool {
    provider
        .and_then(|provider| provider["slashCommands"].as_array())
        .is_some_and(|commands| commands.iter().any(|command| command["name"] == "goal"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_snapshot_decides_native_goals() {
        let provider = json!({ "slashCommands": [{ "name": "plan" }, { "name": "goal" }] });
        assert!(snapshot_supports_native_goals(Some(&provider)));
        let bare = json!({ "slashCommands": [{ "name": "plan" }] });
        assert!(!snapshot_supports_native_goals(Some(&bare)));
        assert!(!snapshot_supports_native_goals(None));
    }
}
