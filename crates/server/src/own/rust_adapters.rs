//! Routes ACP, Antigravity, Claude and Codex to their Rust adapters and the remaining drivers
//! to the bridge.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_acp::adapter::{AcpAdapter, AcpHost, Drivers, SelfInvocation};
use tern_server_claude::adapter::{ClaudeAdapter, ClaudeHost};
use tern_server_claude::model::ModelCatalog;
use tern_server_claude::model::catalog::{CatalogModel, CatalogModelInfo};
use tern_server_claude::pipe::ClaudeSdk;
use tern_server_claude::pipe::node::NodePipe;
use tern_server_codex::{CodexAdapter, CodexHost};
use tern_server_provider::mcp_sessions::{McpSessionConfig, McpSessions};
use tern_server_provider::registry::BUILT_IN_DRIVERS;
use tern_server_provider::{EventSink, ProviderAdapter, Registry};

use super::antigravity::{BridgeRegistry, RegistryAntigravity};
use super::{Own, bridge, codex_installation::NativeInstallation};

/// The registry for `bridge`, started with `command`, whose adapter is `bridge_adapter`.
pub(super) fn registry(
    own: &Arc<Own>,
    command: &bridge::Command,
    bridge: &Arc<bridge::Bridge>,
    bridge_adapter: Arc<dyn ProviderAdapter>,
    sink: EventSink,
    installer: Option<Arc<NativeInstallation>>,
) -> Registry {
    // The ACP adapter hands the `acpRegistry` instances it does not run (registry agents and the
    // agents upstream gives a flavor) to the bridge's until step 18p.
    let acp: Arc<dyn ProviderAdapter> = AcpAdapter::new(
        acp_host(own, command, bridge),
        bridge_adapter.clone(),
        sink.clone(),
        ACP_DRIVERS,
    );
    // Claude's adapter hands an instance set to stay on the bridge's adapter
    // (`config.adapter: "bridge"`) to it, until a real run holds.
    let claude: Arc<dyn ProviderAdapter> = ClaudeAdapter::new(
        claude_host(own, command, bridge),
        bridge_adapter.clone(),
        sink.clone(),
    );
    let settings = Arc::downgrade(&own.settings);
    let environment = bridge_environment(command);
    let (prepare_managed, release_managed) =
        super::managed_codex::hooks(own, bridge, &environment, installer);
    let providers = Arc::downgrade(&own.providers);
    let attachments_dir = own.assets.attachments_dir().to_owned();
    let adapter = CodexAdapter::new(
        CodexHost {
            instance: Arc::new(move |instance| {
                let settings = settings.upgrade()?;
                settings.for_bridge(&settings.current())["providerInstances"]
                    .get(instance)
                    .cloned()
            }),
            environment,
            version: crate::store::baseline::SERVER_VERSION.to_owned(),
            prepare_existing: {
                let bridge = bridge.clone();
                Arc::new(move |instance| {
                    let bridge = bridge.clone();
                    let params = json!({ "instanceId": instance });
                    Box::pin(async move {
                        let launch = bridge
                            .request("codex.prepareExistingLaunch", params)
                            .await?;
                        serde_json::from_value(launch).map_err(|_| {
                            tern_server_provider::AdapterError::Failed(bridge::RpcError::new(
                                bridge::RpcError::FAILED,
                                "Codex returned an invalid launch configuration.",
                            ))
                        })
                    })
                })
            },
            resolve_attachment: Arc::new(move |attachment| {
                super::assets::names::resolve(&attachments_dir, attachment)
            }),
            prepare_managed,
            release_managed,
            publish_account: Arc::new(move |instance, patch| {
                if let Some(providers) = providers.upgrade() {
                    providers.update_codex_account(instance, patch);
                }
            }),
        },
        sink,
    );
    own.providers.attach_codex(&adapter);
    routes(bridge_adapter, acp, claude, adapter)
}

/// The bridge supplies the fallback for drivers without their own Rust adapter.
fn routes(
    bridge_adapter: Arc<dyn ProviderAdapter>,
    acp: Arc<dyn ProviderAdapter>,
    claude: Arc<dyn ProviderAdapter>,
    codex: Arc<dyn ProviderAdapter>,
) -> Registry {
    let registry = BUILT_IN_DRIVERS
        .into_iter()
        .fold(Registry::new(bridge_adapter.clone()), |registry, driver| {
            registry.route(driver, bridge_adapter.clone())
        });
    ACP_ROWS
        .into_iter()
        .fold(registry, |registry, row| registry.route(row, acp.clone()))
        .route(tern_server_claude::adapter::instance::DRIVER, claude)
        .route("codex", codex)
}

