//! Antigravity's driver: which instances run on its flavor, and the flavor each one gets.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use tern_server_acp_core::flavor::{Flavor, FlavorDriver, LocalInstance};

use super::flavor::Antigravity;
use super::host::AntigravityHost;
use super::local::antigravity_instance;

/// The `antigravity` instances of the ACP adapter. A managed instance's spawn comes from the
/// provider registry, which keeps its profile, installation and sign-in ([`AntigravityHost`]).
pub struct AntigravityFlavorDriver {
    /// The provider registry's side of the instances.
    pub host: Arc<dyn AntigravityHost>,
    /// `host.paths.attachmentsDir`, which the agent may read through tern.
    pub attachments_dir: PathBuf,
    /// The server's version, which the agent's `clientInfo` carries.
    pub server_version: String,
}

impl FlavorDriver for AntigravityFlavorDriver {
    fn instance(
        &self,
        instance_id: &str,
        entry: &Value,
        environment: &HashMap<String, String>,
    ) -> Option<(LocalInstance, Arc<dyn Flavor>)> {
        let antigravity = antigravity_instance(entry, environment)?;
        // The flavor makes each runtime's spawn, as upstream's `makeRuntime` does: the user's own
        // agy, or what the registry prepares for a managed instance.
        let local = LocalInstance {
            command: "agy".into(),
            args: vec!["acp".to_owned()],
            env: antigravity.environment.clone(),
            auth_method_id: Some("oauth-personal".to_owned()),
            custom_models: Vec::new(),
        };
        let flavor = Antigravity::new(
            instance_id,
            antigravity,
            self.host.clone(),
            self.attachments_dir.display().to_string(),
            self.server_version.clone(),
        );
        Some((local, Arc::new(flavor)))
    }
}
