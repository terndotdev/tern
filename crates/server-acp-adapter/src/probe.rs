//! A check of a local ACP agent, as upstream's registry probes one
//! (`probeAcpRegistryConfiguration` in `packages/provider-acp-registry`): the agent is started,
//! answers `initialize` and opens a test session, and what it advertises then (its version,
//! sign-in methods, session management, models, options and slash commands) is what its
//! provider row lists. The test session is deleted when the agent supports it, and the agent
//! stopped.
//!
//! Not ported: upstream's model discovery, which opens each advertised model in the test session
//! to read its own options. A model other than the session's current one lists the options all
//! models share and the reasoning levels its `_meta` names.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{Value, json};
use tern_server_acp_core::model::{
    config_options_of, find_model_config_option, parse_session_mode_state,
};
use tern_server_acp_core::rpc::{AcpError, Spawn};
use tern_server_acp_core::runtime::{AcpRuntime, ClientHandler, Options, RuntimeEvent};
use tern_server_acp_core::session_config::{
    ProviderOptionDescriptor, SessionModeRef, SessionModeStateRef, acp_provider_option_descriptors,
    bounded_opaque_value, bounded_text, flatten_select_choices, is_acp_thought_level_option,
};
use tokio::sync::watch;

use crate::instance::generic_local_instance;

const MAX_AUTH_METHODS: usize = 32;
const MAX_MODELS: usize = 256;
const MAX_ID_LENGTH: usize = 128;
const MAX_NAME_LENGTH: usize = 160;
const MAX_DESCRIPTION_LENGTH: usize = 1_024;
const MAX_COMMAND_LINE_LENGTH: usize = 2_048;
/// How long the agent may take to open its test session (`PROBE_TIMEOUT_MS`).
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the agent may take to list its slash commands after the session opened.
const COMMAND_ADVERTISEMENT_GRACE: Duration = Duration::from_millis(500);
/// How long the agent may take to list its models when the session's answer had none.
const MODEL_ADVERTISEMENT_GRACE: Duration = Duration::from_secs(5);
const SESSION_DELETE_TIMEOUT: Duration = Duration::from_secs(5);

/// A sign-in method the agent offers (`AcpRegistryProbeAuthMethod`).
#[derive(Debug, Clone, PartialEq)]
pub struct AuthMethod {
    pub id: String,
    pub name: String,
    /// `agent`, `env_var` or `terminal`.
    pub kind: String,
    pub env_var_names: Vec<String>,
    /// The terminal command that signs in, as a shell shows it.
    pub command: Option<String>,
}

/// One model the agent advertises.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// The reasoning levels its `_meta` names: `Some(None)` when it says it has none, `None`
    /// when it says nothing.
    pub reasoning_effort: Option<Option<ProviderOptionDescriptor>>,
}

/// The session's models and options (`AcpRegistryLiveConfiguration`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Configuration {
    pub models: Vec<Model>,
    pub current_model_id: Option<String>,
    /// The session's options as the composer offers them.
    pub options: Vec<ProviderOptionDescriptor>,
    /// The options that belong to the current model alone.
    pub model_option_ids: Vec<String>,
}

/// What the agent advertised.
#[derive(Debug, Clone, PartialEq)]
pub struct Probed {
    pub agent_version: Option<String>,
    pub auth_methods: Vec<AuthMethod>,
    pub can_list: bool,
    pub can_load: bool,
    pub can_resume: bool,
    pub can_logout: bool,
    pub can_delete: bool,
    pub can_configure_providers: bool,
    pub configuration: Configuration,
    /// `ServerProviderSlashCommand`s.
    pub slash_commands: Vec<Value>,
    /// `ServerProviderSkill`s, the commands named `$<skill>`.
    pub skills: Vec<Value>,
}

/// Why the check failed (`AcpRegistryOperationError`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeFailure {
    pub authentication_failed: bool,
    pub message: String,
    pub auth_methods: Vec<AuthMethod>,
    /// The sign-in page the agent asked to open (`AcpRegistryUrlAuthAction`).
    pub auth_action: Option<Value>,
}

