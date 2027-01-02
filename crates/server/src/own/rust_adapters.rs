//! Routes ACP, Antigravity, Claude and Codex to their Rust adapters; an instance of any other
//! driver is refused (`tern_server_provider::registry::Unsupported`). The adapters ask the
//! provider registry (`providers`) for what it keeps: Claude's model catalog and usage, Codex's
//! launches and account, Antigravity's managed spawns.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use serde_json::Value;
use tern_server_acp_adapter::{AcpAdapter, AcpHost, SelfInvocation};
use tern_server_acp_antigravity::driver::AntigravityFlavorDriver;
use tern_server_claude::adapter::{ClaudeAdapter, ClaudeHost};
use tern_server_claude::homes::Homes;
use tern_server_claude::model::ModelCatalog;
use tern_server_claude::model::catalog::{CatalogModel, CatalogModelInfo};
use tern_server_claude::pipe::ClaudeSdk;
use tern_server_claude::usage::limits::ScopedLimitNames;
use tern_server_codex::{CodexAdapter, CodexHost};
use tern_server_provider::instance_environment::HostEnvironment;
use tern_server_provider::mcp_sessions::{McpSessionConfig, McpSessions};
use tern_server_provider::{EventSink, ProviderAdapter, Registry};
use tern_server_provider::{custom_hooks, custom_skills};
use tern_server_providers::drivers::claude::ClaudeInstance;
use tern_server_providers::drivers::codex::adapter_hooks;
use tern_server_store::settings::limits::{self, Number};

use super::providers::Started;
use super::{Own, bridge};

/// The adapters, on the provider registry `started`, whose agents start in `environment`.
pub(super) fn registry(
    own: &Arc<Own>,
    environment: &HostEnvironment,
    started: &Started,
    sink: EventSink,
) -> Registry {
    let acp: Arc<dyn ProviderAdapter> =
        AcpAdapter::new(acp_host(own, environment, started), sink.clone());
    let claude: Arc<dyn ProviderAdapter> =
        ClaudeAdapter::new(claude_host(own, environment, started), sink.clone());
    let settings = Arc::downgrade(&own.settings);
    let attachments_dir = own.assets.attachments_dir().to_owned();
    let hooks = adapter_hooks(Arc::downgrade(&started.registry));
    let defaults = started.registry.default_instances();
    let adapter = CodexAdapter::new(
        CodexHost {
            instance: Arc::new(move |instance| {
                let settings = settings.upgrade()?;
                instance_entry(
                    &settings.for_bridge(&settings.current()),
                    &defaults,
                    instance,
                )
            }),
            environment: environment.clone(),
            version: crate::store::baseline::SERVER_VERSION.to_owned(),
            prepare_existing: hooks.prepare_existing,
            resolve_attachment: Arc::new(move |attachment| {
                super::assets::names::resolve(&attachments_dir, attachment)
            }),
            prepare_managed: hooks.prepare_managed,
            release_managed: hooks.release_managed,
            publish_account: hooks.publish_account,
            skill_roots: custom_skills::extra_roots(&own.state_dir()),
            hooks_root: Some(custom_hooks::root(&own.state_dir())),
        },
        sink,
    );
    adapter.enable_shadow(own.base_dir().to_owned(), Arc::downgrade(&own.settings));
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
    routes(acp, claude, adapter)
}

/// The rows of the drivers tern runs.
fn routes(
    acp: Arc<dyn ProviderAdapter>,
    claude: Arc<dyn ProviderAdapter>,
    codex: Arc<dyn ProviderAdapter>,
) -> Registry {
    ACP_ROWS
        .into_iter()
        .fold(Registry::new(), |registry, row| {
            registry.route(row, acp.clone())
        })
        .route(tern_server_claude::adapter::instance::DRIVER, claude)
        .route("codex", codex)
}

/// The registry rows the ACP adapter takes.
const ACP_ROWS: [&str; 2] = ["acpRegistry", "antigravity"];

/// The settings entry of `instance_id` in `settings`, or, for the default instance of a driver in
/// `defaults` that the settings leave out, the entry the provider registry runs it on: its driver
/// and no config (`config::instances`). Without it a server whose settings never saved an
/// instance could not start a turn on the instance the registry checks and lists.
fn instance_entry(settings: &Value, defaults: &[&str], instance_id: &str) -> Option<Value> {
    settings["providerInstances"]
        .get(instance_id)
        .filter(|entry| entry.is_object())
        .cloned()
        .or_else(|| {
            defaults
                .contains(&instance_id)
                .then(|| serde_json::json!({ "driver": instance_id }))
        })
}

/// The minutes `number` has in the settings now. Its default once the server closes, when nothing
/// goes by it any more.
fn minutes(settings: &Weak<super::Settings>, number: &Number) -> Duration {
    let settings = settings.upgrade().map(|settings| settings.current());
    number.minutes(&settings.unwrap_or_default())
}

