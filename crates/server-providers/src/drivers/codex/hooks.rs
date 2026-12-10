//! What the Codex adapter asks the registry (`CodexHost`), in place of the bridge's `codex.*`
//! methods: an existing launch, a session's usage reading, and the refusal of a Codex version
//! that does not work with this server.

use std::sync::{Arc, Weak};

use serde_json::Value;
use tern_server_bridge::RpcError;
use tern_server_codex::{Compatibility, PrepareExisting};
use tern_server_provider::AdapterError;

use super::{CodexDriver, CodexInstance, KIND, codex_instance};
use crate::driver::Instance;
use crate::manifest::compatibility;
use crate::registry::Registry;

/// A session's usage and sign-in reading of an instance (`publish_account`).
pub type PublishAccount = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// What `CodexHost` takes from the registry.
pub struct AdapterHooks {
    pub prepare_existing: PrepareExisting,
    pub publish_account: PublishAccount,
}

fn failed(detail: String) -> AdapterError {
    AdapterError::Failed(RpcError::new(RpcError::FAILED, detail))
}

/// The live Codex instance `id` of `registry`.
fn instance(registry: &Weak<Registry>, id: &str) -> Result<Arc<dyn Instance>, AdapterError> {
    registry
        .upgrade()
        .and_then(|registry| registry.instance(id))
        .filter(|instance| codex_instance(instance).is_some())
        .ok_or_else(|| failed("No Codex instance matches the request.".into()))
}

fn with_codex<T>(instance: &Arc<dyn Instance>, use_codex: impl FnOnce(&CodexInstance) -> T) -> T {
    use_codex(codex_instance(instance).expect("checked to be a Codex instance"))
}

/// The hooks of the Codex instances `registry` runs.
pub fn adapter_hooks(registry: Weak<Registry>) -> AdapterHooks {
    let existing = registry.clone();
    AdapterHooks {
        prepare_existing: Arc::new(move |id| {
            let found = instance(&existing, id);
            Box::pin(async move {
                let instance = found?;
                with_codex(&instance, CodexInstance::prepare_existing)
                    .await
                    .map_err(failed)
            })
        }),
        publish_account: Arc::new(move |id, patch| {
            if let Ok(instance) = instance(&registry, id) {
                with_codex(&instance, |codex| codex.account_patch(&patch));
            }
        }),
    }
}

impl CodexDriver {
    /// The adapter's refusal of a Codex version the manifest rates broken
    /// (`CodexAdapter::refuse_incompatible`).
    pub fn refusal(&self) -> Compatibility {
        let shared = Arc::downgrade(&self.shared);
        Arc::new(move |version| {
            let host = shared.upgrade()?.host.get()?.clone();
            let advisory = host.manifest.compatibility(KIND, Some(version));
            compatibility::broken_version_detail("Codex", version, advisory.as_ref(), None)
        })
    }
}