/// What the Rust ACP adapter runs: the generic path of `acpRegistry` and Antigravity.
const ACP_DRIVERS: Drivers = Drivers {
    acp_registry: true,
    antigravity: true,
};

/// The registry rows the ACP adapter takes.
const ACP_ROWS: [&str; 2] = ["acpRegistry", "antigravity"];

fn acp_host(own: &Arc<Own>, command: &bridge::Command, bridge: &Arc<bridge::Bridge>) -> AcpHost {
    let settings = Arc::downgrade(&own.settings);
    let attachments_dir = own.assets.attachments_dir().to_owned();
    AcpHost {
        instance: Arc::new(move |instance_id| {
            let settings = settings.upgrade()?;
            let current = settings.for_bridge(&settings.current());
            current["providerInstances"]
                .get(instance_id)
                .filter(|entry| !entry.is_null())
                .cloned()
        }),
        environment: bridge_environment(command),
        // Agents reach the thread's MCP server through `tern-server acp-mcp-bridge`.
        invocation: SelfInvocation {
            command: own.server_program().display().to_string(),
            entrypoint: None,
        },
        mcp: Arc::new(ThreadMcp {
            mcp: Arc::downgrade(&own.turns.mcp),
        }),
        resolve_attachment_path: Arc::new(move |attachment: &Value| {
            super::assets::names::resolve(&attachments_dir, attachment)
        }),
        attachments_dir: own.assets.attachments_dir().into(),
        server_version: crate::store::baseline::SERVER_VERSION.to_owned(),
        antigravity: Arc::new(RegistryAntigravity::new(
            Arc::new(BridgeRegistry(bridge.clone())),
            own.antigravity_leases.clone(),
            {
                let providers = Arc::downgrade(&own.providers);
                Arc::new(move || {
                    providers
                        .upgrade()
                        .map_or(Value::Null, |providers| providers.current())
                })
            },
        )),
    }
}

