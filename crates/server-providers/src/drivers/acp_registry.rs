//! The `acpRegistry` driver, as far as tern runs it: a local ACP agent at an absolute path to a
//! plain ACP command, such as the dev Replay agent the harnesses configure. Its status is the
//! command's, read without starting it; agents from the ACP registry and commands upstream
//! gives an adapter of its own are listed as unavailable.

use std::any::Any;
use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_acp::adapter::runs_local_agent;

use crate::driver::{CreateInput, Driver, Instance, Metadata};
use crate::snapshot::{Check, ManagedSnapshot};

pub const DRIVER: &str = "acpRegistry";

/// What an entry tern does not run says.
pub const REGISTRY_AGENT: &str = "tern runs only local ACP agents.";
pub const UNSUPPORTED_COMMAND: &str =
    "tern runs a local ACP agent only from an absolute path to a plain ACP command.";

pub struct AcpRegistryDriver;

impl Driver for AcpRegistryDriver {
    fn kind(&self) -> &'static str {
        DRIVER
    }

    fn metadata(&self) -> Metadata {
        Metadata {
            display_name: "ACP Registry",
            snapshot_omits_display_name: true,
            has_default_instance: false,
            enabled_by_default: true,
        }
    }

    fn blocked(&self, entry: &Value) -> Option<String> {
        if entry["config"]["source"] != "local" {
            return Some(REGISTRY_AGENT.into());
        }
        (!runs_local_agent(entry)).then(|| UNSUPPORTED_COMMAND.into())
    }

    fn create(&self, input: CreateInput) -> BoxFuture<'static, Result<Arc<dyn Instance>, String>> {
        let check = Arc::new(LocalCheck {
            id: input.instance_id.clone(),
            display_name: input.display_name.clone(),
            accent_color: input.accent_color.clone(),
            enabled: input.enabled,
            command: input.config["commandPath"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            models: models(&input.config["customModels"]),
        });
        let snapshot = ManagedSnapshot::new(&input.instance_id, check, input.host);
        Box::pin(async move { Ok(Arc::new(LocalAgent { snapshot }) as Arc<dyn Instance>) })
    }
}

/// The agent's own `Default` model, which it picks, then the instance's custom models
/// (`providerModelsFromSettings`).
fn models(custom: &Value) -> Vec<Value> {
    let empty = json!({ "optionDescriptors": [] });
    let mut models = vec![json!({
        "slug": "default", "name": "Default", "isCustom": false, "isDefault": true,
        "capabilities": empty,
    })];
    for entry in custom.as_array().into_iter().flatten() {
        let (slug, name) = match entry {
            Value::String(slug) => (slug.as_str(), None),
            Value::Object(record) => (
                record
                    .get("slug")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                record.get("name").and_then(Value::as_str),
            ),
            _ => continue,
        };
        let slug = slug.trim();
        if slug.is_empty() {
            continue;
        }
        let name = name.map(str::trim).filter(|name| !name.is_empty());
        if let Some(known) = models.iter_mut().find(|model| model["slug"] == slug) {
            if let Some(name) = name {
                known["name"] = json!(name);
            }
            continue;
        }
        models.push(json!({
            "slug": slug, "name": name.unwrap_or(slug), "isCustom": true, "capabilities": empty,
        }));
    }
    models
}

struct LocalCheck {
    id: String,
    display_name: Option<String>,
    accent_color: Option<String>,
    enabled: bool,
    command: String,
    models: Vec<Value>,
}

impl LocalCheck {
    fn snapshot(&self) -> Value {
        let installed = Path::new(&self.command).is_file();
        let mut snapshot = json!({
            "instanceId": self.id, "driver": DRIVER,
            "continuation": { "groupKey": format!("{DRIVER}:instance:{}", self.id) },
            "enabled": self.enabled, "installed": installed, "version": null,
            "status": match (self.enabled, installed) {
                (false, _) => "disabled",
                (true, true) => "ready",
                (true, false) => "error",
            },
            "auth": { "status": "unknown", "canLogout": false },
            "checkedAt": tern_server_wire::time::iso(jiff::Timestamp::now().as_millisecond()),
            "setup": { "canInstall": false, "canAuthenticate": false },
            "models": self.models, "slashCommands": [], "skills": [],
        });
        if let Some(name) = &self.display_name {
            snapshot["displayName"] = json!(name);
        }
        if let Some(color) = &self.accent_color {
            snapshot["accentColor"] = json!(color);
        }
        if !installed {
            snapshot["message"] = json!("The local ACP agent's command is missing.");
        }
        snapshot
    }
}

impl Check for LocalCheck {
    fn initial(&self) -> Value {
        self.snapshot()
    }

    fn check(&self, _defer_failure: bool) -> BoxFuture<'static, Value> {
        let snapshot = self.snapshot();
        Box::pin(async move { snapshot })
    }
}

struct LocalAgent {
    snapshot: Arc<ManagedSnapshot>,
}

impl Instance for LocalAgent {
    fn snapshot(&self) -> &Arc<ManagedSnapshot> {
        &self.snapshot
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_local_agent_at_a_plain_absolute_command_runs() {
        let driver = AcpRegistryDriver;
        let local = |command: &str| json!({ "driver": DRIVER, "config": { "source": "local", "commandPath": command } });
        assert_eq!(driver.blocked(&local("/bin/sh")), None);
        let registry =
            json!({ "driver": DRIVER, "config": { "source": "registry", "agentId": "x" } });
        assert_eq!(driver.blocked(&registry).as_deref(), Some(REGISTRY_AGENT));
        for refused in ["sh", "/no/such/agent"] {
            assert_eq!(
                driver.blocked(&local(refused)).as_deref(),
                Some(UNSUPPORTED_COMMAND),
                "{refused}"
            );
        }
    }

    #[test]
    fn custom_models_follow_the_agents_default_and_rename_it() {
        let listed =
            models(&json!([" scenario ", { "slug": "default", "name": "Replay" }, "", "scenario"]));
        let slugs: Vec<_> = listed.iter().map(|model| model["slug"].clone()).collect();
        assert_eq!(slugs, [json!("default"), json!("scenario")]);
        assert_eq!(listed[0]["name"], "Replay");
        assert_eq!(listed[1]["isCustom"], true);
    }
}