impl ProbeFailure {
    fn probe_failed(message: impl Into<String>) -> Box<Self> {
        Box::new(Self {
            authentication_failed: false,
            message: message.into(),
            auth_methods: Vec::new(),
            auth_action: None,
        })
    }
}

/// Checks the local agent of `entry`, an `acpRegistry` entry of the settings, in `cwd`. `host`
/// is the environment provider CLIs start with.
pub async fn probe_local_agent(
    entry: &Value,
    host: &HashMap<String, String>,
    cwd: &Path,
) -> Result<Probed, Box<ProbeFailure>> {
    let Some(instance) = generic_local_instance(entry, host) else {
        return Err(ProbeFailure::probe_failed(
            "tern runs a local ACP agent only from an absolute path to a plain ACP command.",
        ));
    };
    let mut env = instance.env;
    // A mise shim for a missing tool would download it on every check (`providerProbeEnvironment`).
    env.insert("MISE_OFFLINE".into(), "1".into());
    let command = instance.command.display().to_string();
    let spawn = Spawn {
        command: command.clone(),
        args: instance.args.clone(),
        cwd: Some(cwd.to_owned()),
        env: Some(env),
    };
    let options = Options {
        spawn,
        cwd: cwd.display().to_string(),
        client_capabilities: json!({
            "auth": { "terminal": false },
            "elicitation": { "url": {} },
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
        }),
        client_info: json!({ "name": "tern-provider-test", "title": "tern", "version": "0.0.0" }),
        authenticate_on_auth_required: Some(false),
        auth_method_id: instance.auth_method_id,
        ..Options::default()
    };
    let handler = Arc::new(ProbeHandler::default());
    let (runtime, events) = AcpRuntime::spawn(options, handler.clone())
        .map_err(|error| failure(&error, Vec::new(), None))?;
    acknowledge_barriers(events);
    let spawned = (command.as_str(), instance.args.as_slice());
    let probed = tokio::time::timeout(PROBE_TIMEOUT, open(&runtime, &handler, spawned)).await;
    runtime.close().await;
    match probed {
        Ok(probed) => probed,
        Err(_) => Err(ProbeFailure::probe_failed(format!(
            "The ACP agent did not create a test session within {} seconds. Agent startup may be \
             slow; this check retries on the next provider refresh.",
            PROBE_TIMEOUT.as_secs()
        ))),
    }
}

/// The runtime holds a barrier until it is acknowledged; nothing else of its events matters here.
fn acknowledge_barriers(mut events: tokio::sync::mpsc::UnboundedReceiver<RuntimeEvent>) {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let RuntimeEvent::Barrier(acknowledge) = event {
                let _ = acknowledge.send(());
            }
        }
    });
}

