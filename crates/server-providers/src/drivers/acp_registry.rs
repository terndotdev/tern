//! The `acpRegistry` driver, as far as tern runs it: a local ACP agent at an absolute path to a
//! plain ACP command, such as the dev Replay agent the harnesses configure. Until its first
//! check its status is the command's, read without starting it; a check starts the agent and
//! lists what its test session advertises (`tern_server_acp::probe`). Agents from the ACP
//! registry and commands upstream gives an adapter of its own are listed as unavailable.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_acp::adapter::runs_local_agent;
use tern_server_acp::probe::{AuthMethod, Configuration, ProbeFailure, Probed, probe_local_agent};

use super::claude::models::{CustomModel, custom_models};
use crate::driver::{CreateInput, Driver, Host, Instance, Metadata};
use crate::snapshot::{Check, ManagedSnapshot};

pub const DRIVER: &str = "acpRegistry";

/// What an entry tern does not run says.
pub const REGISTRY_AGENT: &str = "tern runs only local ACP agents.";
pub const UNSUPPORTED_COMMAND: &str =
    "tern runs a local ACP agent only from an absolute path to a plain ACP command.";

/// The driver. Its checks open their test session in `cwd`, the server's folder.
pub struct AcpRegistryDriver {
    pub cwd: PathBuf,
}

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
            auth_method_id: input.config["authMethodId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            custom_models: custom_models(&input.config["customModels"]),
            entry: json!({
                "driver": DRIVER, "config": input.config, "environment": input.environment,
            }),
            host: input.host.clone(),
            cwd: self.cwd.clone(),
        });
        let snapshot = ManagedSnapshot::new(&input.instance_id, check, input.host);
        Box::pin(async move { Ok(Arc::new(LocalAgent { snapshot }) as Arc<dyn Instance>) })
    }
}

/// `modelsFromDiscovery`: the agent's models, or its own `Default` when it lists none, then the
/// instance's custom models (`providerModelsFromSettings`). The session's current model has
/// every option the session showed; the others have the ones all models share, with the
/// reasoning levels their `_meta` names.
fn models(discovery: Option<&Configuration>, custom: &[CustomModel]) -> Vec<Value> {
    let options = discovery
        .map(|discovery| discovery.options.as_slice())
        .unwrap_or_default();
    let capabilities = json!({ "optionDescriptors": options });
    let built_in: Vec<Value> = match discovery.filter(|discovery| !discovery.models.is_empty()) {
        None => vec![json!({
            "slug": "default", "name": "Default", "isCustom": false, "isDefault": true,
            "capabilities": capabilities,
        })],
        Some(discovery) => {
            let shared: Vec<Value> = options
                .iter()
                .filter(|option| !discovery.model_option_ids.contains(&option.id))
                .map(|option| json!(option))
                .collect();
            discovery
                .models
                .iter()
                .map(|model| {
                    let current = discovery.current_model_id.as_deref() == Some(&model.id);
                    let mut entry =
                        json!({ "slug": model.id, "name": model.name, "isCustom": false });
                    if current {
                        entry["isDefault"] = json!(true);
                        entry["capabilities"] = capabilities.clone();
                    } else {
                        let mut descriptors = shared.clone();
                        if let Some(Some(effort)) = &model.reasoning_effort {
                            descriptors.push(json!(effort));
                        }
                        entry["capabilities"] = json!({ "optionDescriptors": descriptors });
                    }
                    entry
                })
                .collect()
        }
    };
    let mut models: Vec<Value> = built_in
        .into_iter()
        .map(|mut model| {
            let renamed = custom
                .iter()
                .find(|entry| entry.name != entry.slug && model["slug"] == entry.slug.as_str());
            if let (Some(entry), Some(object)) = (renamed, model.as_object_mut()) {
                object.shift_remove("shortName");
                object.insert("name".into(), json!(entry.name));
            }
            model
        })
        .collect();
    for entry in custom {
        if models
            .iter()
            .any(|model| model["slug"] == entry.slug.as_str())
        {
            continue;
        }
        models.push(json!({
            "slug": entry.slug, "name": entry.name, "isCustom": true,
            "capabilities": entry.capabilities.clone().unwrap_or_else(|| capabilities.clone()),
        }));
    }
    models
}

#[derive(Clone)]
struct LocalCheck {
    id: String,
    display_name: Option<String>,
    accent_color: Option<String>,
    enabled: bool,
    command: String,
    /// The sign-in method the instance chose (`authMethodId`).
    auth_method_id: Option<String>,
    custom_models: Vec<CustomModel>,
    /// The settings entry the agent starts from.
    entry: Value,
    host: Arc<Host>,
    cwd: PathBuf,
}

impl LocalCheck {
    /// The status the command alone tells, before the agent is checked or when it cannot be.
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
            "models": models(None, &self.custom_models), "slashCommands": [], "skills": [],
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