/// What the Claude adapter is lent: its SDK runs in the bridge's program, as its own
/// `claude-adapter` process.
fn claude_host(
    own: &Arc<Own>,
    command: &bridge::Command,
    bridge: &Arc<bridge::Bridge>,
) -> Arc<dyn ClaudeHost> {
    Arc::new(OwnClaude {
        bridge: bridge.clone(),
        catalogs: Arc::default(),
        settings: Arc::downgrade(&own.settings),
        providers: Arc::downgrade(&own.providers),
        mcp: Arc::new(ThreadMcp {
            mcp: Arc::downgrade(&own.turns.mcp),
        }),
        environment: bridge_environment(command),
        sdk: Arc::new(NodePipe::spawn(command.clone().arg("claude-adapter"))),
        attachments_dir: own.assets.attachments_dir().into(),
    })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// [`ClaudeHost`] on the server's state.
struct OwnClaude {
    /// The bridge, whose provider registry keeps the model catalog and the usage limits until
    /// step 18o.
    bridge: Arc<bridge::Bridge>,
    /// Each instance's catalog as last read from the bridge.
    catalogs: Arc<Mutex<HashMap<String, ModelCatalog>>>,
    settings: Weak<super::Settings>,
    providers: Weak<super::providers::Providers>,
    mcp: Arc<ThreadMcp>,
    environment: HashMap<String, String>,
    sdk: Arc<NodePipe>,
    attachments_dir: PathBuf,
}

impl ClaudeHost for OwnClaude {
    fn instance(&self, instance_id: &str) -> Option<Value> {
        let settings = self.settings.upgrade()?;
        let current = settings.for_bridge(&settings.current());
        current["providerInstances"]
            .get(instance_id)
            .filter(|entry| !entry.is_null())
            .cloned()
    }

    fn environment(&self) -> HashMap<String, String> {
        self.environment.clone()
    }

    fn sdk(&self) -> Arc<dyn ClaudeSdk> {
        self.sdk.clone()
    }

    fn mcp(&self) -> Arc<dyn McpSessions> {
        self.mcp.clone()
    }

    /// The catalog last read from the bridge, else the models the provider snapshot lists for
    /// the instance, which say nothing of how Claude Code runs them.
    fn model_catalog(&self, instance_id: &str) -> ModelCatalog {
        if let Some(catalog) = lock(&self.catalogs).get(instance_id) {
            return catalog.clone();
        }
        let providers = self
            .providers
            .upgrade()
            .map_or(Value::Null, |providers| providers.current());
        snapshot_catalog(&providers, instance_id)
    }

    fn reload_model_catalog(&self, instance_id: &str) -> BoxFuture<'static, ()> {
        let bridge = self.bridge.clone();
        let catalogs = self.catalogs.clone();
        let instance_id = instance_id.to_owned();
        let custom_models = self.instance(&instance_id).map_or(Value::Null, |instance| {
            instance["config"]["customModels"].clone()
        });
        Box::pin(async move {
            let params = json!({ "instanceId": instance_id, "customModels": custom_models });
            let catalog = match bridge.request("claude.modelCatalog", params).await {
                Ok(answer) => serde_json::from_value::<ModelCatalog>(answer)
                    .map_err(|error| format!("an odd catalog ({error})")),
                Err(error) => Err(error.to_string()),
            };
            match catalog {
                Ok(catalog) => {
                    lock(&catalogs).insert(instance_id, catalog);
                }
                Err(error) => tracing::warn!(
                    instance_id,
                    error,
                    "the provider bridge did not give Claude's model catalog; the last one stays"
                ),
            }
        })
    }

    fn usage_limits(&self, instance_id: &str, report: Value) {
        let bridge = self.bridge.clone();
        let params = json!({ "instanceId": instance_id, "update": report });
        tokio::spawn(async move {
            if let Some(client) = bridge.running().await {
                let _ = client.notify("claude.usageLimits", params);
            }
        });
    }

    fn attachments_dir(&self) -> PathBuf {
        self.attachments_dir.clone()
    }

    fn resolve_attachment_path(&self, attachment: &Value) -> Option<String> {
        super::assets::names::resolve(&self.attachments_dir.to_string_lossy(), attachment)
    }

    fn skills(&self, instance_id: &str, cwd: Option<&str>) -> Vec<Value> {
        let providers = self
            .providers
            .upgrade()
            .map_or(Value::Null, |providers| providers.current());
        snapshot_skills(&providers, instance_id, cwd)
    }

    fn idle_compaction(&self, instance_id: &str) -> String {
        let current = self
            .settings
            .upgrade()
            .map_or(Value::Null, |settings| settings.current());
        idle_compaction(&current, instance_id)
    }
}