/// `initialize`, the test session, and what the agent advertises shortly after.
async fn open(
    runtime: &AcpRuntime,
    handler: &ProbeHandler,
    spawned: (&str, &[String]),
) -> Result<Probed, Box<ProbeFailure>> {
    let initialized = runtime.initialize().await;
    let auth_methods = initialized
        .as_ref()
        .map(|result| auth_methods(&result["authMethods"], spawned))
        .unwrap_or_default();
    let started = match initialized {
        Ok(_) => runtime.start().await,
        Err(error) => Err(error),
    };
    let started = started.map_err(|error| {
        failure(
            &error,
            auth_methods.clone(),
            handler.lock().auth_action.clone(),
        )
    })?;
    let setup = &started.session_setup_result;
    let has_initial_models =
        advertises_model_catalog(config_options_of(setup), setup.get("models"));
    let mut commands = handler.commands_advertised.subscribe();
    let mut models = handler.models_advertised.subscribe();
    // Either may already have come; a watch sees its current value first.
    let commands_wait = async {
        let advertised = commands.wait_for(|seen| *seen);
        let _ = tokio::time::timeout(COMMAND_ADVERTISEMENT_GRACE, async {
            let _ = advertised.await;
        })
        .await;
    };
    let models_wait = async {
        if !has_initial_models {
            let advertised = models.wait_for(|seen| *seen);
            let _ = tokio::time::timeout(MODEL_ADVERTISEMENT_GRACE, async {
                let _ = advertised.await;
            })
            .await;
        }
    };
    tokio::join!(commands_wait, models_wait);
    // A `config_option_update` replaces every option, so an empty one counts.
    let config_options = handler
        .lock()
        .config_options
        .clone()
        .unwrap_or_else(|| runtime.config_options());
    let mode_state = runtime
        .mode_state()
        .or_else(|| parse_session_mode_state(setup));
    let configuration = configuration(&config_options, mode_state.as_ref(), setup.get("models"));
    let initialize = &started.initialize_result;
    let capabilities = &initialize["agentCapabilities"];
    let sessions = &capabilities["sessionCapabilities"];
    let present = |value: &Value| !value.is_null();
    let can_delete = present(&sessions["delete"]);
    if can_delete {
        // Agents that keep sessions would otherwise keep one empty session per check.
        let delete = runtime.request("session/delete", json!({ "sessionId": started.session_id }));
        let _ = tokio::time::timeout(SESSION_DELETE_TIMEOUT, delete).await;
    }
    let (slash_commands, skills) = handler.lock().commands.clone();
    Ok(Probed {
        agent_version: initialize["agentInfo"]["version"]
            .as_str()
            .map(|version| bounded_text(Some(version), MAX_ID_LENGTH))
            .filter(|version| !version.is_empty()),
        auth_methods,
        can_list: present(&sessions["list"]),
        can_load: capabilities["loadSession"] == true,
        can_resume: present(&sessions["resume"]),
        can_logout: present(&capabilities["auth"]["logout"]),
        can_delete,
        can_configure_providers: present(&capabilities["providers"]),
        configuration,
        slash_commands,
        skills,
    })
}

#[expect(
    clippy::expect_used,
    reason = "the short literal uses supported regex syntax"
)]
static AUTHENTICATION_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:authenticat(?:e|ed|es|ing|ion)|credentials?|log(?:[\s-]+)?in)\b")
        .expect("the pattern compiles")
});

/// `acpRegistryProbeFailure`.
fn failure(
    error: &AcpError,
    auth_methods: Vec<AuthMethod>,
    auth_action: Option<Value>,
) -> Box<ProbeFailure> {
    let detail = match error {
        AcpError::Transport {
            detail: Some(detail),
            ..
        } if !detail.is_empty() => detail.clone(),
        AcpError::Request { message, .. } => message.clone(),
        other => other.to_string(),
    };
    let authentication_failed =
        error.request_code() == Some(-32000) || AUTHENTICATION_WORDS.is_match(&detail);
    Box::new(ProbeFailure {
        authentication_failed,
        message: if authentication_failed {
            "The ACP agent could not complete authentication."
        } else {
            "The ACP agent could not create a test session."
        }
        .into(),
        auth_methods,
        auth_action,
    })
}

/// What the test session tells the client while it is open.
#[derive(Default)]
struct ProbeHandler {
    state: Mutex<HandlerState>,
    commands_advertised: watch::Sender<bool>,
    models_advertised: watch::Sender<bool>,
}

#[derive(Default)]
struct HandlerState {
    /// The slash commands and the skills.
    commands: (Vec<Value>, Vec<Value>),
    config_options: Option<Vec<Value>>,
    auth_action: Option<Value>,
}

