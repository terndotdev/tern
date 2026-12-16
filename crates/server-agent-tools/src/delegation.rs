//! Delegated tasks: `orchestrator_capabilities`, `delegate_task`, `task_status` and
//! `task_cancel`, ported from `OrchestratorMcpService.capabilities`, `delegateTask`, `readTask`,
//! `awaitTask` and `cancelTask` for tasks that run on this server.
//!
//! A task's result reaches its parent through the server (`threads::delegation`): the parent's
//! agent is woken when it ends, and `task_status` acknowledges a result it reads. `mode: "wait"`
//! holds the call until the task ends, asks a question or needs an approval, or `timeoutMs`
//! passes; a wait that ends without the result makes the task wake the parent instead.
//!
//! A finished run can still be waiting for its children. Still to port:
//! follow-up messages in a task's child thread, and the check that a cancel does not stop a
//! thread its user raised above this thread's modes.
use serde_json::{Map, Value, json};
use tern_server_threads::threads::delegation::{DelegationError, instance_enabled};
use tern_server_wire::uri::encode_uri_component;

use super::{AgentTools, Caller, ToolResult, remembered_options, text};

/// Drivers whose catalogs are small enough to list whole (`FULL_CATALOG_DRIVERS`).
const FULL_CATALOG_DRIVERS: &[&str] = &["codex", "claudeAgent", "muse", "grok"];
/// `LISTED_MODEL_LIMIT`.
const LISTED_MODEL_LIMIT: usize = 8;
/// `MAX_LISTED_TASKS`.
const MAX_LISTED_TASKS: usize = 10;
/// Option ids that set an agent's own session mode whatever the descriptors say: today's, and the
/// one it had before, which the agent's adapter still takes.
pub(super) const SESSION_MODE_OPTIONS: [&str; 2] = ["_tern/session-mode", "_t3/session-mode"];
const TERMINAL: &[&str] = &["completed", "failed", "cancelled", "interrupted"];
/// `ORCHESTRATOR_MCP_RUNNING_TASK_NEXT`: what a running task's answer tells its agent.
pub(super) const RUNNING_TASK_NEXT: &str = "Completion wakes this thread. Do not wait on it or poll it. Continue other work, and end your turn when none is left.";
/// `DEFAULT_WAIT_TIMEOUT_MS` and `MAX_WAIT_TIMEOUT_MS`.
const DEFAULT_WAIT_MS: u64 = 30_000;
const MAX_WAIT_MS: u64 = 45_000;

/// `stableCommandId`: a command the tools send, the same for the same request.
pub(super) fn stable_command_id(namespace: &str, operation: &str, key: &str) -> String {
    format!(
        "command:mcp:{}:{}:{}",
        encode_uri_component(namespace),
        encode_uri_component(operation),
        encode_uri_component(key)
    )
}

/// `endsTaskWait`: the task ended, asks a question or waits on an approval.
fn ends_wait(result: &Value) -> bool {
    result["hasPendingQuestion"] == true
        || !result["pendingApproval"].is_null()
        || TERMINAL.contains(&result["status"].as_str().unwrap_or_default())
}

/// An `OrchestratorMcpFailure` with its code.
pub(super) fn failure(code: &str, message: impl Into<String>) -> String {
    json!({"_tag": "OrchestratorMcpFailure", "code": code, "message": message.into()}).to_string()
}

fn rank_runtime(mode: &str) -> u8 {
    match mode {
        "approval-required" => 0,
        "auto-accept-edits" => 1,
        "auto" => 2,
        _ => 3,
    }
}

fn rank_interaction(mode: &str) -> u8 {
    u8::from(mode != "plan")
}

/// `resolveRuntimeMode`: the mode asked for, never broader than the parent's. An inherited
/// mode the provider does not offer steps down to the broadest one it does.
pub(crate) fn resolve_runtime_mode(
    parent: &str,
    requested: Option<&str>,
    instance: &str,
    supported: &[Value],
) -> Result<String, String> {
    let inherited = requested.is_none_or(|mode| mode == "inherit");
    let resolved = if inherited {
        parent
    } else {
        requested.unwrap_or(parent)
    };
    if rank_runtime(resolved) > rank_runtime(parent) {
        return Err(failure(
            "runtime_mode_escalation_denied",
            format!("Child runtime mode {resolved} is broader than parent mode {parent}."),
        ));
    }
    if supported.is_empty() || supported.iter().any(|mode| mode == resolved) {
        return Ok(resolved.to_owned());
    }
    if !inherited {
        let names = supported
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(failure(
            "invalid_request",
            format!(
                "Provider {instance} does not offer runtime mode {resolved}, so it would run as approval-required. Use one of: {names}."
            ),
        ));
    }
    Ok(supported
        .iter()
        .filter_map(Value::as_str)
        .filter(|mode| rank_runtime(mode) <= rank_runtime(resolved))
        .max_by_key(|mode| rank_runtime(mode))
        .unwrap_or("approval-required")
        .to_owned())
}

/// `resolveInteractionMode`.
pub(crate) fn resolve_interaction_mode(
    parent: &str,
    requested: Option<&str>,
) -> Result<String, String> {
    let resolved = requested
        .filter(|mode| *mode != "inherit")
        .unwrap_or(parent);
    if rank_interaction(resolved) > rank_interaction(parent) {
        return Err(failure(
            "interaction_mode_escalation_denied",
            format!("Child interaction mode {resolved} is broader than parent mode {parent}."),
        ));
    }
    Ok(resolved.to_owned())
}

/// `providerConstraints`: why an instance cannot run a child task. Every instance the
/// settings list has an adapter in own mode.
fn constraints(provider: &Value, enabled_for_caller: bool) -> Vec<String> {
    let mut constraints = Vec::new();
    if provider["availability"] == "unavailable" {
        constraints.push(
            provider["unavailableReason"]
                .as_str()
                .unwrap_or("Provider driver is unavailable.")
                .to_owned(),
        );
    }
    if provider["enabled"] == false || !enabled_for_caller {
        constraints.push("Provider instance is disabled.".to_owned());
        return constraints;
    }
    if provider["installed"] == false {
        constraints.push("Provider executable is not installed.".to_owned());
    }
    if let Some(status @ ("error" | "disabled")) = provider["status"].as_str() {
        constraints.push(
            provider["message"]
                .as_str()
                .map_or_else(|| format!("Provider status is {status}."), str::to_owned),
        );
    }
    if provider["auth"]["status"] == "unauthenticated" {
        constraints.push("Provider is not authenticated.".to_owned());
    }
    constraints
}

fn models(provider: &Value) -> &[Value] {
    provider["models"].as_array().map_or(&[], Vec::as_slice)
}

/// `advertisedModel`: by slug, then by alias in any case.
pub(super) fn advertised<'a>(provider: &'a Value, model: &str) -> Option<&'a Value> {
    let models = models(provider);
    models
        .iter()
        .find(|candidate| candidate["slug"] == model)
        .or_else(|| {
            models.iter().find(|candidate| {
                candidate["aliases"].as_array().is_some_and(|aliases| {
                    aliases
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|alias| alias.eq_ignore_ascii_case(model))
                })
            })
        })
}

