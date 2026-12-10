//! Routes ACP, Antigravity, Claude and Codex to their Rust adapters and the remaining drivers
//! to the bridge. The adapters ask the provider registry (`providers`) for what it keeps: Claude's
//! model catalog and usage, Codex's launches and account, Antigravity's managed spawns.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use serde_json::Value;
use tern_server_acp::adapter::{AcpAdapter, AcpHost, Drivers, SelfInvocation};
use tern_server_claude::adapter::{ClaudeAdapter, ClaudeHost};
use tern_server_claude::model::ModelCatalog;
use tern_server_claude::model::catalog::{CatalogModel, CatalogModelInfo};
use tern_server_claude::pipe::ClaudeSdk;
use tern_server_claude::usage::limits::ScopedLimitNames;
use tern_server_codex::{CodexAdapter, CodexHost};
use tern_server_provider::mcp_sessions::{McpSessionConfig, McpSessions};
use tern_server_provider::registry::BUILT_IN_DRIVERS;
use tern_server_provider::{EventSink, ProviderAdapter, Registry};
use tern_server_providers::drivers::claude::ClaudeInstance;
use tern_server_providers::drivers::codex::adapter_hooks;

use super::providers::Started;
use super::{Own, bridge};

/// The adapters for the bridge started with `command`, whose adapter is `bridge_adapter`, on the
/// provider registry `started`.
pub(super) fn registry(
    own: &Arc<Own>,
    command: &bridge::Command,
    started: &Started,
    bridge_adapter: Arc<dyn ProviderAdapter>,
    sink: EventSink,
) -> Registry {
    // The ACP adapter hands the `acpRegistry` instances it does not run (registry agents and the
    // agents upstream gives a flavor) to the bridge's until step 18p.
    let acp: Arc<dyn ProviderAdapter> = AcpAdapter::new(
        acp_host(own, command, started),
        bridge_adapter.clone(),
        sink.clone(),
        ACP_DRIVERS,
    );
    // Claude's adapter hands an instance set to stay on the bridge's adapter
    // (`config.adapter: "bridge"`) to it, until a real run holds.
    let claude: Arc<dyn ProviderAdapter> = ClaudeAdapter::new(
        claude_host(own, command, started),
        bridge_adapter.clone(),
        sink.clone(),
    );
    let settings = Arc::downgrade(&own.settings);
    let attachments_dir = own.assets.attachments_dir().to_owned();
    let hooks = adapter_hooks(Arc::downgrade(&started.registry));
    let adapter = CodexAdapter::new(
        CodexHost {
            instance: Arc::new(move |instance| {
                let settings = settings.upgrade()?;
                settings.for_bridge(&settings.current())["providerInstances"]
                    .get(instance)
                    .cloned()
            }),
            environment: bridge_environment(command),
            version: crate::store::baseline::SERVER_VERSION.to_owned(),
            prepare_existing: hooks.prepare_existing,
            resolve_attachment: Arc::new(move |attachment| {
                super::assets::names::resolve(&attachments_dir, attachment)
            }),
            prepare_managed: hooks.prepare_managed,
            release_managed: hooks.release_managed,
            publish_account: hooks.publish_account,
        },
        sink,
    );
    adapter.refuse_incompatible(started.codex.refusal());
    // A managed instance's sign-in change stops its app-servers, which ran on the old sign-in.
    let stopping = Arc::downgrade(&adapter);
    started
        .codex
        .stop_managed_processes_with(Arc::new(move |instance| {
            let adapter = stopping.upgrade();
            Box::pin(async move {
                if let Some(adapter) = adapter {
                    adapter.stop_managed_instance(&instance).await;
                }
            })
        }));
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

fn acp_host(own: &Arc<Own>, command: &bridge::Command, started: &Started) -> AcpHost {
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
        antigravity: started.antigravity.sessions(),
    }
}

/// What the Claude adapter is lent: its SDK runs in the bridge's program, as its own
/// `claude-adapter` process, which the registry's Claude checks share.
fn claude_host(
    own: &Arc<Own>,
    command: &bridge::Command,
    started: &Started,
) -> Arc<dyn ClaudeHost> {
    Arc::new(OwnClaude {
        registry: Arc::downgrade(&started.registry),
        settings: Arc::downgrade(&own.settings),
        mcp: Arc::new(ThreadMcp {
            mcp: Arc::downgrade(&own.turns.mcp),
        }),
        environment: bridge_environment(command),
        sdk: started.claude.clone(),
        attachments_dir: own.assets.attachments_dir().into(),
    })
}

/// [`ClaudeHost`] on the server's state and the provider registry.
struct OwnClaude {
    registry: Weak<tern_server_providers::Registry>,
    settings: Weak<super::Settings>,
    mcp: Arc<ThreadMcp>,
    environment: HashMap<String, String>,
    sdk: Arc<dyn ClaudeSdk>,
    attachments_dir: PathBuf,
}

impl OwnClaude {
    /// `read` of the live Claude instance `instance_id`.
    fn claude<T>(&self, instance_id: &str, read: impl FnOnce(&ClaudeInstance) -> T) -> Option<T> {
        let instance = self.registry.upgrade()?.instance(instance_id)?;
        instance.as_any().downcast_ref::<ClaudeInstance>().map(read)
    }

    /// The providers the registry lists now.
    fn providers(&self) -> Value {
        self.registry
            .upgrade()
            .map_or(Value::Null, |registry| registry.current())
    }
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

    /// The instance's catalog, from the manifest now and its custom models; for an instance the
    /// registry does not run, the models its row lists.
    fn model_catalog(&self, instance_id: &str) -> ModelCatalog {
        self.claude(instance_id, ClaudeInstance::model_catalog)
            .unwrap_or_else(|| snapshot_catalog(&self.providers(), instance_id))
    }

    fn usage_limits(&self, instance_id: &str, report: Value) {
        self.claude(instance_id, |claude| claude.apply_usage_limits(&report));
    }

    fn scoped_limit_names(&self, instance_id: &str) -> ScopedLimitNames {
        self.claude(instance_id, ClaudeInstance::scoped_limit_names)
            .unwrap_or_default()
    }

    fn attachments_dir(&self) -> PathBuf {
        self.attachments_dir.clone()
    }

    fn resolve_attachment_path(&self, attachment: &Value) -> Option<String> {
        super::assets::names::resolve(&self.attachments_dir.to_string_lossy(), attachment)
    }

    fn skills(&self, instance_id: &str, cwd: Option<&str>) -> Vec<Value> {
        snapshot_skills(&self.providers(), instance_id, cwd)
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