fn acp_host(own: &Arc<Own>, environment: &HostEnvironment, started: &Started) -> AcpHost {
    let (notice, silence) = (Arc::downgrade(&own.settings), Arc::downgrade(&own.settings));
    let settings = Arc::downgrade(&own.settings);
    let attachments_dir = own.assets.attachments_dir().to_owned();
    let defaults = started.registry.default_instances();
    let registry = Arc::downgrade(&started.registry);
    AcpHost {
        instance: Arc::new(move |instance_id| {
            let settings = settings.upgrade()?;
            let current = settings.for_bridge(&settings.current());
            let mut entry = instance_entry(&current, &defaults, instance_id)?;
            settings.apply_provider_defaults(&mut entry);
            Some(entry)
        }),
        models: Arc::new(move |instance_id| {
            registry.upgrade().map_or_else(Vec::new, |registry| {
                listed_models(&registry.current(), instance_id)
            })
        }),
        environment: environment.clone(),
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
        silence_notice: Arc::new(move || minutes(&notice, &limits::SILENCE_NOTICE)),
        drivers: vec![Arc::new(AntigravityFlavorDriver {
            host: started.antigravity.sessions(),
            attachments_dir: own.assets.attachments_dir().into(),
            server_version: crate::store::baseline::SERVER_VERSION.to_owned(),
            custom_skills_root: Some(custom_skills::root(&own.state_dir())),
            custom_hooks_root: Some(custom_hooks::root(&own.state_dir())),
            silence_limit: Arc::new(move || minutes(&silence, &limits::ANTIGRAVITY_SILENCE)),
        })],
    }
}

/// What the Claude adapter is lent: its SDK runs in the Node program's `claude-adapter`
/// process, which the registry's Claude checks share.
fn claude_host(
    own: &Arc<Own>,
    environment: &HostEnvironment,
    started: &Started,
) -> Arc<dyn ClaudeHost> {
    Arc::new(OwnClaude {
        registry: Arc::downgrade(&started.registry),
        settings: Arc::downgrade(&own.settings),
        defaults: started.registry.default_instances(),
        mcp: Arc::new(ThreadMcp {
            mcp: Arc::downgrade(&own.turns.mcp),
        }),
        environment: environment.clone(),
        sdk: started.claude.clone(),
        homes: started.claude_homes.clone(),
        attachments_dir: own.assets.attachments_dir().into(),
        custom_skills_root: custom_skills::root(&own.state_dir()),
        custom_hooks_root: custom_hooks::root(&own.state_dir()),
    })
}

/// [`ClaudeHost`] on the server's state and the provider registry.
struct OwnClaude {
    registry: Weak<tern_server_providers::Registry>,
    settings: Weak<super::Settings>,
    /// The drivers whose default instance the registry runs though the settings leave it out.
    defaults: Vec<&'static str>,
    mcp: Arc<ThreadMcp>,
    environment: HostEnvironment,
    sdk: Arc<dyn ClaudeSdk>,
    homes: Arc<Homes>,
    attachments_dir: PathBuf,
    custom_skills_root: PathBuf,
    custom_hooks_root: PathBuf,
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
        instance_entry(
            &settings.for_bridge(&settings.current()),
            &self.defaults,
            instance_id,
        )
    }

    fn environment(&self) -> HashMap<String, String> {
        (self.environment)()
    }

    fn sdk(&self) -> Arc<dyn ClaudeSdk> {
        self.sdk.clone()
    }

    fn homes(&self) -> Arc<Homes> {
        self.homes.clone()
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

    fn custom_skills_root(&self) -> Option<PathBuf> {
        Some(self.custom_skills_root.clone())
    }

    fn custom_hooks_root(&self) -> Option<PathBuf> {
        Some(self.custom_hooks_root.clone())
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

    fn retry_budget(&self) -> Duration {
        minutes(&self.settings, &limits::CLAUDE_RETRY)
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

/// The ids of the models `providers` (`ServerProvider[]`) lists for `instance_id`.
fn listed_models(providers: &Value, instance_id: &str) -> Vec<String> {
    snapshot_catalog(providers, instance_id)
        .models
        .into_iter()
        .map(|model| model.model.slug)
        .collect()
}

/// The environment agents start in: tern-server's with what the login shell sets (`fixPath`),
/// so the user's own agy in `/opt/homebrew/bin` is found when tern starts from Finder, and with
/// what the Node program's `command` sets over it, as a test's scratch `HOME`.
pub(super) fn agent_environment(command: bridge::Command) -> HostEnvironment {
    Arc::new(move || {
        let mut environment = if command.clear_env {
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
    })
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
            Arc::new(Named("acp")),
            Arc::new(Named("claude")),
            Arc::new(Named("codex")),
        );
        let row = |driver| registry.adapter(Some(driver)).name();
        assert_eq!(row("acpRegistry"), "acp");
        assert_eq!(row("antigravity"), "acp");
        assert_eq!(row("claudeAgent"), "claude");
        assert_eq!(row("codex"), "codex");
        assert_eq!(row("cursor"), tern_server_provider::registry::UNSUPPORTED);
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
    fn an_instance_the_settings_leave_out_runs_as_its_drivers_default() {
        let defaults = ["codex", "claudeAgent", "antigravity"];
        let environment = HashMap::from([("HOME".to_owned(), "/home/user".to_owned())]);
        let empty = serde_json::json!({});
        let entry =
            instance_entry(&empty, &defaults, "claudeAgent").expect("the default Claude instance");
        assert!(
            tern_server_claude::adapter::instance::resolve("claudeAgent", &entry, &environment)
                .is_some()
        );
        // Only a driver's own default instance, not any id or a driver without one.
        assert_eq!(instance_entry(&empty, &defaults, "work"), None);
        assert_eq!(instance_entry(&empty, &defaults, "acpRegistry"), None);
        // An instance the settings list keeps its own entry.
        let saved = serde_json::json!({ "providerInstances": {
            "claudeAgent": { "driver": "claudeAgent", "config": { "binaryPath": "/bin/claude" } },
        } });
        assert_eq!(
            instance_entry(&saved, &defaults, "claudeAgent").unwrap()["config"]["binaryPath"],
            "/bin/claude"
        );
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
