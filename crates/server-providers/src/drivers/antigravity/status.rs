//! An Antigravity instance's status between checks (`makeAntigravityProvider` in upstream's
//! `AntigravityProvider.ts`): what the last check found, and what sessions, model refreshes and
//! sign-in changes report in between.
//!
//! Every change bumps or reads an auth revision: a check that ran while the sign-in changed does
//! not overwrite it, and a session that started on the old sign-in after a sign-out is ignored.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use serde_json::{Map, Value, json};
use tern_server_acp_antigravity::{ANTIGRAVITY_DEFAULT_MODEL, antigravity_thinking_config};
use tern_server_acp_core::model::config::parse_session_mode_state;
use tern_server_acp_core::session_config::acp_provider_option_descriptors;
use tern_server_provider::js::js_trim;

const MAX_WORKSPACE_SNAPSHOTS: usize = 32;
pub(super) const SIGN_IN_MESSAGE: &str = "Sign in with Google to use Antigravity.";
const AUTH_UNCHECKED_MESSAGE: &str =
    "Antigravity is installed. Google account access is not checked yet.";
/// The modes everywhere agy has no Auto of its own; there it runs Supervised.
const MODES_WITHOUT_AUTO: [&str; 3] = ["approval-required", "auto-accept-edits", "full-access"];
const MODES_WITH_AUTO: [&str; 4] = [
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];

/// A model's thinking levels: unknown (absent), none (`None`), or the config option.
type ThinkingLevels = HashMap<String, Option<Value>>;

/// What the health check found (`checkProvider`'s probe result).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Probe {
    /// The runtime is there; the version it has, if known, and a version a changed file voids.
    Ready {
        version: Option<String>,
        invalidated_version: Option<String>,
    },
    /// A setup step failed (`ProviderSetupError`).
    Setup { operation: String, detail: String },
    /// The version the runtime has is refused.
    Incompatible { version: String, detail: String },
    /// No answer within the probe's time.
    TimedOut { seconds: u64 },
}

impl Probe {
    /// `isMissingInstallation`.
    fn missing_installation(&self) -> bool {
        #[expect(
            clippy::expect_used,
            reason = "the fixed case-insensitive pattern alternates five plain literal phrases"
        )]
        static MISSING: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"(?i)not installed|missing|incomplete|changed on disk|does not publish",
            )
            .expect("the pattern compiles")
        });
        matches!(self, Self::Setup { operation, detail } if operation == "resolve" && MISSING.is_match(detail))
    }
}

struct Inner {
    draft: Value,
    auth_revision: u64,
    discovered_skills: HashMap<String, Value>,
    workspace_commands: HashMap<String, Value>,
    thinking: ThinkingLevels,
    default_model: Option<String>,
}

/// The instance's status draft, before the model catalog and its identity are stamped on.
pub(crate) struct Status {
    enabled: bool,
    /// The sign-in method and its label (`options.auth`).
    auth_type: String,
    auth_label: &'static str,
    uses_credentials: bool,
    inner: Mutex<Inner>,
}

fn now() -> String {
    tern_server_wire::time::format_iso(jiff::Timestamp::now())
}

fn modes(modes: &[&str]) -> Value {
    json!(modes)
}