/// The skills an instance's snapshot lists for `cwd`: its workspace snapshot for the folder,
/// else the machine's.
fn snapshot_skills(providers: &Value, instance_id: &str, cwd: Option<&str>) -> Vec<Value> {
    let Some(provider) = providers
        .as_array()
        .into_iter()
        .flatten()
        .find(|provider| provider["instanceId"] == instance_id)
    else {
        return Vec::new();
    };
    let workspace = cwd.and_then(|cwd| {
        provider["workspaceSnapshots"]
            .as_array()?
            .iter()
            .find(|snapshot| snapshot["cwd"] == cwd)
    });
    workspace
        .unwrap_or(provider)
        .get("skills")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// `resolveIdleCompaction`: the instance's own mode, unless it keeps the default, and then the
/// server's (`globalIdleCompaction`, which the store reads from either field).
fn idle_compaction(settings: &Value, instance_id: &str) -> String {
    let own = settings["providerInstances"][instance_id]["config"]["idleCompaction"]
        .as_str()
        .filter(|mode| *mode != "default");
    let global = settings["idleCompaction"].as_str().or_else(|| {
        settings["compactIdleThreads"].as_str().or(Some(
            if settings["compactIdleThreads"] == true {
                "beforeCacheExpires"
            } else {
                "onReturn"
            },
        ))
    });
    own.or(global).unwrap_or("onReturn").to_owned()
}

/// The catalog of the models `providers` (`ServerProvider[]`) lists for `instance_id`.
fn snapshot_catalog(providers: &Value, instance_id: &str) -> ModelCatalog {
    let models = providers
        .as_array()
        .into_iter()
        .flatten()
        .find(|provider| provider["instanceId"] == instance_id)
        .and_then(|provider| provider["models"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|model| serde_json::from_value::<CatalogModelInfo>(model.clone()).ok())
        .map(|model| CatalogModel {
            model,
            ..CatalogModel::default()
        })
        .collect();
    ModelCatalog { models }
}

/// The environment the bridge runs with, which the agents it starts inherit: tern-server's with
/// what the login shell sets, as the bridge reads it again at its start (`fixPath`), so the
/// user's own agy in `/opt/homebrew/bin` is found when tern starts from Finder.
pub(super) fn bridge_environment(command: &bridge::Command) -> HashMap<String, String> {
    let mut environment: HashMap<String, String> = if command.clear_env {
        HashMap::new()
    } else {
        super::login_shell::process_environment()
    };
    for (key, value) in &command.env {
        environment.insert(
            key.to_string_lossy().into_owned(),
            value.to_string_lossy().into_owned(),
        );
    }
    environment
}

/// The threads' MCP sessions, as `Mcp::prepare` left them.
struct ThreadMcp {
    mcp: Weak<super::mcp::Mcp>,
}

impl McpSessions for ThreadMcp {
    fn read(&self, thread_id: &str) -> Option<McpSessionConfig> {
        let session = self.mcp.upgrade()?.session(thread_id)?;
        Some(McpSessionConfig {
            thread_id: session.thread_id,
            endpoint: session.endpoint,
            authorization_header: session.authorization_header,
            capabilities: session.capabilities,
        })
    }
}

#[cfg(test)]
mod tests {
    use tern_server_provider::adapter::{Answer, SessionRuntime};

    use super::*;

    struct Named(&'static str);

    impl ProviderAdapter for Named {
        fn name(&self) -> &'static str {
            self.0
        }
        fn capabilities(&self, _: &str) -> Answer {
            Box::pin(async { Ok(Value::Null) })
        }
        fn plan_selection_transition(&self, _: &str, _: Value) -> Answer {
            Box::pin(async { Ok(Value::Null) })
        }
        fn try_handle_prompt_command(&self, _: Value) -> Answer {
            Box::pin(async { Ok(Value::Null) })
        }
        fn open_session(&self, _: &str, _: Value) -> Answer<Arc<dyn SessionRuntime>> {
            Box::pin(async { Err(tern_server_provider::AdapterError::Closed) })
        }
    }

    #[test]
    fn routes_the_native_adapters_by_default() {
        let registry = routes(
            Arc::new(Named("bridge")),
            Arc::new(Named("acp")),
            Arc::new(Named("claude")),
            Arc::new(Named("codex")),
        );
        let row = |driver| registry.adapter(Some(driver)).name();
        assert_eq!(row("acpRegistry"), "acp");
        assert_eq!(row("antigravity"), "acp");
        assert_eq!(row("claudeAgent"), "claude");
        assert_eq!(row("codex"), "codex");
        assert_eq!(row("cursor"), "bridge");
    }

    #[test]
    fn claudes_catalog_lists_the_snapshots_models_for_its_instance() {
        let providers = serde_json::json!([
            { "instanceId": "codex", "models": [{ "slug": "gpt-5" }] },
            { "instanceId": "claudeAgent", "models": [
                { "slug": "claude-opus-5-5", "name": "Opus 5.5", "capabilities": { "optionDescriptors": [] } },
                { "slug": "my-model", "isCustom": true },
                { "name": "no slug" },
            ] },
        ]);
        let catalog = snapshot_catalog(&providers, "claudeAgent");
        let slugs: Vec<&str> = catalog
            .models
            .iter()
            .map(|model| model.model.slug.as_str())
            .collect();
        assert_eq!(slugs, ["claude-opus-5-5", "my-model"]);
        assert!(snapshot_catalog(&providers, "missing").models.is_empty());
    }

    #[test]
    fn claudes_idle_compaction_is_the_instances_own_unless_it_keeps_the_default() {
        let settings = serde_json::json!({
            "idleCompaction": "beforeCacheExpires",
            "providerInstances": {
                "claudeAgent": { "config": { "idleCompaction": "off" } },
                "work": { "config": { "idleCompaction": "default" } },
            },
        });
        assert_eq!(idle_compaction(&settings, "claudeAgent"), "off");
        assert_eq!(idle_compaction(&settings, "work"), "beforeCacheExpires");
        assert_eq!(idle_compaction(&settings, "missing"), "beforeCacheExpires");
        // A file from before the mode kept a switch.
        let legacy = serde_json::json!({ "compactIdleThreads": true });
        assert_eq!(
            idle_compaction(&legacy, "claudeAgent"),
            "beforeCacheExpires"
        );
        assert_eq!(
            idle_compaction(&serde_json::Value::Null, "claudeAgent"),
            "onReturn"
        );
    }
}