fn descriptors(provider: &Value, model: &str) -> Option<Vec<Value>> {
    advertised(provider, model)?["capabilities"]["optionDescriptors"]
        .as_array()
        .cloned()
}

/// `withWorkspaceModels`: a folder's own provider config can add models only its snapshot lists.
fn with_workspace_models(provider: &Value, cwd: Option<&str>) -> Value {
    let models = cwd.and_then(|cwd| {
        provider["workspaceSnapshots"]
            .as_array()?
            .iter()
            .find(|snapshot| snapshot["cwd"] == cwd)
            .map(|snapshot| snapshot["models"].clone())
    });
    let mut provider = provider.clone();
    if let Some(models) = models.filter(Value::is_array) {
        provider["models"] = models;
    }
    provider
}

/// `requireAdvertisedModel`: a provider that lists no models accepts any slug.
fn require_advertised(provider: &Value, model: &str) -> Result<(), String> {
    let models = models(provider);
    if models.is_empty() || advertised(provider, model).is_some() {
        return Ok(());
    }
    let instance = text(provider, "instanceId");
    if let Some(needed) = provider["updateRequiredModels"]
        .as_array()
        .and_then(|needed| needed.iter().find(|candidate| candidate["slug"] == model))
    {
        let with_v = |version: &str| {
            if version.starts_with('v') {
                version.to_owned()
            } else {
                format!("v{version}")
            }
        };
        let detected = provider["installedVersion"]
            .as_str()
            .or_else(|| provider["version"].as_str())
            .map_or_else(|| "an unknown version".to_owned(), with_v);
        return Err(failure(
            "model_unavailable",
            format!(
                "Model {model} needs provider {instance} at {} or newer, but the detected CLI is {detected}. Ask the user to update it or point the provider's binary path at a newer install.",
                with_v(text(needed, "minVersion"))
            ),
        ));
    }
    let last = |slug: &str| slug.rsplit('/').next().unwrap_or(slug).to_lowercase();
    let close = models
        .iter()
        .filter_map(|candidate| candidate["slug"].as_str())
        .filter(|slug| last(slug) == last(model))
        .take(LISTED_MODEL_LIMIT)
        .collect::<Vec<_>>();
    let hint = if close.is_empty() {
        let mut sorted = models.iter().collect::<Vec<_>>();
        sorted.sort_by_key(|candidate| candidate["isLegacy"] == true);
        let listed = sorted
            .iter()
            .take(LISTED_MODEL_LIMIT)
            .filter_map(|candidate| candidate["slug"].as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let more = if models.len() > LISTED_MODEL_LIMIT {
            format!(
                " and {} more; orchestrator_capabilities with search finds them",
                models.len() - LISTED_MODEL_LIMIT
            )
        } else {
            String::new()
        };
        format!("Advertised models: {listed}{more}.")
    } else {
        format!("Did you mean {}?", close.join(", "))
    };
    Err(failure(
        "model_unavailable",
        format!("Model {model} is not advertised by provider {instance}. {hint}"),
    ))
}

/// Options as `{ id, value }` selections, from the array or the record an agent sends.
fn selections(options: &Value) -> Vec<Value> {
    match options {
        Value::Array(options) => options.clone(),
        Value::Object(options) => options
            .iter()
            .map(|(id, value)| json!({"id": id, "value": value}))
            .collect(),
        _ => Vec::new(),
    }
}

/// `withLegacyUltracodeEffort`: an `effort` of `ultracode` is `xhigh` with the `ultracode` switch.
fn legacy_ultracode(descriptors: Option<&[Value]>, options: Vec<Value>) -> Vec<Value> {
    let value = |id: &str| options.iter().find(|option| option["id"] == id);
    let ultracode = descriptors.is_some_and(|descriptors| {
        descriptors
            .iter()
            .any(|descriptor| descriptor["id"] == "ultracode" && descriptor["type"] == "boolean")
    });
    if !ultracode || value("effort").is_none_or(|effort| effort["value"] != "ultracode") {
        return options;
    }
    let add = value("ultracode").is_none();
    let mut options = options
        .into_iter()
        .map(|option| {
            if option["id"] == "effort" && option["value"] == "ultracode" {
                json!({"id": "effort", "value": "xhigh"})
            } else {
                option
            }
        })
        .collect::<Vec<_>>();
    if add {
        options.push(json!({"id": "ultracode", "value": true}));
    }
    options
}

/// `validateModelOptions`.
fn validate_options(
    provider: &Value,
    model: &str,
    options: Vec<Value>,
) -> Result<Vec<Value>, String> {
    let descriptors = descriptors(provider, model);
    let options = legacy_ultracode(descriptors.as_deref(), options);
    let mut problems = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for option in &options {
        let id = text(option, "id");
        if !seen.insert(id.to_owned()) {
            problems.push(format!("Option {id} was specified more than once."));
            continue;
        }
        let Some(descriptors) = &descriptors else {
            continue;
        };
        let Some(descriptor) = descriptors.iter().find(|descriptor| descriptor["id"] == id) else {
            let known = descriptors
                .iter()
                .filter_map(|descriptor| descriptor["id"].as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let known = if known.is_empty() {
                "none".to_owned()
            } else {
                known
            };
            problems.push(format!("Unknown option {id}; supported options: {known}."));
            continue;
        };
        let choices = descriptor["options"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        if descriptor["type"] == "boolean" && !option["value"].is_boolean() {
            problems.push(format!("Option {id} expects a boolean value."));
        } else if descriptor["type"] == "select"
            && !choices.iter().any(|choice| choice["id"] == option["value"])
        {
            let names = choices
                .iter()
                .filter_map(|choice| choice["id"].as_str())
                .collect::<Vec<_>>()
                .join(", ");
            problems.push(format!("Option {id} must be one of: {names}."));
        }
    }
    if problems.is_empty() {
        Ok(options)
    } else {
        Err(failure(
            "invalid_request",
            format!(
                "Model {model} on provider {} rejected options: {}",
                text(provider, "instanceId"),
                problems.join(" ")
            ),
        ))
    }
}

/// `refuseAgentModePick`: only a full-access caller may pick an agent's own session mode.
fn refuse_agent_mode_pick(
    caller_runtime: &str,
    picked: &[Value],
    descriptors: &[Value],
    held: &[Value],
) -> Result<(), String> {
    if caller_runtime == "full-access" {
        return Ok(());
    }
    let pick = picked.iter().find(|selection| {
        let id = text(selection, "id");
        (SESSION_MODE_OPTIONS.contains(&id)
            || descriptors
                .iter()
                .any(|descriptor| descriptor["id"] == id && descriptor["role"] == "mode"))
            && !held
                .iter()
                .any(|held| held["id"] == id && held["value"] == selection["value"])
    });
    match pick {
        None => Ok(()),
        Some(pick) => Err(failure(
            "runtime_mode_escalation_denied",
            format!(
                "Option {} sets the agent's own mode, which tern cannot hold to {caller_runtime}. Only a full-access caller may set it; leave it out.",
                text(pick, "id")
            ),
        )),
    }
}

/// `knownOptions`: the selections a model still declares.
fn known_options(options: &[Value], descriptors: Option<&[Value]>) -> Vec<Value> {
    match descriptors {
        None => options.to_vec(),
        Some(descriptors) => options
            .iter()
            .filter(|option| {
                descriptors
                    .iter()
                    .any(|descriptor| descriptor["id"] == option["id"])
            })
            .cloned()
            .collect(),
    }
}

/// `capabilityModelOption`: the ids and values a delegating agent needs.
fn capability_option(descriptor: &Value) -> Value {
    let values = if descriptor["type"] == "boolean" {
        json!([false, true])
    } else {
        json!(
            descriptor["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|choice| choice["id"].clone())
                .collect::<Vec<_>>()
        )
    };
    let default = if descriptor["type"] == "boolean" {
        descriptor
            .get("currentValue")
            .filter(|value| !value.is_null())
            .cloned()
    } else {
        descriptor
            .get("currentValue")
            .filter(|value| value.as_str().is_some_and(|value| !value.is_empty()))
            .cloned()
            .or_else(|| {
                descriptor["options"]
                    .as_array()?
                    .iter()
                    .find(|choice| choice["isDefault"] == true)
                    .map(|choice| choice["id"].clone())
            })
    };
    let mut option = json!({"id": descriptor["id"], "values": values});
    if let Some(default) = default {
        option["default"] = default;
    }
    option
}

impl AgentTools<'_> {
    /// The folder the composer's model picker scans for the caller's thread.
    pub(super) async fn workspace_cwd(&self, parent: &Value) -> Option<String> {
        if let Some(path) = parent["worktreePath"].as_str() {
            return Some(path.to_owned());
        }
        let project = self.project(parent["projectId"].as_str()?).await.ok()?;
        project["workspaceRoot"].as_str().map(str::to_owned)
    }

    fn provider_list(&self) -> &[Value] {
        self.providers.as_array().map_or(&[], Vec::as_slice)
    }

    pub(crate) async fn capabilities(&self, input: &Value) -> ToolResult {
        let parent = self.caller_shell(false).await?;
        let limit = self.caller.limit(&parent);
        let cwd = if parent.is_null() {
            None
        } else {
            self.workspace_cwd(&parent).await
        };
        let inherited = &parent["modelSelection"];
        let terms = input["search"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let providers = self
            .provider_list()
            .iter()
            .map(|provider| with_workspace_models(provider, cwd.as_deref()))
            .collect::<Vec<_>>();
        let inherited_options = providers
            .iter()
            .find(|provider| provider["instanceId"] == inherited["instanceId"])
            .and_then(|provider| {
                models(provider)
                    .iter()
                    .find(|model| model["slug"] == inherited["model"])
            })
            .map(|model| {
                model["capabilities"]["optionDescriptors"]
                    .as_array()
                    .map(Vec::as_slice)
            });
        let held = selections(&inherited["options"]);
        let inherited_options = match inherited_options {
            Some(descriptors) => known_options(&held, descriptors),
            None => held,
        };
        let favorites = self.settings["favorites"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let listed = providers
            .iter()
            .map(|provider| {
                let instance = text(provider, "instanceId");
                let enabled = parent.is_null()
                    || instance_enabled(self.settings, text(&parent, "projectId"), instance);
                let constraints = constraints(provider, enabled);
                let favorite = |model: &Value| {
                    favorites.iter().any(|favorite| {
                        favorite["provider"] == instance && favorite["model"] == model["slug"]
                    })
                };
                let preferences = &self.settings["providerModelPreferences"][instance];
                let (shown, omitted) = list_models(provider, preferences, &terms, |model| {
                    model["isCustom"] == true
                        || (inherited["instanceId"] == instance
                            && inherited["model"] == model["slug"])
                        || favorite(model)
                });
                let mut entry = Map::new();
                entry.insert("providerInstanceId".into(), json!(instance));
                entry.insert("driverKind".into(), provider["driver"].clone());
                entry.insert(
                    "displayName".into(),
                    provider.get("displayName").cloned().unwrap_or(Value::Null),
                );
                let models = shown
                    .iter()
                    .map(|model| {
                        let mut out = Map::new();
                        out.insert("id".into(), model["slug"].clone());
                        let name = text(model, "name");
                        if !name.eq_ignore_ascii_case(text(model, "slug")) {
                            out.insert("label".into(), json!(name));
                        }
                        if let Some(options) = model["capabilities"]["optionDescriptors"]
                            .as_array()
                            .filter(|options| !options.is_empty())
                        {
                            out.insert(
                                "options".into(),
                                json!(options.iter().map(capability_option).collect::<Vec<_>>()),
                            );
                        }
                        if favorite(model) {
                            out.insert("favorite".into(), json!(true));
                        }
                        Value::Object(out)
                    })
                    .collect::<Vec<_>>();
                entry.insert("models".into(), json!(models));
                if omitted > 0 {
                    entry.insert("omittedModels".into(), json!(omitted));
                }
                if let Some(modes) = provider["supportedRuntimeModes"]
                    .as_array()
                    .filter(|modes| !modes.is_empty())
                {
                    entry.insert("runtimeModes".into(), json!(modes));
                }
                entry.insert("canRunChildTask".into(), json!(constraints.is_empty()));
                entry.insert(
                    "canRunCrossProviderChildTask".into(),
                    json!(constraints.is_empty()),
                );
                entry.insert("constraints".into(), json!(constraints));
                Value::Object(entry)
            })
            .collect::<Vec<_>>();
        let thread = matches!(self.caller, Caller::Thread(_));
        Ok(json!({
            "parentThreadId": parent.get("id").cloned().unwrap_or(Value::Null),
            "inheritedProviderInstanceId": inherited.get("instanceId").cloned().unwrap_or(Value::Null),
            "inheritedModel": inherited.get("model").cloned().unwrap_or(Value::Null),
            "inheritedOptions": inherited_options,
            "runtimeMode": limit.runtime_mode,
            "interactionMode": limit.interaction_mode,
            "providers": listed,
            // What own mode serves: no task_cancel, batch thread creation or scheduled task
            // tools yet, and delegation only for a thread's agent.
            "features": {
                "appOwnedSubagents": thread,
                "asyncPolling": thread,
                "cancellation": false,
                "batchThreadCreation": false,
                "threadManagement": true,
                "incrementalThreadRead": true,
                "scheduledTasks": true,
                "maxBatchThreads": 20,
            },
        }))
    }

    /// `resolveTarget`: the instance and model a child runs on, with its options.
    pub(super) fn resolve_target(
        &self,
        parent: &Value,
        target: &Value,
        cwd: Option<&str>,
        replaying: bool,
    ) -> Result<(Value, Vec<Value>), String> {
        let inherited = &parent["modelSelection"];
        let project = text(parent, "projectId");
        let providers = self
            .provider_list()
            .iter()
            .map(|provider| with_workspace_models(provider, cwd))
            .collect::<Vec<_>>();
        let driver = target["driverKind"].as_str();
        let instance = match (target["providerInstanceId"].as_str(), driver) {
            (Some(instance), _) => instance.to_owned(),
            (None, Some(driver)) => {
                let healthy = providers
                    .iter()
                    .filter(|provider| provider["driver"] == driver)
                    .filter(|provider| constraints(provider, true).is_empty())
                    .collect::<Vec<_>>();
                let mut ordered = healthy
                    .iter()
                    .filter(|provider| provider["instanceId"] == inherited["instanceId"])
                    .chain(
                        healthy
                            .iter()
                            .filter(|provider| provider["instanceId"] != inherited["instanceId"]),
                    );
                let found = ordered.find(|provider| {
                    replaying
                        || instance_enabled(self.settings, project, text(provider, "instanceId"))
                });
                match found {
                    Some(provider) => text(provider, "instanceId").to_owned(),
                    None if healthy.is_empty() => {
                        return Err(failure(
                            "provider_unavailable",
                            format!("No available V2 provider instance for driver {driver}."),
                        ));
                    }
                    None => {
                        return Err(failure(
                            "provider_unavailable",
                            format!("No instance of driver {driver} is enabled for this project."),
                        ));
                    }
                }
            }
            (None, None) => text(inherited, "instanceId").to_owned(),
        };
        let Some(provider) = providers
            .iter()
            .find(|provider| provider["instanceId"] == instance.as_str())
        else {
            return Err(failure(
                "provider_unavailable",
                format!("Provider instance {instance} is not registered."),
            ));
        };
        if let Some(driver) = driver
            && provider["driver"] != driver
        {
            return Err(failure(
                "invalid_request",
                format!(
                    "Provider instance {instance} uses driver {}, not {driver}.",
                    text(provider, "driver")
                ),
            ));
        }
        let problems = constraints(provider, true);
        if !problems.is_empty() {
            return Err(failure(
                "provider_unavailable",
                format!(
                    "Provider {instance} cannot run a child task: {}",
                    problems.join(" ")
                ),
            ));
        }
        let requested = target["model"]
            .as_str()
            .map(str::trim)
            .filter(|model| !model.is_empty());
        let same_instance = inherited["instanceId"] == instance.as_str();
        let model = match requested {
            Some(model) => model.to_owned(),
            None if same_instance => text(inherited, "model").to_owned(),
            None => match models(provider)
                .first()
                .and_then(|model| model["slug"].as_str())
            {
                Some(model) => model.to_owned(),
                None => {
                    return Err(failure(
                        "model_unavailable",
                        format!("Provider {instance} has no model available for inheritance."),
                    ));
                }
            },
        };
        if requested.is_some() {
            require_advertised(provider, &model)?;
        }
        let descriptors = descriptors(provider, &model);
        let requested_options = match target.get("options") {
            Some(options) => Some(validate_options(provider, &model, selections(options))?),
            None => None,
        };
        let held = selections(&inherited["options"]);
        if !replaying {
            refuse_agent_mode_pick(
                text(parent, "runtimeMode"),
                requested_options.as_deref().unwrap_or_default(),
                descriptors.as_deref().unwrap_or_default(),
                if same_instance { &held } else { &[] },
            )?;
        }
        let slug = |name: &str| {
            advertised(provider, name)
                .and_then(|model| model["slug"].as_str())
                .unwrap_or(name)
                .to_owned()
        };
        let inherits = same_instance && slug(&model) == slug(text(inherited, "model"));
        // A selection without options inherits none (`knownOptions` of `undefined`).
        let holds_options = inherited
            .get("options")
            .is_some_and(|options| !options.is_null());
        let mut options = (inherits && holds_options).then(|| {
            known_options(
                &legacy_ultracode(descriptors.as_deref(), held.clone()),
                descriptors.as_deref(),
            )
        });
        if let Some(requested) = requested_options {
            let mut merged: Vec<Value> = if requested.is_empty() {
                Vec::new()
            } else {
                options.clone().unwrap_or_default()
            };
            for selection in requested {
                match merged.iter_mut().find(|held| held["id"] == selection["id"]) {
                    Some(held) => *held = selection,
                    None => merged.push(selection),
                }
            }
            options = Some(merged);
        }
        let mut selection = json!({"instanceId": instance, "model": model});
        if let Some(options) = options {
            selection["options"] = json!(options);
        } else if !replaying {
            remembered_options::fill(&mut selection, self.settings, Some(provider));
        }
        let modes = provider["supportedRuntimeModes"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        Ok((selection, modes))
    }

    /// `delegateTask` for a task on this server.
    pub(crate) async fn delegate(&self, input: &Value) -> ToolResult {
        let Caller::Thread(caller) = &self.caller else {
            return Err(failure(
                "thread_credential_required",
                "delegate_task acts as the calling thread, so it needs an agent running inside tern. This MCP client signed in from outside a thread.",
            ));
        };
        let task = text(input, "task").trim();
        if task.is_empty() {
            return Err(failure(
                "invalid_request",
                "Pass task: the work for the child agent.",
            ));
        }
        let target = match &input["target"] {
            // Some providers send the whole target object as JSON text.
            Value::String(encoded) => serde_json::from_str::<Value>(encoded)
                .ok()
                .filter(Value::is_object)
                .ok_or_else(|| failure("invalid_request", "target must be an object."))?,
            target => target.clone(),
        };
        if let Some(environment) = target["environmentId"].as_str()
            && environment != self.environment_id
        {
            return Err(failure(
                "invalid_request",
                "This server has no linked environments, so a task runs only here. Omit target.environmentId.",
            ));
        }
        let parent = self.shell(&caller.thread_id).await?;
        if parent.is_null() || !parent["deletedAt"].is_null() {
            return Err(failure(
                "thread_not_found",
                "The calling thread was not found.",
            ));
        }
        if let Some(project) = target["projectId"].as_str()
            && parent["projectId"] != project
        {
            return Err(failure(
                "invalid_request",
                "A local task runs in this thread's project. Omit target.projectId.",
            ));
        }
        let run = self
            .threads
            .delegation_parent_run(&caller.thread_id)
            .map_err(|error| failure("orchestration_error", error))?;
        let run = run.filter(|run| {
            !run["rootNodeId"].is_null() && run["providerInstanceId"] == caller.provider_instance_id
        });
        let Some(run) = run.filter(|_| parent["archivedAt"].is_null()) else {
            return Err(failure(
                "parent_not_active",
                "Delegated tasks require an active run owned by this MCP provider session.",
            ));
        };
        let key = input["clientRequestId"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let command_id = stable_command_id(self.caller.namespace(), "delegate-task", &key);
        let replaying = self
            .threads
            .delegation_accepted(&command_id)
            .map_err(|error| failure("orchestration_error", error))?;
        let cwd = self.workspace_cwd(&parent).await;
        let (selection, modes) =
            self.resolve_target(&parent, &target, cwd.as_deref(), replaying)?;
        let runtime = resolve_runtime_mode(
            text(&parent, "runtimeMode"),
            input["runtimeMode"].as_str(),
            text(&selection, "instanceId"),
            &modes,
        )?;
        let interaction = resolve_interaction_mode(
            text(&parent, "interactionMode"),
            input["interactionMode"].as_str(),
        )?;
        let mut request = json!({
            "type": "delegated_task.request", "createdBy": "agent", "creationSource": "mcp",
            "commandId": command_id, "parentThreadId": caller.thread_id,
            "parentRunId": run["id"], "parentNodeId": run["rootNodeId"],
            "task": task_prompt(input["role"].as_str(), task),
            "modelSelection": selection, "runtimeMode": runtime, "interactionMode": interaction,
            // A wait reads the result itself, through the call that is held.
            "completionWake": if input["mode"] == "wait" { "settled_only" } else { "always" },
        });
        if let Some(title) = input["title"]
            .as_str()
            .and_then(|title| title.lines().next())
            .map(str::trim)
            .filter(|title| !title.is_empty())
        {
            request["title"] = json!(title);
        }
        if input["isolation"] == "worktree" && !replaying {
            request["workspaceStrategy"] = self.isolated_strategy(&parent).await?;
        }
        let delegated = self
            .threads
            .delegate(&request)
            .await
            .map_err(|error| match error {
                DelegationError::Disabled(message) => failure("invalid_request", message),
                DelegationError::Refused(message) => failure(
                    "orchestration_error",
                    format!("Unable to create delegated task: {message}"),
                ),
            })?;
        if input["mode"] == "wait" {
            return self
                .await_task(
                    &caller.thread_id,
                    &delegated.task_id,
                    &key,
                    input["timeoutMs"].as_u64(),
                )
                .await;
        }
        self.read_task(&caller.thread_id, &delegated.task_id, false, true)
            .await
    }

    /// `awaitTask`: holds the call until the task ends its wait or the time is up. A wait that
    /// ends without the result makes the task wake the parent when it ends.
    async fn await_task(
        &self,
        parent_id: &str,
        task_id: &str,
        key: &str,
        timeout_ms: Option<u64>,
    ) -> ToolResult {
        let timeout = std::time::Duration::from_millis(
            timeout_ms.unwrap_or(DEFAULT_WAIT_MS).clamp(1, MAX_WAIT_MS),
        );
        let deadline = tokio::time::Instant::now() + timeout;
        // Subscribed before the first read, so a change between them still wakes the wait.
        let mut changes = self.threads.db().changes();
        let waited = loop {
            let read = self.read_task(parent_id, task_id, false, true).await?;
            if ends_wait(&read) {
                break Some(read);
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => continue,
                _ => break None,
            }
        };
        if let Some(read) = waited
            .as_ref()
            .filter(|read| TERMINAL.contains(&text(read, "status")))
        {
            return Ok(read.clone());
        }
        let command_id =
            stable_command_id(self.caller.namespace(), "delegate-task-wake-policy", key);
        if let Err(error) = self
            .threads
            .set_delegated_wake(&command_id, parent_id, task_id, "always")
            .await
        {
            tracing::warn!(task = task_id, %error, "a delegated task's wake was not upgraded");
        }
        self.read_task(parent_id, task_id, waited.is_none(), true)
            .await
    }

    /// The worktree an isolated child starts from: the parent checkout's commit, on the
    /// parent's branch when it still points there.
    async fn isolated_strategy(&self, parent: &Value) -> ToolResult {
        let project = self.project(text(parent, "projectId")).await?;
        let root = text(&project, "workspaceRoot").to_owned();
        let title = text(&project, "title").to_owned();
        let checkout = parent["worktreePath"].as_str().map(str::to_owned);
        let branch = parent["branch"].as_str().map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            let resolve = |cwd: &str, revision: &str| {
                let args = ["rev-parse", "--verify", "--quiet", "--end-of-options", revision];
                tern_server_vcs::git::Call::new("mcp.delegateTaskBase", cwd, &args)
                    .timeout(std::time::Duration::from_secs(5))
                    .run()
                    .ok()
                    .filter(|output| output.exit_code == 0)
                    .map(|output| output.stdout.trim().to_owned())
                    .filter(|sha| !sha.is_empty())
            };
            if !tern_server_threads::turns::intake::in_repository(&root) {
                // A plain project folder has no commit of its own.
                return Ok(json!({"type": "worktree", "baseRef": "HEAD"}));
            }
            let base = resolve(checkout.as_deref().unwrap_or(&root), "HEAD^{commit}").ok_or_else(
                || failure("invalid_request", "Unable to resolve the parent checkout commit."),
            )?;
            if checkout.is_some() && resolve(&root, &format!("{base}^{{commit}}")).is_none() {
                return Err(failure(
                    "invalid_request",
                    format!(
                        "Isolation \"worktree\" creates the child checkout in project \"{title}\" ({root}), which does not contain the parent checkout's commit. Use isolation \"shared\" to work in the parent's checkout."
                    ),
                ));
            }
            let at_base = branch.as_deref().filter(|branch| {
                resolve(&root, &format!("refs/heads/{branch}^{{commit}}")).as_deref()
                    == Some(base.as_str())
            });
            Ok(json!({
                "type": "worktree",
                "baseRef": at_base.map_or(base.clone(), str::to_owned),
                "startFromOrigin": false,
            }))
        })
        .await
        .map_err(|_| failure("orchestration_error", "The worktree check ended unexpectedly."))?
    }

    pub(crate) async fn task_status(&self, input: &Value) -> ToolResult {
        let Caller::Thread(caller) = &self.caller else {
            return Err(failure(
                "thread_credential_required",
                "task_status acts as the calling thread, so it needs an agent running inside tern. This MCP client signed in from outside a thread.",
            ));
        };
        self.read_task(&caller.thread_id, text(input, "taskId"), false, true)
            .await
    }

    /// `cancelTask`: stops the task's child and what it delegated, cancels its queued turns, and
    /// keeps a finished task's result. No wake reports a cancelled task.
    pub(crate) async fn cancel_task(&self, input: &Value) -> ToolResult {
        let Caller::Thread(caller) = &self.caller else {
            return Err(failure(
                "thread_credential_required",
                "task_cancel acts as the calling thread, so it needs an agent running inside tern. This MCP client signed in from outside a thread.",
            ));
        };
        let parent_id = caller.thread_id.as_str();
        let task_id = text(input, "taskId");
        let current = self.read_task(parent_id, task_id, false, false).await?;
        let child_id = text(&current, "childThreadId").to_owned();
        let key = input["clientRequestId"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let namespace = self.caller.namespace();
        let reason = match input["reason"].as_str() {
            None => "Stopped by an agent".to_owned(),
            Some(reason) => format!("Stopped by an agent: {reason}"),
        };
        let records = self
            .threads
            .delegated_task(parent_id, task_id)
            .map_err(|error| failure("orchestration_error", error))?
            .unwrap_or_default();
        let dispose = || async {
            if records["task"]["completionDelivery"]["state"] == "disposed" {
                return Ok(());
            }
            let command_id = stable_command_id(namespace, "cancel-task-completion-delivery", &key);
            self.threads
                .dispose_delegated_task(&command_id, parent_id, task_id)
                .await
                .map_err(|error| {
                    failure(
                        "orchestration_error",
                        format!("Unable to dispose delegated task {task_id} completion delivery: {error}"),
                    )
                })
        };
        let stop = || async {
            let command_id = stable_command_id(namespace, "cancel-task", &key);
            self.threads
                .cancel_delegated_task(&command_id, parent_id, task_id, &child_id, &reason)
                .await
                .map_err(|error| {
                    failure(
                        "task_not_cancellable",
                        format!("Unable to stop delegated task {task_id}: {error}"),
                    )
                })?;
            // Stop keeps the queue for Resume; a cancel takes the task's queued turns, the
            // parent's follow-ups among them, off it.
            let stopped = self
                .threads
                .delegated_task(parent_id, task_id)
                .map_err(|error| failure("orchestration_error", error))?
                .unwrap_or_default();
            let queued = stopped["runs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|run| {
                    run["status"] == "queued"
                        && (run["delegatedTaskId"] == task_id
                            || run["id"] == current["childRunId"]
                            || stopped["userMessages"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .any(|message| {
                                    message["id"] == run["userMessageId"]
                                        && message["senderThreadId"] == parent_id
                                }))
                });
            for run in queued {
                let run_id = text(run, "id");
                let command_id =
                    stable_command_id(namespace, &format!("cancel-task-queued-run:{run_id}"), &key);
                self.threads
                    .cancel_delegated_queued_run(&command_id, &child_id, run_id)
                    .await
                    .map_err(|error| failure("orchestration_error", error))?;
            }
            Ok::<_, String>(())
        };
        let status = text(&current, "status");
        if TERMINAL.contains(&status) {
            // The child can still run work for another turn, so it is stopped either way.
            stop().await?;
            dispose().await?;
            return Ok(json!({ "taskId": task_id, "status": status }));
        }
        let runs = records["runs"].as_array().map_or(&[][..], Vec::as_slice);
        let interruptible = runs.iter().any(|run| {
            matches!(
                run["status"].as_str(),
                Some("preparing" | "starting" | "running" | "waiting")
            ) || (run["status"] == "queued"
                && (run["delegatedTaskId"] == task_id || run["id"] == current["childRunId"]))
        });
        if current["workState"] != "waiting_for_children" && !interruptible {
            return Err(failure(
                "task_not_cancellable",
                format!("Delegated task {task_id} has no interruptible child run."),
            ));
        }
        stop().await?;
        if let Err(error) = dispose().await {
            tracing::warn!(task = task_id, %error, "a cancelled task's delivery was not disposed");
        }
        Ok(json!({ "taskId": task_id, "status": "cancel_requested" }))
    }

    /// `readTask` for a task on this server; `acknowledge`: a result it reads is the parent's,
    /// so no wake reports it.
    async fn read_task(
        &self,
        parent_id: &str,
        task_id: &str,
        wait_timed_out: bool,
        acknowledge: bool,
    ) -> ToolResult {
        // Cancellation inspects the original run before deciding what to stop.
        let records = if acknowledge {
            self.threads.delegated_task_status(parent_id, task_id)
        } else {
            self.threads.delegated_task(parent_id, task_id)
        }
        .map_err(|error| {
            failure(
                "orchestration_error",
                format!("Unable to read thread {parent_id}: {error}"),
            )
        })?;
        let Some(records) = records else {
            let open = self
                .threads
                .open_delegated_tasks(parent_id)
                .map_err(|error| failure("orchestration_error", error))?;
            let mut listed = open
                .iter()
                .take(MAX_LISTED_TASKS)
                .map(
                    |task| match task["title"].as_str().filter(|title| !title.is_empty()) {
                        Some(title) => format!("{} ({title})", text(task, "id")),
                        None => text(task, "id").to_owned(),
                    },
                )
                .collect::<Vec<_>>()
                .join(", ");
            if open.len() > MAX_LISTED_TASKS {
                listed.push_str(&format!(", and {} more", open.len() - MAX_LISTED_TASKS));
            }
            return Err(failure(
                "task_not_found",
                format!(
                    "No delegated task with id {task_id} exists on thread {parent_id}. {}",
                    if open.is_empty() {
                        "This thread has no open delegated tasks.".to_owned()
                    } else {
                        format!("Open delegated tasks on this thread: {listed}.")
                    }
                ),
            ));
        };
        let mut result = task_result(&records, |child, title| self.link(child, title));
        result["waitTimedOut"] = json!(wait_timed_out);
        let delivery = &records["task"]["completionDelivery"]["state"];
        if acknowledge
            && TERMINAL.contains(&text(&result, "status"))
            && delivery != "acknowledged"
            && delivery != "disposed"
            && let Caller::Thread(caller) = &self.caller
        {
            let command_id = stable_command_id(
                self.caller.namespace(),
                "task-status-acknowledge",
                &uuid::Uuid::new_v4().to_string(),
            );
            self.threads
                .acknowledge_delegated_task(
                    &command_id,
                    parent_id,
                    task_id,
                    &caller.provider_instance_id,
                )
                .await
                .map_err(|error| {
                    failure(
                        "orchestration_error",
                        format!("Unable to acknowledge delegated task {task_id}: {error}"),
                    )
                })?;
        }
        Ok(result)
    }
}

/// `taskPrompt`: the task with the role the caller asked for.
fn task_prompt(role: Option<&str>, task: &str) -> String {
    match role {
        None | Some("general") => task.to_owned(),
        Some(role) => format!("Act as the {role} sub-agent for this task.\n\n{task}"),
    }
}

/// `listCapabilityModels`: visible models in the user's order, pinned ones kept, large catalogs
/// cut short unless the search names models.
fn list_models(
    provider: &Value,
    preferences: &Value,
    terms: &[String],
    pinned: impl Fn(&Value) -> bool,
) -> (Vec<Value>, usize) {
    let hidden = preferences["hiddenModels"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let order = preferences["modelOrder"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let rank = |model: &Value| {
        order
            .iter()
            .position(|slug| *slug == model["slug"])
            .unwrap_or(order.len())
    };
    let mut visible = models(provider)
        .iter()
        .filter(|model| model["isCustom"] == true || !hidden.contains(&model["slug"]))
        .cloned()
        .collect::<Vec<_>>();
    visible.sort_by_key(|model| rank(model));
    let provider_text = format!(
        "{} {} {}",
        text(provider, "instanceId"),
        text(provider, "driver"),
        text(provider, "displayName")
    )
    .to_lowercase();
    let mut words = provider_text
        .split_whitespace()
        .map(str::to_owned)
        .collect::<std::collections::HashSet<_>>();
    words.extend(
        provider_text
            .split(|c: char| !c.is_alphanumeric())
            .map(str::to_owned),
    );
    let model_text = |model: &Value| {
        format!(
            "{} {} {}",
            text(model, "slug"),
            text(model, "name"),
            text(model, "subProvider")
        )
        .to_lowercase()
    };
    let model_terms = terms
        .iter()
        .filter(|term| {
            !words.contains(*term)
                && (!provider_text.contains(term.as_str())
                    || visible
                        .iter()
                        .any(|model| model_text(model).contains(term.as_str())))
        })
        .collect::<Vec<_>>();
    if !model_terms.is_empty() {
        let matches = visible
            .into_iter()
            .filter(|model| {
                let text = model_text(model);
                model_terms.iter().all(|term| text.contains(term.as_str()))
            })
            .collect::<Vec<_>>();
        let omitted = matches.len().saturating_sub(LISTED_MODEL_LIMIT);
        return (
            matches.into_iter().take(LISTED_MODEL_LIMIT).collect(),
            omitted,
        );
    }
    let current = visible
        .iter()
        .filter(|model| model["isLegacy"] != true)
        .map(|model| model["slug"].clone())
        .collect::<Vec<_>>();
    let full = FULL_CATALOG_DRIVERS.contains(&text(provider, "driver"));
    let shown = if full {
        &current[..]
    } else {
        &current[..current.len().min(LISTED_MODEL_LIMIT)]
    };
    let total = visible.len();
    let listed = visible
        .into_iter()
        .filter(|model| pinned(model) || shown.contains(&model["slug"]))
        .collect::<Vec<_>>();
    let omitted = total - listed.len();
    (listed, omitted)
}

/// `taskStatusForRun`.
fn run_status(status: Option<&str>) -> &'static str {
    match status {
        Some("queued") => "queued",
        Some("starting") => "starting",
        Some("waiting") => "waiting",
        Some("completed") => "completed",
        Some("failed") => "failed",
        Some("cancelled" | "rolled_back") => "cancelled",
        Some("interrupted") => "interrupted",
        _ => "running",
    }
}

fn run_terminal(run: &Value) -> bool {
    matches!(
        run["status"].as_str(),
        Some("completed" | "failed" | "cancelled" | "interrupted" | "rolled_back")
    )
}

/// The task's answer, read from its record and its child thread, in the schema's field order.
fn task_result(records: &Value, link: impl Fn(&str, &str) -> String) -> Value {
    let task = &records["task"];
    let task_id = text(task, "id");
    let child_id = text(task, "childThreadId");
    let runs = records["runs"].as_array().map_or(&[][..], Vec::as_slice);
    // `delegatedTaskRun`: the run that carries the task, else the run its spawn started.
    let spawn = records["transfers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|transfer| {
            transfer["type"] == "subagent_spawn"
                && transfer["sourceThreadId"] == task["threadId"]
                && transfer["targetThreadId"] == child_id
        });
    let child_run = runs
        .iter()
        .find(|run| run["delegatedTaskId"] == task_id)
        .or_else(|| match spawn {
            None => runs.first(),
            Some(spawn) => runs.iter().find(|run| run["id"] == spawn["targetRunId"]),
        });
    // The task's record settles once its child's work ends; until then the child's run says
    // how the task stands.
    let settled = !task["result"].is_null();
    let progress = records["workState"].as_str();
    let result_run = records
        .get("resultRunId")
        .and_then(|id| runs.iter().find(|run| run["id"] == *id))
        .or(child_run);
    let status = if settled && TERMINAL.contains(&text(task, "status")) {
        run_status(task["status"].as_str())
    } else {
        run_status(result_run.and_then(|run| run["status"].as_str()))
    };
    let terminal =
        TERMINAL.contains(&status) && progress.is_none_or(|state| state == "result_available");
    let status = if !terminal && !matches!(status, "queued" | "starting") {
        "running"
    } else {
        status
    };
    let assistant_text = |run: &Value| {
        records["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|message| message["runId"] == run["id"])
            .filter_map(|message| message["text"].as_str())
            .rfind(|text| !text.trim().is_empty())
            .map(str::to_owned)
    };
    let summary = if settled {
        task["result"].clone()
    } else if terminal {
        json!(result_run.and_then(assistant_text))
    } else {
        Value::Null
    };
    let latest_terminal = runs
        .iter()
        .filter(|run| {
            run_terminal(run)
                && run["status"] != "rolled_back"
                && (child_run.is_some_and(|child| child["id"] == run["id"])
                    || !run["startedAt"].is_null())
        })
        .max_by_key(|run| run["ordinal"].as_i64().unwrap_or(0));
    let latest_summary = latest_terminal.and_then(|run| {
        if child_run.is_some_and(|child| child["id"] == run["id"]) {
            summary.as_str().map(str::to_owned)
        } else {
            assistant_text(run)
        }
    });
    let pending_child_runs = runs.iter().any(|run| {
        !run_terminal(run)
            && !(run["status"] == "queued" && run["queueHeld"] == true)
            && child_run.is_none_or(|child| {
                run["ordinal"].as_i64().unwrap_or(0) > child["ordinal"].as_i64().unwrap_or(0)
            })
    });
    let selection = child_run
        .map(|run| &run["modelSelection"])
        .filter(|selection| selection.is_object())
        .or_else(|| Some(&records["childThread"]["modelSelection"]).filter(|s| s.is_object()))
        .cloned()
        .unwrap_or_else(
            || json!({"instanceId": task["providerInstanceId"], "model": task["model"]}),
        );
    let executed = child_run.and_then(|run| {
        records["providerTurns"]
            .as_array()?
            .iter()
            .rfind(|turn| turn["runAttemptId"] == run["activeAttemptId"])?
            .get("model")
            .filter(|model| model.is_string())
            .cloned()
    });
    let requests = records["requests"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let live = |request: &&Value| {
        request["status"] == "pending" && request["responseCapability"]["type"] == "live"
    };
    let question = !terminal
        && requests
            .iter()
            .filter(live)
            .any(|request| request["kind"] == "user_input");
    let task_runs = runs
        .iter()
        .filter(|run| {
            !run_terminal(run)
                && (run["delegatedTaskId"] == task_id
                    || (run.get("delegatedTaskId").is_none()
                        && child_run.is_some_and(|child| child["id"] == run["id"])))
        })
        .map(|run| run["id"].clone())
        .collect::<Vec<_>>();
    let approval = if terminal {
        Value::Null
    } else {
        requests
            .iter()
            .filter(live)
            .filter(|request| {
                matches!(
                    request["kind"].as_str(),
                    Some("command" | "file-read" | "file-change" | "mcp-elicitation" | "permission")
                )
            })
            .filter_map(|request| {
                let run = records["nodes"]
                    .as_array()?
                    .iter()
                    .find(|node| node["id"] == request["nodeId"])?["runId"]
                    .clone();
                task_runs
                    .contains(&run)
                    .then(|| (text(request, "createdAt").to_owned(), request, run))
            })
            .min_by(|left, right| left.0.cmp(&right.0))
            .map_or(Value::Null, |(_, request, run)| {
                json!({"requestId": request["id"], "kind": request["kind"], "runId": run})
            })
    };
    let latest_status = latest_terminal.map(|run| run_status(run["status"].as_str()));
    // The results the child sent its parent (`subagent_result`), by the run each came from.
    let result_transfers: Vec<&Value> = records["transfers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|transfer| {
            transfer["type"] == "subagent_result"
                && transfer["sourceThreadId"] == child_id
                && transfer["targetThreadId"] == task["threadId"]
        })
        .collect();
    let transfer_for = |run: &Value| {
        result_transfers
            .iter()
            .find(|transfer| transfer["sourcePoint"]["runId"] == run["id"])
            .or_else(|| {
                child_run
                    .filter(|child| child["id"] == run["id"])
                    .and_then(|_| {
                        result_transfers
                            .iter()
                            .find(|transfer| transfer["sourcePoint"].get("runId").is_none())
                    })
            })
            .map(|transfer| transfer["id"].clone())
    };
    let result_transfer = if settled {
        result_transfers
            .iter()
            .max_by_key(|transfer| text(transfer, "createdAt").to_owned())
            .map_or(Value::Null, |transfer| transfer["id"].clone())
    } else {
        Value::Null
    };
    let latest_transfer = latest_terminal.and_then(transfer_for);
    let mut result = json!({
        "taskId": task_id,
        "childThreadId": child_id,
        "link": link(child_id, text(&records["childThread"], "title")),
        "childRunId": child_run.map_or(Value::Null, |run| run["id"].clone()),
        "childNodeId": task_id,
        "status": status,
        "workState": if terminal { "result_available" } else { progress.unwrap_or("working") },
        "hasPendingChildRuns": pending_child_runs,
        "latestTerminalRunId": latest_terminal.map_or(Value::Null, |run| run["id"].clone()),
        "latestTerminalStatus": latest_status.filter(|status| TERMINAL.contains(status)),
        "latestTerminalSummary": latest_summary.filter(|text| summary.as_str() != Some(text.as_str())),
        "latestTerminalResultContextTransferId": latest_transfer.filter(|id| *id != result_transfer),
        "providerInstanceId": selection["instanceId"],
        "model": selection["model"],
        "executedModel": executed,
        "options": selection.get("options").cloned().unwrap_or_else(|| json!([])),
        "summary": summary,
        "resultContextTransferId": result_transfer,
        "hasPendingQuestion": question,
        "pendingApproval": approval,
        "waitTimedOut": false,
    });
    if !(terminal
        || question
        || !result["pendingApproval"].is_null()
        || task["completionDelivery"]["state"] == "disposed")
    {
        result["next"] = json!(RUNNING_TASK_NEXT);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_never_runs_above_its_parent() {
        let code = |error: String| serde_json::from_str::<Value>(&error).unwrap()["code"].clone();
        assert_eq!(
            resolve_runtime_mode("auto", None, "p", &[]).unwrap(),
            "auto"
        );
        assert_eq!(
            resolve_runtime_mode("auto", Some("approval-required"), "p", &[]).unwrap(),
            "approval-required"
        );
        assert_eq!(
            code(resolve_runtime_mode("auto", Some("full-access"), "p", &[]).unwrap_err()),
            "runtime_mode_escalation_denied"
        );
        // An inherited mode the provider lacks steps down; an asked-for one is refused.
        let supported = [json!("approval-required"), json!("auto-accept-edits")];
        assert_eq!(
            resolve_runtime_mode("full-access", None, "p", &supported).unwrap(),
            "auto-accept-edits"
        );
        assert_eq!(
            code(resolve_runtime_mode("full-access", Some("auto"), "p", &supported).unwrap_err()),
            "invalid_request"
        );
        assert_eq!(
            resolve_interaction_mode("default", Some("plan")).unwrap(),
            "plan"
        );
        assert_eq!(
            code(resolve_interaction_mode("plan", Some("default")).unwrap_err()),
            "interaction_mode_escalation_denied"
        );
    }

    #[test]
    fn only_a_full_access_caller_picks_an_agents_own_mode() {
        let descriptors = [json!({"id": "mode", "role": "mode", "type": "select"})];
        let pick = [json!({"id": "mode", "value": "yolo"})];
        assert!(refuse_agent_mode_pick("auto", &pick, &descriptors, &[]).is_err());
        assert!(refuse_agent_mode_pick("full-access", &pick, &descriptors, &[]).is_ok());
        // Repeating the mode the caller already runs with grants nothing new.
        assert!(refuse_agent_mode_pick("auto", &pick, &descriptors, &pick).is_ok());
    }

    #[test]
    fn a_requested_model_must_be_advertised() {
        let provider =
            json!({"instanceId": "codex", "models": [{"slug": "gpt-5", "aliases": ["Five"]}]});
        assert!(require_advertised(&provider, "five").is_ok());
        let refused = require_advertised(&provider, "gpt-4").unwrap_err();
        assert!(refused.contains("model_unavailable"), "{refused}");
        // A provider that lists no models takes any slug.
        assert!(require_advertised(&json!({"models": []}), "anything").is_ok());
    }

    #[test]
    fn a_finished_wake_supplies_the_result_before_the_task_record_catches_up() {
        let records = json!({
            "task": {"id": "task", "threadId": "parent", "childThreadId": "child",
                     "status": "running", "result": null},
            "runs": [
                {"id": "first", "ordinal": 1, "status": "completed", "startedAt": "a"},
                {"id": "wake", "ordinal": 2, "status": "failed", "startedAt": "b"}
            ],
            "messages": [{"runId": "first", "text": "Started work."},
                         {"runId": "wake", "text": "Checks failed."}],
            "workState": "result_available", "resultRunId": "wake"
        });
        let result = task_result(&records, |_, _| "link".to_owned());
        assert_eq!(result["childRunId"], "first");
        assert_eq!(result["status"], "failed");
        assert_eq!(result["summary"], "Checks failed.");
    }

    #[test]
    fn a_task_reads_as_its_child_run_stands() {
        let records = |status: &str| {
            json!({
                "task": {"id": "node:t", "threadId": "parent", "childThreadId": "child",
                         "status": "running", "result": null, "providerInstanceId": "codex", "model": "m"},
                "childThread": {"title": "Child", "modelSelection": {"instanceId": "codex", "model": "m"}},
                "runs": [{"id": "run-1", "ordinal": 1, "status": status, "startedAt": "t",
                          "modelSelection": {"instanceId": "codex", "model": "m"}}],
                "transfers": [{"type": "subagent_spawn", "sourceThreadId": "parent",
                               "targetThreadId": "child", "targetRunId": "run-1"}],
                "requests": [], "nodes": [], "providerTurns": [],
                "messages": [{"runId": "run-1", "text": "Done."}],
            })
        };
        let link = |_: &str, _: &str| "link".to_owned();
        let running = task_result(&records("running"), link);
        assert_eq!(running["status"], "running");
        assert_eq!(running["summary"], Value::Null);
        assert_eq!(running["next"], RUNNING_TASK_NEXT);
        let done = task_result(&records("completed"), link);
        assert_eq!(done["status"], "completed");
        assert_eq!(done["workState"], "result_available");
        assert_eq!(done["summary"], "Done.");
        assert!(done.get("next").is_none());
    }
}