impl Status {
    pub(crate) fn new(
        enabled: bool,
        auth_type: &str,
        auth_label: &'static str,
        remembered_modes: Option<Vec<String>>,
    ) -> Self {
        let uses_credentials = matches!(auth_type, "gemini-api-key" | "agent-platform");
        let draft = json!({
            "displayName": "Antigravity",
            "showInteractionModeToggle": false,
            "supportedRuntimeModes": remembered_modes.map_or_else(|| modes(&MODES_WITHOUT_AUTO), |m| json!(m)),
            "enabled": enabled,
            "installed": false,
            "version": null,
            "status": if enabled { "warning" } else { "disabled" },
            "auth": { "status": "unknown", "type": auth_type },
            "setup": { "canAuthenticate": true, "canInstall": true },
            "checkedAt": now(),
            "message": if enabled {
                "Checking Antigravity availability."
            } else {
                "Antigravity is disabled in tern settings."
            },
            "models": [], "slashCommands": [], "skills": [],
            "supportsConversationRollback": true,
            "supportsTextGeneration": false,
            "workspaceSnapshots": [],
        });
        Self {
            enabled,
            auth_type: auth_type.to_owned(),
            auth_label,
            uses_credentials,
            inner: Mutex::new(Inner {
                draft,
                auth_revision: 0,
                discovered_skills: HashMap::new(),
                workspace_commands: HashMap::new(),
                thinking: HashMap::new(),
                default_model: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn draft(&self) -> Value {
        self.lock().draft.clone()
    }

    pub(crate) fn revision(&self) -> u64 {
        self.lock().auth_revision
    }

    /// Lists `hooks`, the ones agy runs from its global `hooks.json`, in the snapshots from now
    /// on.
    pub(crate) fn set_hooks(&self, hooks: Vec<Value>) {
        let mut inner = self.lock();
        if hooks.is_empty() {
            if let Some(draft) = inner.draft.as_object_mut() {
                draft.shift_remove("hooks");
            }
        } else {
            inner.draft["hooks"] = Value::Array(hooks);
        }
    }

    /// Lists `skills`, the ones agy finds for the machine, in the snapshots from now on, and in
    /// those of the folders whose own were not scanned.
    pub(crate) fn set_skills(&self, skills: Vec<Value>) {
        let skills = Value::Array(skills);
        let mut inner = self.lock();
        for folder in inner.draft["workspaceSnapshots"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .filter(|folder| folder["slashCommandsPending"] == true)
        {
            folder["skills"] = skills.clone();
        }
        inner.draft["skills"] = skills;
    }

    fn sign_in_message(&self) -> String {
        if self.uses_credentials {
            format!(
                "Connect with {} to use Antigravity and load models.",
                self.auth_label
            )
        } else {
            SIGN_IN_MESSAGE.to_owned()
        }
    }

    fn unchecked_message(&self) -> String {
        if self.uses_credentials {
            format!(
                "Antigravity is installed. Connect with {} to load models.",
                self.auth_label
            )
        } else {
            AUTH_UNCHECKED_MESSAGE.to_owned()
        }
    }

    /// `checkProvider`'s result applied: the draft the check found, stored unless the sign-in
    /// changed since `before`, or unless `defer_failure` holds a failure back from a ready draft.
    pub(crate) fn apply_check(
        &self,
        before: u64,
        probe: &Probe,
        text_generation: bool,
        defer_failure: bool,
    ) -> Value {
        let missing = probe.missing_installation();
        let (version, invalidated) = match probe {
            Probe::Ready {
                version,
                invalidated_version,
            } => (version.clone(), invalidated_version.clone()),
            Probe::Incompatible { version, .. } => (Some(version.clone()), None),
            _ => (None, None),
        };
        let generic = "Antigravity could not complete its local health check.";
        let error = match probe {
            Probe::Ready { .. } => None,
            Probe::Setup { detail, .. } | Probe::Incompatible { detail, .. } => {
                let detail = js_trim(detail);
                Some(if detail.is_empty() { generic } else { detail }.to_owned())
            }
            Probe::TimedOut { seconds } => Some(format!(
                "Antigravity did not respond to its local health check within {seconds} seconds."
            )),
        };
        let mut inner = self.lock();
        if inner.auth_revision != before {
            return inner.draft.clone();
        }
        let mut draft = inner.draft.clone();
        let Some(object) = draft.as_object_mut() else {
            return draft;
        };
        object.shift_remove("message");
        let previous = object.get("version").cloned().unwrap_or(Value::Null);
        let previous = if invalidated.is_some() && json!(invalidated) == previous {
            Value::Null
        } else {
            previous
        };
        let auth_status = object["auth"]["status"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let authenticated = auth_status == "authenticated";
        let message = error.clone().or_else(|| {
            (!authenticated).then(|| {
                if auth_status == "unauthenticated" {
                    self.sign_in_message()
                } else {
                    self.unchecked_message()
                }
            })
        });
        object.insert("installed".into(), json!(!missing));
        // A probe without a version keeps the one a handshake reported.
        let version = match version.as_deref() {
            Some("unknown") | Some("") | None => previous,
            Some(version) => json!(version),
        };
        object.insert("version".into(), version);
        let status = match (&error, authenticated) {
            (Some(_), _) => "error",
            (None, true) => "ready",
            (None, false) => "warning",
        };
        object.insert("status".into(), json!(status));
        object.insert("checkedAt".into(), json!(now()));
        if missing {
            for key in ["models", "slashCommands", "skills", "workspaceSnapshots"] {
                object.insert(key.into(), json!([]));
            }
            object.insert("supportsTextGeneration".into(), json!(false));
        }
        if matches!(probe, Probe::Ready { .. }) {
            object.insert(
                "supportsTextGeneration".into(),
                json!(text_generation && auth_status != "unauthenticated"),
            );
        }
        if let Some(message) = message {
            object.insert("message".into(), json!(message));
        }
        let held = error.is_some() && defer_failure && inner.draft["status"] == "ready";
        if !held {
            inner.draft = draft.clone();
        }
        draft
    }

    /// `onSessionStarted`: a session (or a catalog probe) proves the sign-in and lists the
    /// models. Answers the runtime modes before and after, when it changed the draft.
    pub(crate) fn session_started(
        &self,
        initialize: &Value,
        setup: &Value,
        cwd: Option<&str>,
        resumed: bool,
        text_generation: bool,
        before: u64,
    ) -> Option<(Value, Value)> {
        if !self.enabled {
            return None;
        }
        let authoritative = !resumed;
        let mut inner = self.lock();
        if authoritative && let Some(slug) = session_model_slug(setup) {
            inner.default_model = Some(slug);
        }
        observe_thinking(&mut inner.thinking, config_options(setup), authoritative);
        if inner.auth_revision != before && inner.draft["auth"]["status"] == "unauthenticated" {
            return None;
        }
        let now = now();
        let models = models_from_session(
            setup,
            &inner.thinking,
            inner.default_model.as_deref(),
            authoritative,
        );
        let runtime_modes = runtime_modes(setup);
        let previous_modes = inner.draft["supportedRuntimeModes"].clone();
        let mut draft = inner.draft.clone();
        let object = draft.as_object_mut()?;
        object.shift_remove("message");
        object.insert("installed".into(), json!(true));
        object.insert("status".into(), json!("ready"));
        if let Some(version) = initialize["agentInfo"]["version"]
            .as_str()
            .filter(|version| !version.is_empty())
        {
            object.insert("version".into(), json!(version));
        }
        object.insert(
            "auth".into(),
            json!({ "status": "authenticated", "type": self.auth_type, "label": self.auth_label }),
        );
        object.insert("checkedAt".into(), json!(now));
        object.insert("models".into(), json!(models));
        object.insert("supportedRuntimeModes".into(), runtime_modes.clone());
        object.insert("supportsTextGeneration".into(), json!(text_generation));
        if let Some(cwd) = cwd {
            let skills = inner.discovered_skills.get(cwd).cloned();
            let entries = object["workspaceSnapshots"].clone();
            let workspace = find_workspace(&entries, cwd);
            let commands = workspace
                .map(|entry| entry["slashCommands"].clone())
                .filter(|commands| !commands.is_null())
                .or_else(|| inner.workspace_commands.get(cwd).cloned())
                .unwrap_or_else(|| object["slashCommands"].clone());
            let known = workspace.map_or(&object["skills"], |entry| &entry["skills"]);
            let entry = workspace_entry(cwd, &now, commands, skills, known);
            object.insert(
                "workspaceSnapshots".into(),
                replace_workspace(&entries, cwd, entry),
            );
        }
        inner.auth_revision += 1;
        inner.draft = draft;
        Some((previous_modes, runtime_modes))
    }

    /// `onConfigOptionsUpdated`: the models again, when signed in and they changed.
    pub(crate) fn config_options_updated(
        &self,
        config: &[Value],
        from_catalog_probe: bool,
    ) -> bool {
        let mut inner = self.lock();
        observe_thinking(&mut inner.thinking, Some(config), from_catalog_probe);
        let setup = json!({ "configOptions": config });
        let models = json!(models_from_session(
            &setup,
            &inner.thinking,
            inner.default_model.as_deref(),
            from_catalog_probe
        ));
        if inner.draft["auth"]["status"] != "authenticated" || inner.draft["models"] == models {
            return false;
        }
        inner.draft["models"] = models;
        true
    }

    /// `onAvailableCommands`: the agent's commands, for the machine and for `cwd`.
    pub(crate) fn available_commands(&self, commands: &[Value], cwd: Option<&str>) -> bool {
        if !self.enabled {
            return false;
        }
        let mut inner = self.lock();
        if inner.draft["auth"]["status"] == "unauthenticated" {
            return false;
        }
        let commands = native_commands(commands);
        let skills = cwd.and_then(|cwd| inner.discovered_skills.get(cwd).cloned());
        let draft = &mut inner.draft;
        draft["slashCommands"] = commands.clone();
        if let Some(cwd) = cwd {
            let entries = draft["workspaceSnapshots"].clone();
            let known = find_workspace(&entries, cwd)
                .map_or_else(|| draft["skills"].clone(), |entry| entry["skills"].clone());
            let entry = workspace_entry(cwd, &now(), commands, skills, &known);
            draft["workspaceSnapshots"] = replace_workspace(&entries, cwd, entry);
        }
        true
    }

    /// `clearAccountMetadata` (`onSignedOut`, `onAuthRequired`): signed out, with nothing of the
    /// account kept. Answers the runtime modes before and after.
    pub(crate) fn clear_account(&self) -> Option<(Value, Value)> {
        if !self.enabled {
            return None;
        }
        let mut inner = self.lock();
        let previous_modes = inner.draft["supportedRuntimeModes"].clone();
        let mut auth = json!({ "status": "unauthenticated" });
        if self.uses_credentials {
            auth["type"] = json!(self.auth_type);
            auth["label"] = json!(self.auth_label);
        }
        let message = self.sign_in_message();
        let draft = &mut inner.draft;
        draft["auth"] = auth;
        draft["status"] = json!("warning");
        draft["message"] = json!(message);
        draft["checkedAt"] = json!(now());
        for key in ["models", "slashCommands", "skills", "workspaceSnapshots"] {
            draft[key] = json!([]);
        }
        draft["supportedRuntimeModes"] = modes(&MODES_WITHOUT_AUTO);
        draft["supportsTextGeneration"] = json!(false);
        inner.auth_revision += 1;
        inner.discovered_skills.clear();
        inner.workspace_commands.clear();
        inner.thinking.clear();
        inner.default_model = None;
        Some((previous_modes, modes(&MODES_WITHOUT_AUTO)))
    }
}

fn config_options(setup: &Value) -> Option<&[Value]> {
    setup["configOptions"].as_array().map(Vec::as_slice)
}

/// The model's config option: by id or category.
fn model_config(config: Option<&[Value]>) -> Option<&Value> {
    config?
        .iter()
        .find(|option| option["id"] == "model" || option["category"] == "model")
}

/// `sessionModelSlug`.
fn session_model_slug(setup: &Value) -> Option<String> {
    let current = match model_config(config_options(setup)) {
        Some(config) if config["type"] == "select" => config["currentValue"].as_str(),
        _ => setup["models"]["currentModelId"].as_str(),
    };
    current.filter(|slug| !slug.is_empty()).map(str::to_owned)
}

fn select_values(config: &Value) -> Vec<&str> {
    config["options"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| match entry.get("value") {
            Some(value) => vec![value],
            None => entry["options"]
                .as_array()
                .map(|group| group.iter().map(|option| &option["value"]).collect())
                .unwrap_or_default(),
        })
        .filter_map(Value::as_str)
        .collect()
}

/// `observeThinkingLevels`: a catalog probe sets the model's levels; a session's own update
/// merges into what is known, keeping its level when the levels still offer it.
fn observe_thinking(levels: &mut ThinkingLevels, config: Option<&[Value]>, authoritative: bool) {
    let Some(model) = model_config(config)
        .filter(|model| model["type"] == "select")
        .and_then(|model| model["currentValue"].as_str())
        .filter(|model| !model.is_empty())
    else {
        return;
    };
    let next = antigravity_thinking_config(config).cloned();
    if authoritative {
        levels.insert(model.to_owned(), next);
        return;
    }
    let merged = match (levels.get(model), next) {
        (None, _) | (Some(None), Some(_)) => return,
        (_, None) => None,
        (Some(Some(existing)), Some(mut next)) => {
            let current = existing["currentValue"].as_str().unwrap_or_default();
            if select_values(&next).contains(&current) {
                next["currentValue"] = json!(current);
            }
            Some(next)
        }
    };
    levels.insert(model.to_owned(), merged);
}

/// `thinkingCapabilities`: the levels as the model's one option, or none.
fn thinking_capabilities(config: Option<&Value>) -> Value {
    let descriptor = config.and_then(|config| {
        acp_provider_option_descriptors(Some(std::slice::from_ref(config)), None)
            .into_iter()
            .next()
    });
    match descriptor.and_then(|descriptor| serde_json::to_value(descriptor).ok()) {
        Some(descriptor) if descriptor["type"] == "select" => {
            json!({ "optionDescriptors": [descriptor] })
        }
        _ => json!({ "optionDescriptors": [] }),
    }
}

/// `buildAntigravityModelsFromSession`.
pub(crate) fn models_from_session(
    setup: &Value,
    thinking: &ThinkingLevels,
    default_model: Option<&str>,
    authoritative: bool,
) -> Vec<Value> {
    let config_options = config_options(setup);
    let config = model_config(config_options);
    let select = config.filter(|config| config["type"] == "select");
    let current = match select {
        Some(config) => config["currentValue"].as_str(),
        None => setup["models"]["currentModelId"].as_str(),
    };
    let entries: Vec<(String, String)> = match (config, select) {
        (Some(config), Some(_)) => config["options"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|entry| match entry.get("value") {
                Some(_) => vec![entry],
                None => entry["options"]
                    .as_array()
                    .map(|group| group.iter().collect())
                    .unwrap_or_default(),
            })
            .map(|entry| pair(&entry["value"], &entry["name"]))
            .collect(),
        (None, _) => setup["models"]["availableModels"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|model| pair(&model["modelId"], &model["name"]))
            .collect(),
        _ => Vec::new(),
    };
    let default = match default_model {
        Some(default) if entries.iter().any(|(value, _)| value == default) => Some(default),
        Some(_) => current,
        None if authoritative => current,
        None => None,
    };
    let current_thinking = antigravity_thinking_config(config_options);
    let mut seen: Vec<&str> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    let mut models = Vec::new();
    for (value, name) in &entries {
        if js_trim(value).is_empty() || seen.contains(&value.as_str()) {
            continue;
        }
        seen.push(value);
        let base = if js_trim(name).is_empty() {
            value
        } else {
            name
        };
        // The agent can list two ids under one name; the later ones are told apart.
        let label = if names.contains(&base.as_str()) {
            format!("{base} ({value})")
        } else {
            base.clone()
        };
        names.push(base);
        let observed = if authoritative && Some(value.as_str()) == current {
            current_thinking
        } else {
            thinking.get(value).and_then(Option::as_ref)
        };
        let mut model = Map::new();
        model.insert("slug".into(), json!(value));
        model.insert("name".into(), json!(label));
        model.insert("isCustom".into(), json!(false));
        if Some(value.as_str()) == default {
            model.insert("isDefault".into(), json!(true));
            model.insert("aliases".into(), json!([ANTIGRAVITY_DEFAULT_MODEL]));
        }
        model.insert("capabilities".into(), thinking_capabilities(observed));
        models.push(Value::Object(model));
    }
    models
}

fn pair(value: &Value, name: &Value) -> (String, String) {
    (
        value.as_str().unwrap_or_default().to_owned(),
        name.as_str().unwrap_or_default().to_owned(),
    )
}

/// `nativeCommands`: the agent's commands without blank or repeated names.
fn native_commands(commands: &[Value]) -> Value {
    let mut seen: Vec<&str> = Vec::new();
    let mut listed = Vec::new();
    for command in commands {
        let Some(name) = command["name"].as_str() else {
            continue;
        };
        if js_trim(name).is_empty() || seen.contains(&name) {
            continue;
        }
        seen.push(name);
        let mut entry = json!({ "name": name });
        let description = js_trim(command["description"].as_str().unwrap_or_default());
        if !description.is_empty() {
            entry["description"] = json!(description);
        }
        let hint = js_trim(command["input"]["hint"].as_str().unwrap_or_default());
        if !hint.is_empty() {
            entry["input"] = json!({ "hint": hint });
        }
        listed.push(entry);
    }
    Value::Array(listed)
}

/// `antigravityRuntimeModes`: Auto is offered only where the session lists agy's own.
fn runtime_modes(setup: &Value) -> Value {
    let auto = parse_session_mode_state(setup)
        .is_some_and(|state| state.available_modes.iter().any(|mode| mode.id == "auto"));
    modes(if auto {
        &MODES_WITH_AUTO
    } else {
        &MODES_WITHOUT_AUTO
    })
}

fn find_workspace<'a>(entries: &'a Value, cwd: &str) -> Option<&'a Value> {
    entries.as_array()?.iter().find(|entry| entry["cwd"] == cwd)
}

/// A folder's entry. Without a skill scan of its own it stays pending with the skills `known` for
/// it, those it had or the machine's, so the registry scans it.
fn workspace_entry(
    cwd: &str,
    now: &str,
    commands: Value,
    skills: Option<Value>,
    known: &Value,
) -> Value {
    let pending = skills.is_none();
    let skills = skills
        .or_else(|| known.is_array().then(|| known.clone()))
        .unwrap_or_else(|| json!([]));
    let mut entry =
        json!({ "cwd": cwd, "checkedAt": now, "slashCommands": commands, "skills": skills });
    if pending {
        entry["slashCommandsPending"] = json!(true);
    }
    entry
}

/// The entries without `cwd`'s, then `entry`, the last 32 kept.
fn replace_workspace(entries: &Value, cwd: &str, entry: Value) -> Value {
    let mut kept: Vec<Value> = entries
        .as_array()
        .into_iter()
        .flatten()
        .filter(|existing| existing["cwd"] != cwd)
        .cloned()
        .collect();
    kept.push(entry);
    let skip = kept.len().saturating_sub(MAX_WORKSPACE_SNAPSHOTS);
    Value::Array(kept.split_off(skip))
}

#[cfg(test)]
#[test]
fn fixed_regex_classifies_missing_installation_during_resolution() {
    let missing = |operation: &str, detail: &str| {
        Probe::Setup {
            operation: operation.to_owned(),
            detail: detail.to_owned(),
        }
        .missing_installation()
    };
    for phrase in [
        "NOT INSTALLED",
        "Missing",
        "incomplete",
        "changed on disk",
        "does not publish",
    ] {
        assert!(
            missing("resolve", &format!("runtime {phrase} here")),
            "{phrase}"
        );
    }
    for detail in [
        "",
        "runtime not yet installed",
        "runtime changed",
        "permission denied",
    ] {
        assert!(!missing("resolve", detail), "{detail}");
    }
    assert!(!missing("launch", "runtime missing"));
}

#[cfg(test)]
mod tests;