impl ProbeHandler {
    fn lock(&self) -> std::sync::MutexGuard<'_, HandlerState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl ClientHandler for ProbeHandler {
    /// A sign-in page the agent asks to open is noted and declined; nothing else is answered.
    fn request(
        &self,
        _request_id: String,
        method: String,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, AcpError>> {
        if method != "elicitation/create" {
            return Box::pin(async move { Err(AcpError::method_not_found(&method)) });
        }
        if let Some(action) = url_auth_action(&params) {
            self.lock().auth_action = Some(action);
        }
        Box::pin(async { Ok(json!({ "action": "decline" })) })
    }

    fn session_update(&self, notification: Value) -> BoxFuture<'static, ()> {
        let update = &notification["update"];
        match update["sessionUpdate"].as_str() {
            Some("available_commands_update") => {
                let commands = update["availableCommands"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                self.lock().commands = normalize_commands(commands);
                self.commands_advertised.send_replace(true);
            }
            Some("config_option_update") => {
                let options = update["configOptions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let advertises = advertises_model_catalog(Some(&options), None);
                self.lock().config_options = Some(options);
                if advertises {
                    self.models_advertised.send_replace(true);
                }
            }
            _ => {}
        }
        Box::pin(async {})
    }
}

/// A URL elicitation as a sign-in action, when its URL is a web page.
fn url_auth_action(params: &Value) -> Option<Value> {
    if params["mode"] != "url" {
        return None;
    }
    let url = params["url"]
        .as_str()
        .filter(|url| url.len() <= 2_048)
        .and_then(|url| url::Url::parse(url).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"))?;
    let id = bounded_opaque_value(params["elicitationId"].as_str()?, MAX_ID_LENGTH)?;
    Some(json!({
        "elicitationId": id,
        "url": url.as_str(),
        "message": bounded_text(params["message"].as_str(), MAX_DESCRIPTION_LENGTH),
    }))
}

/// `normalizeAcpRegistryAuthMethods`.
fn auth_methods(methods: &Value, (command, args): (&str, &[String])) -> Vec<AuthMethod> {
    let mut normalized = Vec::new();
    for method in methods.as_array().into_iter().flatten() {
        let Some(id) = method["id"]
            .as_str()
            .and_then(|id| bounded_opaque_value(id, MAX_ID_LENGTH))
        else {
            continue;
        };
        let kind = method["type"].as_str().unwrap_or("agent").to_owned();
        let env_var_names = if kind == "env_var" {
            method["vars"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|variable| {
                    bounded_opaque_value(variable["name"].as_str()?, MAX_ID_LENGTH)
                })
                .take(16)
                .map(str::to_owned)
                .collect()
        } else {
            Vec::new()
        };
        let terminal_command = (kind == "terminal")
            .then(|| terminal_command(method, command, args))
            .flatten();
        let name = bounded_text(method["name"].as_str(), MAX_NAME_LENGTH);
        normalized.push(AuthMethod {
            id: id.to_owned(),
            name: if name.is_empty() { id.to_owned() } else { name },
            kind,
            env_var_names,
            command: terminal_command,
        });
        if normalized.len() == MAX_AUTH_METHODS {
            break;
        }
    }
    normalized
}

/// `terminalAuthCommand`: the sign-in command as a shell shows it.
fn terminal_command(method: &Value, command: &str, args: &[String]) -> Option<String> {
    #[expect(
        clippy::expect_used,
        reason = "the short literal uses supported regex syntax"
    )]
    static SHELL_SAFE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_@%+=:,./-]+$").expect("the pattern compiles"));
    let token = |token: &str| {
        if SHELL_SAFE.is_match(token) {
            token.to_owned()
        } else {
            format!("'{}'", token.replace('\'', "'\\''"))
        }
    };
    let environment = method["env"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some(format!("{name}={}", token(value.as_str()?))));
    let extra = method["args"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let words: Vec<String> = environment
        .chain(
            std::iter::once(command)
                .chain(args.iter().map(String::as_str))
                .chain(extra)
                .map(token),
        )
        .collect();
    let line = words.join(" ");
    (line.encode_utf16().count() <= MAX_COMMAND_LINE_LENGTH).then_some(line)
}

/// `acpRegistryAdvertisesModelCatalog`: more than one model to choose from.
fn advertises_model_catalog(config_options: Option<&[Value]>, model_state: Option<&Value>) -> bool {
    find_model_config_option(config_options)
        .is_some_and(|option| flatten_select_choices(&option["options"]).len() > 1)
        || model_state
            .and_then(|state| state["availableModels"].as_array())
            .is_some_and(|models| models.len() > 1)
}

/// `normalizeAcpRegistryCommands`: slash commands, and skills for the ones named `$<skill>`.
fn normalize_commands(commands: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let mut seen = HashSet::new();
    let mut slash_commands = Vec::new();
    let mut skills = Vec::new();
    for command in commands {
        let Some(name) = command["name"]
            .as_str()
            .and_then(|name| bounded_opaque_value(name, MAX_ID_LENGTH))
        else {
            continue;
        };
        if !seen.insert(name.to_lowercase()) {
            continue;
        }
        let description = bounded_text(command["description"].as_str(), MAX_DESCRIPTION_LENGTH);
        let hint = bounded_text(command["input"]["hint"].as_str(), MAX_DESCRIPTION_LENGTH);
        if let Some(skill) = name.strip_prefix('$') {
            let Some(skill) = bounded_opaque_value(skill, MAX_ID_LENGTH) else {
                continue;
            };
            let mut entry = json!({ "name": skill });
            if !description.is_empty() {
                entry["description"] = json!(description);
            }
            entry["path"] = json!(format!("acp://skill/{}", encode_uri_component(skill)));
            entry["scope"] = json!("agent");
            entry["enabled"] = json!(true);
            skills.push(entry);
        } else {
            let mut entry = json!({ "name": name });
            if !description.is_empty() {
                entry["description"] = json!(description);
            }
            if !hint.is_empty() {
                entry["input"] = json!({ "hint": hint });
            }
            slash_commands.push(entry);
        }
    }
    (slash_commands, skills)
}

/// JavaScript's `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// `normalizeAcpRegistryLiveConfiguration`: the models, from the model option when there is
/// one and from the session's model state otherwise, with the current one and the options.
fn configuration(
    config_options: &[Value],
    mode_state: Option<&tern_server_acp_core::model::AcpSessionModeState>,
    model_state: Option<&Value>,
) -> Configuration {
    let model_option = find_model_config_option(Some(config_options));
    let current = match model_option {
        Some(option) => option["currentValue"].as_str(),
        None => model_state.and_then(|state| state["currentModelId"].as_str()),
    }
    .and_then(|id| bounded_opaque_value(id, MAX_ID_LENGTH))
    .map(str::to_owned);
    let candidates: Vec<(&str, Option<&str>)> = match model_option {
        Some(option) => flatten_select_choices(&option["options"])
            .into_iter()
            .filter_map(|choice| Some((choice["value"].as_str()?, choice["name"].as_str())))
            .collect(),
        None => model_state
            .and_then(|state| state["availableModels"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|model| Some((model["modelId"].as_str()?, model["name"].as_str())))
            .collect(),
    };
    let effort_option = config_options
        .iter()
        .find(|option| option["category"] == "thought_level")
        .or_else(|| {
            config_options
                .iter()
                .find(|option| is_acp_thought_level_option(option))
        });
    let models = normalize_models(&candidates, current.as_deref())
        .into_iter()
        .map(|(id, name)| {
            let meta = model_state
                .and_then(|state| state["availableModels"].as_array())
                .into_iter()
                .flatten()
                .find(|info| info["modelId"] == id.as_str())
                .map(|info| &info["_meta"]);
            Model {
                reasoning_effort: advertised_reasoning_effort(effort_option, meta),
                id,
                name,
            }
        })
        .collect::<Vec<_>>();
    let modes: Option<SessionModeStateRef<'_>> = mode_state.map(|state| SessionModeStateRef {
        current_mode_id: &state.current_mode_id,
        available_modes: state
            .available_modes
            .iter()
            .map(|mode| SessionModeRef {
                id: &mode.id,
                name: &mode.name,
                description: mode.description.as_deref(),
            })
            .collect(),
    });
    let options = acp_provider_option_descriptors(Some(config_options), modes.as_ref());
    let model_option_ids: HashSet<&str> = config_options
        .iter()
        .filter(|option| {
            is_acp_thought_level_option(option) || option["category"] == "model_config"
        })
        .filter_map(|option| option["id"].as_str())
        .collect();
    Configuration {
        current_model_id: current.filter(|id| models.iter().any(|model| model.id == *id)),
        model_option_ids: options
            .iter()
            .filter(|descriptor| model_option_ids.contains(descriptor.id.as_str()))
            .map(|descriptor| descriptor.id.clone())
            .collect(),
        models,
        options,
    }
}