    /// `buildCheckedAcpRegistrySnapshot` for a local agent: `base` with what the check found.
    fn checked(&self, mut base: Value, probed: Result<Probed, Box<ProbeFailure>>) -> Value {
        let failure = match probed {
            Ok(probed) => {
                base["version"] = json!(probed.agent_version);
                base["auth"] = json!({ "status": "unknown", "canLogout": probed.can_logout });
                base["setup"]["canAuthenticate"] = json!(!probed.auth_methods.is_empty());
                base["models"] = json!(models(Some(&probed.configuration), &self.custom_models));
                base["nativeSessions"] = json!({
                    "canList": probed.can_list, "canLoad": probed.can_load,
                    "canResume": probed.can_resume, "canDelete": probed.can_delete,
                });
                base["configurableProviders"] = json!(probed.can_configure_providers);
                base["slashCommands"] = json!(probed.slash_commands);
                base["skills"] = json!(probed.skills);
                return base;
            }
            Err(failure) => failure,
        };
        // A failed check is a warning: an installed agent may still run real turns.
        base["status"] = json!("warning");
        base["setup"]["canAuthenticate"] = json!(!failure.auth_methods.is_empty());
        let method = failure
            .authentication_failed
            .then(|| {
                failure
                    .auth_methods
                    .iter()
                    .find(|method| self.auth_method_id.as_deref() == Some(method.id.as_str()))
                    .or_else(|| failure.auth_methods.first())
            })
            .flatten();
        if failure.authentication_failed {
            let mut auth = json!({ "status": "unauthenticated", "canLogout": false });
            if let Some(method) = method {
                auth["type"] = json!(method.kind);
                auth["label"] = json!(method.name);
            }
            if let Some(action) = &failure.auth_action {
                auth["action"] = action.clone();
            }
            base["auth"] = auth;
        }
        base["message"] = json!(method.map_or(failure.message.clone(), sign_in_hint));
        base
    }
}

/// What a check that failed to sign in tells the person to do with `method`.
fn sign_in_hint(method: &AuthMethod) -> String {
    if method.kind == "terminal" && method.command.is_some() {
        format!(
            "Sign in in provider settings using \"{}\". The login terminal runs on this \
             environment.",
            method.name
        )
    } else if method.kind == "env_var" && !method.env_var_names.is_empty() {
        format!(
            "Set {} under this instance's environment variables in provider settings. tern will \
             detect it on the next provider refresh.",
            method.env_var_names.join(", ")
        )
    } else {
        format!("Sign in in provider settings using \"{}\".", method.name)
    }
}

impl Check for LocalCheck {
    fn initial(&self) -> Value {
        self.snapshot()
    }

    fn check(&self, _defer_failure: bool) -> BoxFuture<'static, Value> {
        let base = self.snapshot();
        if !self.enabled || base["installed"] != true {
            return Box::pin(async move { base });
        }
        let check = self.clone();
        Box::pin(async move {
            let environment = (check.host.environment)();
            let probed = probe_local_agent(&check.entry, &environment, &check.cwd).await;
            check.checked(base, probed)
        })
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
        let driver = AcpRegistryDriver {
            cwd: PathBuf::from("/"),
        };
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
        let custom = custom_models(
            &json!([" scenario ", { "slug": "default", "name": "Replay" }, "", "scenario"]),
        );
        let listed = models(None, &custom);
        let slugs: Vec<_> = listed.iter().map(|model| model["slug"].clone()).collect();
        assert_eq!(slugs, [json!("default"), json!("scenario")]);
        assert_eq!(listed[0]["name"], "Replay");
        assert_eq!(listed[1]["isCustom"], true);
    }

    #[test]
    fn only_the_current_model_keeps_the_options_of_its_own() {
        let descriptor = |id: &str| {
            serde_json::from_value(json!({
                "id": id, "label": id, "type": "select", "options": [{ "id": "a", "label": "A" }],
            }))
            .unwrap()
        };
        let configuration = Configuration {
            models: vec![
                tern_server_acp::probe::Model {
                    id: "fast".into(),
                    name: "Fast".into(),
                    reasoning_effort: None,
                },
                tern_server_acp::probe::Model {
                    id: "deep".into(),
                    name: "Deep".into(),
                    reasoning_effort: None,
                },
            ],
            current_model_id: Some("deep".into()),
            options: vec![descriptor("mode"), descriptor("effort")],
            model_option_ids: vec!["effort".into()],
        };
        let listed = models(Some(&configuration), &[]);
        let ids = |model: &Value| -> Vec<Value> {
            model["capabilities"]["optionDescriptors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|descriptor| descriptor["id"].clone())
                .collect()
        };
        assert_eq!(ids(&listed[0]), [json!("mode")]);
        assert_eq!(ids(&listed[1]), [json!("mode"), json!("effort")]);
        assert_eq!(listed[1]["isDefault"], true);
        assert!(listed[0].get("isDefault").is_none());
    }
}