/// `normalizeModels`: distinct ids, at most 256, the current one kept past the cap.
fn normalize_models(
    candidates: &[(&str, Option<&str>)],
    current: Option<&str>,
) -> Vec<(String, String)> {
    let named = |id: &str, name: Option<&str>| {
        let name = bounded_text(name, MAX_NAME_LENGTH);
        (
            id.to_owned(),
            if name.is_empty() { id.to_owned() } else { name },
        )
    };
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for (id, name) in candidates {
        if models.len() == MAX_MODELS {
            break;
        }
        let Some(id) = bounded_opaque_value(id, MAX_ID_LENGTH) else {
            continue;
        };
        if seen.insert(id) {
            models.push(named(id, *name));
        }
    }
    if let Some(current) = current
        && models.len() == MAX_MODELS
        && !seen.contains(current)
        && let Some((id, name)) = candidates.iter().find(|(id, _)| *id == current)
    {
        models[MAX_MODELS - 1] = named(id, *name);
    }
    models
}

/// `advertisedReasoningEffort`: the session's reasoning option with the levels a model's
/// `_meta` names, in the shape Grok uses.
fn advertised_reasoning_effort(
    option: Option<&Value>,
    meta: Option<&Value>,
) -> Option<Option<ProviderOptionDescriptor>> {
    let option = option.filter(|option| option["type"] == "select")?;
    let meta = meta.filter(|meta| meta.is_object())?;
    if meta["supportsReasoningEffort"] == false {
        return Some(None);
    }
    let levels = meta["reasoningEfforts"].as_array()?;
    let options: Vec<Value> = levels
        .iter()
        .filter_map(|level| {
            let value = level["value"].as_str()?;
            Some(json!({ "value": value, "name": level["label"].as_str().unwrap_or(value) }))
        })
        .collect();
    let mut option = option.clone();
    option["options"] = json!(options);
    option["currentValue"] = json!(meta["reasoningEffort"].as_str().unwrap_or_default());
    Some(
        acp_provider_option_descriptors(Some(std::slice::from_ref(&option)), None)
            .into_iter()
            .next(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_option_wins_over_the_model_state_and_names_the_current_model() {
        let options = vec![json!({
            "id": "model", "name": "Model", "category": "model", "type": "select",
            "currentValue": "b",
            "options": [{ "value": "a", "name": "A" }, { "value": "b" }, { "value": "a" }],
        })];
        let state =
            json!({ "currentModelId": "x", "availableModels": [{ "modelId": "x", "name": "X" }] });
        let configuration = configuration(&options, None, Some(&state));
        let models: Vec<_> = configuration
            .models
            .iter()
            .map(|model| (model.id.as_str(), model.name.as_str()))
            .collect();
        assert_eq!(models, [("a", "A"), ("b", "b")]);
        assert_eq!(configuration.current_model_id.as_deref(), Some("b"));
        // The model option is the model picker, not a composer option.
        assert!(configuration.options.is_empty());
    }

    #[test]
    fn a_command_named_after_a_skill_lists_the_skill() {
        let (commands, skills) = normalize_commands(&[
            json!({ "name": "review", "description": " Review it ", "input": { "hint": "path" } }),
            json!({ "name": "Review" }),
            json!({ "name": "$write docs", "description": "" }),
        ]);
        assert_eq!(
            commands,
            [json!({ "name": "review", "description": "Review it", "input": { "hint": "path" } })]
        );
        assert_eq!(
            skills,
            [json!({
                "name": "write docs", "path": "acp://skill/write%20docs", "scope": "agent",
                "enabled": true,
            })]
        );
    }

    #[test]
    fn a_sign_in_failure_reads_as_one_whatever_its_code() {
        let refused = failure(&AcpError::code(-32000, "nope"), Vec::new(), None);
        assert!(refused.authentication_failed);
        let worded = failure(
            &AcpError::transport("Please log in first"),
            Vec::new(),
            None,
        );
        assert!(worded.authentication_failed);
        assert_eq!(
            worded.message,
            "The ACP agent could not complete authentication."
        );
        let other = failure(&AcpError::transport("pipe closed"), Vec::new(), None);
        assert_eq!(
            other.message,
            "The ACP agent could not create a test session."
        );
    }
}
