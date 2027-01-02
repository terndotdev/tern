//! The server settings file, `userdata/settings.json`, as own mode keeps it.
//!
//! The file holds only what differs from the defaults, as upstream writes it.
//! The settings are the defaults recorded from upstream
//! (`baseline/settings-defaults.json`) with the file laid over them, read as
//! upstream reads them: comments and trailing commas allowed, the idle
//! compaction mode in both its fields, and a text generation selection whose
//! provider is off replaced by the first one that is on. Credentials live in
//! the secret store (`settings_secrets`): clients see them hidden
//! ([`Settings::for_client`]) and the bridge sees them filled in
//! ([`Settings::for_bridge`]). Own mode applies the changes tern makes,
//! exactly as upstream's `applyServerSettingsPatch` does, and refuses the rest
//! until a client needs them; `docs/server-orchestration.md` lists what is
//! left out.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use tern_protocol::server::{DEFAULT_WORKFLOW_AGENT_LIMIT, PreventSleep, WorkflowAutonomy};
use tern_protocol::usage::UsageModelPrices;
use tokio::sync::broadcast;

use super::{secrets, settings_secrets};
pub use tern_server_settings_secrets::{background_activity, limits};

mod google;
mod mcp_servers;
mod model_options;
pub mod new_thread_defaults;
mod shadows;
pub use shadows::CodexShadowHome;
mod source_control;
mod usage_prices;
pub mod workflow_agent_limit;
pub mod workflow_autonomy;

#[cfg(test)]
mod number_tests;

const DEFAULTS: &str = include_str!("baseline/settings-defaults.json");
const TEXT_GENERATION: &str = include_str!("baseline/text-generation.json");

/// Patch keys decoded as JSON. Usage price maps are decoded separately to preserve duplicate
/// rows for validation. Unknown keys are refused before any settings are written.
const APPLIED: &[&str] = &[
    "preventSleep",
    "promptSuggestionsEnabled",
    "setModelFavorites",
    "setModelOptions",
    "enableDeviceSupport",
    "enableAgentDeviceAccess",
    "enableAgentMacAppAccess",
    "deviceOnboardingCompleted",
    "autoResumeLimitedThreads",
    "snoozeLimitedThreads",
    "workflowsEnabled",
    "sourceControlHosts",
    "sourceControlWritingStyle",
    "sourceControlWriterModelSelection",
    "mcpServers",
    "customSkills",
    "customHooks",
    "defaultModelSelection",
    "fallbackModelSelection",
    "defaultRuntimeMode",
    "defaultThreadEnvMode",
    new_thread_defaults::ENFORCE_FOR_AGENTS,
    workflow_autonomy::SETTING,
    workflow_agent_limit::SETTING,
    limits::SETTLE.key,
    limits::IDLE_AGENTS.key,
    limits::CLAUDE_RETRY.key,
    limits::ANTIGRAVITY_SILENCE.key,
    limits::SILENCE_NOTICE.key,
    limits::WATCH_COMMENTS.key,
    limits::TERMINAL_SCROLLBACK.key,
    background_activity::PROVIDER_CHECKS,
    background_activity::GIT_FETCH,
];
/// The keys of `APPLIED` that are booleans written as they come (`device.configure` writes them).
const FLAGS: &[&str] = &[
    "enableDeviceSupport",
    "enableAgentDeviceAccess",
    "enableAgentMacAppAccess",
    "deviceOnboardingCompleted",
    "autoResumeLimitedThreads",
    "snoozeLimitedThreads",
    "workflowsEnabled",
];

/// The maps that hold a project's overrides: the entry itself, and the
/// per-setting maps upstream still writes beside it
/// (`deriveLegacyProjectOverrides`).
const PROJECT_OVERRIDE_MAPS: &[&str] = &[
    "projectSettingsOverrides",
    "projectScriptOverrides",
    "projectAutoPullOverrides",
    "projectAgentBrowserAccessOverrides",
];

/// How long the file must stay quiet before a change on disk is read, since
/// one save can arrive as several events, as upstream waits too.
const SETTLE: Duration = Duration::from_millis(100);

pub struct Settings {
    path: PathBuf,
    /// Upstream's secret store beside the file, which holds the credentials settings name.
    secrets_dir: PathBuf,
    defaults: Map<String, Value>,
    local_provider_defaults: bool,
    /// Readers see only complete snapshots, even if a writer unwinds.
    saved: tokio::sync::watch::Sender<Value>,
    /// Serialize synchronous reloads with writes. Poison blocks any further commit.
    commit: Mutex<()>,
    changes: broadcast::Sender<Value>,
    writing: tokio::sync::Mutex<()>,
}

/// `server.updateSettings`'s input.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateInput {
    #[serde(default)]
    patch: usage_prices::Patch,
    #[serde(default)]
    provider_instance_mutation: Option<Mutation>,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
enum Mutation {
    Create {
        #[serde(rename = "instanceId")]
        instance_id: String,
        instance: Value,
    },
    Upsert {
        #[serde(rename = "instanceId")]
        instance_id: String,
        instance: Value,
    },
    AllowUsageAccessIfUnchanged {
        #[serde(rename = "instanceId")]
        instance_id: String,
        driver: String,
        // Required even for an absent entry (explicit null).
        expected: Value,
    },
    Remove {
        #[serde(rename = "instanceId")]
        instance_id: String,
    },
}

#[derive(Deserialize)]
struct FavoriteChange {
    provider: String,
    model: String,
    favorite: bool,
}

impl Settings {
    /// Reads the file at `path`, which may not exist yet.
    pub fn open(path: impl Into<PathBuf>) -> Arc<Self> {
        Self::open_with_local_provider_defaults(path, false)
    }

    /// Desktop-owned servers use the user's agy when a Google instance leaves its mode unset.
    pub fn open_with_local_provider_defaults(
        path: impl Into<PathBuf>,
        local_provider_defaults: bool,
    ) -> Arc<Self> {
        let path = path.into();
        let mut defaults = match serde_json::from_str(DEFAULTS) {
            Ok(Value::Object(defaults)) => defaults,
            _ => unreachable!("the recorded defaults are an object"),
        };
        // The baseline's full-access is an upstream default. An existing
        // tern install with no saved mode should still inherit a recent
        // thread's permissions, so only an explicit setting fixes the mode.
        defaults.remove("defaultRuntimeMode");
        defaults.insert("preventSleep".to_owned(), json!(PreventSleep::default()));
        // tern's own setting, so the recorded defaults lack it. Clients tell by it that this
        // server takes `setModelOptions`.
        defaults.insert(model_options::SETTING.to_owned(), json!({}));
        // Also tern's own. Its presence tells clients this server can hold agents to the
        // new-thread defaults.
        defaults.insert(
            new_thread_defaults::ENFORCE_FOR_AGENTS.to_owned(),
            json!(false),
        );
        // Also tern's own. Its presence tells clients that this server can let workflows go further
        // by themselves.
        defaults.insert(
            workflow_autonomy::SETTING.to_owned(),
            json!(WorkflowAutonomy::default()),
        );
        // Also tern's own. Its presence tells clients that the number can be set here.
        defaults.insert(
            workflow_agent_limit::SETTING.to_owned(),
            json!(DEFAULT_WORKFLOW_AGENT_LIMIT),
        );
        for number in limits::ALL {
            defaults.insert(number.key.to_owned(), json!(number.limit.default));
        }
        let secrets_dir = secrets::dir(path.parent().unwrap_or(Path::new(".")));
        let mut file = read(&path);
        let settings = Arc::new(Self {
            path,
            secrets_dir,
            defaults,
            local_provider_defaults,
            saved: tokio::sync::watch::channel(Value::Null).0,
            commit: Mutex::new(()),
            changes: broadcast::channel(16).0,
            writing: tokio::sync::Mutex::new(()),
        });
        if let Ok(stored) = &mut file {
            settings.move_inline_secrets(stored);
        }
        settings
            .saved
            .send_replace(settings.effective(&file.unwrap_or_default()));
        settings
    }

    /// Applies the startup default to an effective provider entry, including built-in entries
    /// synthesized by the registry. The saved file keeps the settings the user supplied.
    pub fn apply_provider_defaults(&self, instance: &mut Value) {
        if self.local_provider_defaults
            && instance["driver"] == "antigravity"
            && instance["config"].get("setupMode").is_none()
        {
            let config = &mut instance["config"];
            if !config.is_object() {
                *config = json!({});
            }
            config["setupMode"] = json!("existing");
        }
    }

    /// Moves credentials the file holds inline to the secret store and writes the file without
    /// them, as upstream does when it reads the file. A value that cannot be stored stays.
    fn move_inline_secrets(&self, stored: &mut Map<String, Value>) {
        let mut changes = Vec::new();
        let moved =
            settings_secrets::move_inline(&Value::Object(stored.clone()), &mut |name, value| {
                changes.push(settings_secrets::Change::Write {
                    name: name.into(),
                    value: value.into(),
                });
                true
            });
        let Some(Value::Object(moved)) = moved else {
            return;
        };
        match self.save(&moved, &changes) {
            Ok(()) => *stored = moved,
            Err((operation, cause)) => {
                tracing::warn!(operation,%cause,"cannot move inline settings secrets")
            }
        }
    }

    /// The value the secret store holds for `name`, as text.
    fn stored_secret(&self, name: &str) -> Option<String> {
        match secrets::get(&self.secrets_dir, name) {
            Ok(Some(bytes)) => Some(String::from_utf8_lossy(&bytes).into_owned()),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, "cannot read a settings secret");
                None
            }
        }
    }

    /// `settings` as the bridge reads them: each saved credential filled in.
    pub fn for_bridge(&self, settings: &Value) -> Value {
        settings_secrets::materialize(settings, &|name| self.stored_secret(name))
    }

    /// `settings` as a client sees them: credentials hidden, as upstream answers tern.
    pub fn for_client(&self, settings: &Value) -> Value {
        settings_secrets::redact(&self.for_bridge(settings))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The settings as clients see them.
    pub fn current(&self) -> Value {
        self.saved.borrow().clone()
    }

    fn effective(&self, file: &Map<String, Value>) -> Value {
        let mut settings = self.file_settings(file);
        self.project_shadows(&mut settings);
        settings[workflow_autonomy::SETTING] = json!(workflow_autonomy::kept(&self.secrets_dir));
        settings
    }

    // Only physical settings participate in secret reconciliation and writes.
    fn file_settings(&self, file: &Map<String, Value>) -> Value {
        let mut settings = Value::Object(self.defaults.clone());
        merge(&mut settings, &Value::Object(file.clone()));
        if let Some(Value::Object(instances)) = settings.get_mut("providerInstances") {
            for instance in instances.values_mut() {
                fold_enabled(instance);
            }
        }
        // A hand-edited or newer value must not silently enable inhibition.
        if serde_json::from_value::<PreventSleep>(settings["preventSleep"].clone()).is_err() {
            settings["preventSleep"] = json!(PreventSleep::Off);
        }
        // What the file says of it means nothing.
        settings[workflow_autonomy::SETTING] = json!(WorkflowAutonomy::default());
        settings[workflow_agent_limit::SETTING] = json!(workflow_agent_limit::of(&settings));
        for number in limits::ALL {
            settings[number.key] = json!(number.of(&settings));
        }
        background_activity::say(&mut settings);
        idle_compaction(file, &mut settings);
        source_control::normalize_writing(&mut settings);
        usage_prices::normalize(&mut settings);
        resolve_text_generation(&mut settings);
        settings
    }

    /// The settings after each change, from the moment of subscribing.
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.changes.subscribe()
    }

    /// Applies `server.updateSettings`. The error is a `ServerSettingsError`
    /// as upstream encodes it.
    pub async fn update(&self, input: &Value) -> Result<Value, Value> {
        let input = UpdateInput::deserialize(input)
            .map_err(|cause| self.error("normalize", Some(cause.to_string()), None))?;
        self.update_inner(input, None).await
    }

    /// Decode the original RPC payload so duplicate model rows can be detected.
    pub async fn update_rpc(&self, input: &str) -> Result<Value, Value> {
        // The socket's scope check reads named fields in this object.
        if !input.trim_start().starts_with('{') {
            return Err(self.error(
                "normalize",
                Some("The settings request must be an object.".into()),
                None,
            ));
        }
        let input = serde_json::from_str(input)
            .map_err(|cause| self.error("normalize", Some(cause.to_string()), None))?;
        self.update_inner(input, None).await
    }

    /// The current user prices, with mappings resolved to the terminal model for summaries.
    pub fn usage_pricing(settings: &Value) -> UsageModelPrices {
        usage_prices::for_summary(settings)
    }

    /// Saves a GitHub App session only if its predecessor is still current.
    pub async fn replace_github_session(
        &self,
        expected: Option<&str>,
        session: Option<&str>,
    ) -> Result<bool, Value> {
        let patch = json!({"patch": {"sourceControlHosts": {"github": {
            "signIns": {"github.com": session.unwrap_or_default()}
        }}}});
        let input = UpdateInput::deserialize(&patch)
            .map_err(|cause| self.error("normalize", Some(cause.to_string()), None))?;
        self.update_inner(input, Some(expected))
            .await
            .map(|v| !v.is_null())
    }

    /// Reads just the server-owned GitHub App session from the existing secret store.
    pub fn github_session(&self) -> Option<String> {
        self.session_from(&self.current())
    }

    fn session_from(&self, current: &Value) -> Option<String> {
        let saved = current["sourceControlHosts"]["github"]["signIns"]["github.com"]
            .as_str()
            .filter(|value| !value.is_empty())?;
        let scoped = json!({"sourceControlHosts": {"github": {"signIns": {"github.com": saved}}}});
        self.for_bridge(&scoped)["sourceControlHosts"]["github"]["signIns"]["github.com"]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    }

    async fn update_inner(
        &self,
        input: UpdateInput,
        github_session: Option<Option<&str>>,
    ) -> Result<Value, Value> {
        let _writing = self.writing.lock().await;
        let _commit = self.lock_commit()?;
        self.update_locked(input, github_session)
    }

    fn update_locked(
        &self,
        input: UpdateInput,
        github_session: Option<Option<&str>>,
    ) -> Result<Value, Value> {
        // Read again first, so an edit made on disk since is kept.
        let file = read(&self.path);
        let mut file = file.map_err(|cause| self.error("read-file", Some(cause), None))?;
        if let Some(key) = input
            .patch
            .other
            .keys()
            .find(|key| !APPLIED.contains(&key.as_str()))
        {
            return Err(self.error(
                "normalize",
                Some(format!("tern-server does not apply {key} yet")),
                None,
            ));
        }
        if let Some(mutation) = &input.provider_instance_mutation
            && let Some(id) = shadows::check_mutation(mutation)?
        {
            if !input.patch.is_empty() {
                return Err(shadows::conflict());
            }
            return self.remove_shadow(&file, id);
        }
        let current = self.file_settings(&file);
        if let Some(expected) = github_session
            && self.session_from(&current).as_deref() != expected
        {
            return Ok(Value::Null);
        }
        let invalid = |cause: &str| self.error("normalize", Some(cause.to_owned()), None);
        for (key, value) in input.patch.apply(&current).map_err(invalid)? {
            self.set(&mut file, key, value);
        }
        let patch = input.patch.other;
        for (key, value) in new_thread_defaults::changes(&patch).map_err(invalid)? {
            // Unset scalar defaults are omitted from the wire.
            if matches!(key, "defaultThreadEnvMode" | "defaultRuntimeMode") && value.is_null() {
                file.remove(key);
            } else {
                self.set(&mut file, key, value);
            }
        }
        if let Some(enforce) = new_thread_defaults::enforcement(&patch).map_err(invalid)? {
            self.set(
                &mut file,
                new_thread_defaults::ENFORCE_FOR_AGENTS,
                json!(enforce),
            );
        }
        if let Some(patch) = patch.get("sourceControlHosts") {
            let hosts = source_control::hosts(
                &current["sourceControlHosts"],
                patch,
                github_session.is_some(),
            )
            .map_err(invalid)?;
            self.set(&mut file, "sourceControlHosts", hosts);
        }
        if let Some(patch) = patch.get("sourceControlWritingStyle") {
            let style = source_control::writing(&current["sourceControlWritingStyle"], patch)
                .map_err(invalid)?;
            self.set(&mut file, "sourceControlWritingStyle", style);
        }
        if let Some(model) = patch.get("sourceControlWriterModelSelection") {
            source_control::model(model).map_err(invalid)?;
            self.set(
                &mut file,
                "sourceControlWriterModelSelection",
                model.clone(),
            );
        }

        // Each replaces its entries whole, by name or id, by its own rules.
        type Entries = fn(&Value, &Value) -> Result<Value, String>;
        for (key, apply) in [
            ("mcpServers", mcp_servers::servers as Entries),
            ("customSkills", tern_protocol::skills::apply_patch),
            ("customHooks", tern_protocol::hooks::apply_patch),
        ] {
            if let Some(patch) = patch.get(key) {
                let entries = apply(&current[key], patch).map_err(|cause| invalid(&cause))?;
                self.set(&mut file, key, entries);
            }
        }

        if let Some(value) = patch.get("preventSleep") {
            let mode: PreventSleep = serde_json::from_value(value.clone())
                .map_err(|_| invalid("preventSleep must be off, pluggedIn or always"))?;
            self.set(&mut file, "preventSleep", json!(mode));
        }
        if let Some(limit) = patch.get(workflow_agent_limit::SETTING) {
            let limit = workflow_agent_limit::checked(limit).map_err(|cause| invalid(&cause))?;
            self.set(&mut file, workflow_agent_limit::SETTING, json!(limit));
        }
        for number in limits::ALL {
            if let Some(asked) = patch.get(number.key) {
                let asked = number.checked(asked).map_err(|cause| invalid(&cause))?;
                self.set(&mut file, number.key, asked);
            }
        }
        for (key, value) in
            background_activity::changes(&current, &patch).map_err(|cause| invalid(&cause))?
        {
            self.set(&mut file, key, value);
        }
        if let Some(enabled) = patch.get("promptSuggestionsEnabled") {
            self.set(&mut file, "promptSuggestionsEnabled", enabled.clone());
        }
        for key in FLAGS {
            match patch.get(*key) {
                None => {}
                Some(Value::Bool(value)) => self.set(&mut file, key, Value::Bool(*value)),
                Some(_) => {
                    return Err(self.error(
                        "normalize",
                        Some(format!("{key} must be a boolean")),
                        None,
                    ));
                }
            }
        }
        if let Some(changes) = patch.get("setModelFavorites") {
            let changes: Vec<FavoriteChange> = serde_json::from_value(changes.clone())
                .map_err(|cause| self.error("normalize", Some(cause.to_string()), None))?;
            let favorites = apply_favorites(&current["favorites"], &changes);
            self.set(&mut file, "favorites", favorites);
        }
        if let Some(changes) = patch.get("setModelOptions") {
            let options =
                model_options::apply(&current[model_options::SETTING], changes).map_err(invalid)?;
            self.set(&mut file, model_options::SETTING, options);
        }
        if let Some(mutation) = input.provider_instance_mutation {
            let instances = current["providerInstances"]
                .as_object()
                .cloned()
                .unwrap_or_default();
            let mut stored = match file.remove("providerInstances") {
                Some(Value::Object(stored)) => stored,
                _ => Map::new(),
            };
            let create = matches!(mutation, Mutation::Create { .. });
            match mutation {
                Mutation::Create {
                    instance_id,
                    instance,
                }
                | Mutation::Upsert {
                    instance_id,
                    instance,
                } => {
                    let previous = instances.get(&instance_id);
                    // Older clients can reuse a name-derived ID after removal.
                    // Preserve existing entries and the built-in default profile.
                    let new_google = instance["driver"] == "antigravity"
                        && instance_id != "antigravity"
                        && previous.is_none_or(|old| old["driver"] != "antigravity");
                    if (create && previous.is_some())
                        || (new_google && !google_profile_available(&self.path, &instance_id))
                    {
                        return Err(self.error(
                            "create-provider-instance",
                            None,
                            Some(&instance_id),
                        ));
                    }
                    stored.insert(instance_id, instance);
                }
                Mutation::AllowUsageAccessIfUnchanged {
                    instance_id,
                    driver,
                    expected,
                } => {
                    // Compare what the client saw, but edit the server's own
                    // entry so no redacted or caller-supplied fields replace it.
                    let shown = self.for_client(&current);
                    let matches = match shown["providerInstances"].get(&instance_id) {
                        Some(entry) => {
                            expected.is_object()
                                && entry == &expected
                                && entry["driver"] == driver
                                && entry["usageAccess"].is_null()
                        }
                        None => expected.is_null() && instance_id == driver,
                    };
                    if !matches
                        || driver.is_empty()
                        || !project_provider_instance_enabled(&current, None, &instance_id)
                    {
                        return Err(json!({"_tag": "ProviderInstanceConflict"}));
                    }
                    let entry = stored
                        .entry(instance_id)
                        .or_insert_with(|| json!({"driver": driver}));
                    entry["usageAccess"] = json!("allowed");
                }
                Mutation::Remove { instance_id } => {
                    stored.remove(&instance_id);
                }
            }
            for instance in stored.values_mut() {
                fold_enabled(instance);
            }
            self.set(&mut file, "providerInstances", Value::Object(stored));
        }

        // Credentials move to the secret store; the file keeps only that one is saved.
        let (stored, mut changes) = settings_secrets::persist(&current, &Value::Object(file));
        let (stored, mcp_changes) = settings_secrets::persist_mcp(&current, &stored);
        changes.extend(mcp_changes);
        let autonomy = patch
            .get(workflow_autonomy::SETTING)
            .map(|patch| {
                workflow_autonomy::changed(workflow_autonomy::kept(&self.secrets_dir), patch)
            })
            .transpose()
            .map_err(|cause| invalid(&cause))?;
        changes.extend(autonomy.map(workflow_autonomy::keeping));
        let Value::Object(file) = stored else {
            unreachable!("settings stay an object")
        };
        let mut settings = self.effective(&file);
        if let Some(autonomy) = autonomy {
            settings[workflow_autonomy::SETTING] = json!(autonomy);
        }
        self.save(&file, &changes)
            .map_err(|(operation, cause)| self.error(operation, Some(cause), None))?;
        self.publish(settings.clone());
        Ok(settings)
    }

    /// Drops a deleted project's overrides, as upstream's project delete
    /// does (`deletedProjectOverridePatch`): the entry goes, with the
    /// per-setting maps upstream derives from it, unless it keeps a worktree
    /// cleanup rule for the project's deleted threads, which then stays with
    /// no provider instances. Best effort, as upstream: a failure is logged
    /// and the delete stands.
    pub async fn clear_project_overrides(&self, project_id: &str) {
        let _writing = self.writing.lock().await;
        let Ok(_commit) = self.lock_commit() else {
            tracing::error!("Cannot clear project overrides. Restart the server and retry.");
            return;
        };
        let mut file = match read(&self.path) {
            Ok(file) => file,
            Err(cause) => {
                tracing::warn!(
                    project_id,
                    cause,
                    "cannot clear a deleted project's overrides"
                );
                return;
            }
        };
        let keeps_cleanup = file
            .get("projectSettingsOverrides")
            .and_then(|overrides| overrides.get(project_id))
            .is_some_and(|entry| entry.get("worktreeCleanup").is_some());
        let mut changed = false;
        if keeps_cleanup {
            let entry = &mut file["projectSettingsOverrides"][project_id];
            if entry.get("providerInstances") != Some(&json!({})) {
                entry["providerInstances"] = json!({});
                changed = true;
            }
        } else {
            for key in PROJECT_OVERRIDE_MAPS {
                let Some(Value::Object(map)) = file.get_mut(*key) else {
                    continue;
                };
                if map.remove(project_id).is_none() {
                    continue;
                }
                changed = true;
                if map.is_empty() {
                    file.remove(*key);
                }
            }
        }
        if !changed {
            return;
        }
        if let Err(cause) = write(&self.path, &file) {
            tracing::warn!(project_id, %cause, "cannot clear a deleted project's overrides");
            return;
        }
        self.publish(self.effective(&file));
    }

    /// Reads the file again after a change on disk, and tells subscribers
    /// when the settings changed.
    pub fn reload(&self) {
        if let Err(error) = self.try_reload() {
            tracing::warn!(operation = %error["operation"], "Cannot reload settings. Keeping the last saved settings. Check the file and restart the server.");
        }
    }

    fn try_reload(&self) -> Result<(), Value> {
        let _commit = self.lock_commit()?;
        let file = read(&self.path).map_err(|cause| self.error("read-file", Some(cause), None))?;
        self.publish(self.effective(&file));
        Ok(())
    }

    fn lock_commit(&self) -> Result<std::sync::MutexGuard<'_, ()>, Value> {
        self.commit.lock().map_err(|_| self.error("read-file", Some(
            "Settings lock poisoned. Restart the server to reload the saved settings before retrying.".into()),None))
    }

    fn save(
        &self,
        file: &Map<String, Value>,
        changes: &[settings_secrets::Change],
    ) -> Result<(), (&'static str, String)> {
        let undo = self.apply_secret_changes(changes)?;
        if let Err(cause) = write(&self.path, file) {
            self.undo_secret_changes(undo);
            return Err(("write-file", cause.to_string()));
        }
        Ok(())
    }

    /// Follows changes other programs make to the file until the returned
    /// watcher is dropped.
    pub fn watch(self: &Arc<Self>) -> notify::Result<notify::RecommendedWatcher> {
        use notify::Watcher;
        let dir = self.path.parent().unwrap_or(Path::new(".")).to_owned();
        std::fs::create_dir_all(&dir).map_err(notify::Error::io)?;
        let name = self.path.file_name().map(ToOwned::to_owned);
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event
                    && event
                        .paths
                        .iter()
                        .any(|path| path.file_name() == name.as_deref())
                {
                    let _ = sender.send(());
                }
            })?;
        watcher.watch(&dir, notify::RecursiveMode::NonRecursive)?;
        let settings = Arc::downgrade(self);
        tokio::spawn(async move {
            while events.recv().await.is_some() {
                // Wait for the burst to end.
                while let Ok(Some(())) = tokio::time::timeout(SETTLE, events.recv()).await {}
                let Some(settings) = settings.upgrade() else {
                    return;
                };
                let _writing = settings.writing.lock().await;
                settings.reload();
            }
        });
        Ok(watcher)
    }

    /// Applies a write's secret changes, and returns what each slot held before, so a write
    /// that fails later puts them back. A change that fails puts back those before it.
    #[allow(clippy::type_complexity)]
    fn apply_secret_changes(
        &self,
        changes: &[settings_secrets::Change],
    ) -> Result<Vec<(String, Option<Vec<u8>>)>, (&'static str, String)> {
        // Every copy reads its source before anything is written or removed, as upstream's do,
        // so a rename that swaps two names, or drops the old one, still moves both values.
        let mut copied: HashMap<&str, Option<Vec<u8>>> = HashMap::new();
        for change in changes {
            if let settings_secrets::Change::Copy { name, from } = change {
                let source = secrets::get(&self.secrets_dir, from)
                    .map_err(|error| ("read-secret", error.to_string()))?;
                copied.insert(name, source);
            }
        }
        let mut applied = Vec::new();
        for change in changes {
            let name = change.name();
            let previous = match secrets::get(&self.secrets_dir, name) {
                Ok(previous) => previous,
                Err(error) => {
                    self.undo_secret_changes(applied);
                    return Err(("read-secret", error.to_string()));
                }
            };
            applied.push((name.to_owned(), previous));
            let done = match change {
                settings_secrets::Change::Write { value, .. } => {
                    secrets::set(&self.secrets_dir, name, value.as_bytes())
                        .map_err(|error| ("write-secret", error.to_string()))
                }
                settings_secrets::Change::Copy { .. } => {
                    match copied.get(name).cloned().flatten() {
                        Some(value) => secrets::set(&self.secrets_dir, name, &value)
                            .map_err(|error| ("write-secret", error.to_string())),
                        // With nothing to copy the slot is cleared, as upstream's is: what it held
                        // belonged to the replaced variable.
                        None => secrets::remove(&self.secrets_dir, name)
                            .map_err(|error| ("remove-secret", error.to_string())),
                    }
                }
                settings_secrets::Change::Remove { .. } => secrets::remove(&self.secrets_dir, name)
                    .map_err(|error| ("remove-secret", error.to_string())),
            };
            if let Err(error) = done {
                self.undo_secret_changes(applied);
                return Err(error);
            }
        }
        Ok(applied)
    }

    fn undo_secret_changes(&self, applied: Vec<(String, Option<Vec<u8>>)>) {
        for (name, previous) in applied.into_iter().rev() {
            let undone = match previous {
                Some(value) => secrets::set(&self.secrets_dir, &name, &value),
                None => secrets::remove(&self.secrets_dir, &name),
            };
            if let Err(cause) = undone {
                tracing::warn!(%cause, "failed to roll back settings secret");
            }
        }
    }

    fn publish(&self, settings: Value) {
        if *self.saved.borrow() != settings {
            self.saved.send_replace(settings.clone());
            let _ = self.changes.send(settings);
        }
    }

    /// Stores `value` under `key` in the file, or drops the key when the
    /// value is the default, as upstream strips defaults before it writes.
    fn set(&self, file: &mut Map<String, Value>, key: &str, value: Value) {
        if self.defaults.get(key) == Some(&value) {
            file.remove(key);
        } else {
            file.insert(key.to_owned(), value);
        }
    }

    fn error(&self, operation: &str, cause: Option<String>, instance: Option<&str>) -> Value {
        let mut error = json!({
            "_tag": "ServerSettingsError",
            "settingsPath": self.path,
            "operation": operation,
        });
        if let Some(instance) = instance {
            error["providerInstanceId"] = json!(instance);
        }
        if let Some(cause) = cause {
            error["cause"] = json!(cause);
        }
        error
    }
}

/// Match the profile key in server-providers' antigravity::settings::instance_directories.
/// Only a missing path is available. Never follow a link or open a previous sign-in.
fn google_profile_available(settings: &Path, id: &str) -> bool {
    let Some(state) = settings.parent() else {
        return false;
    };
    let mut path = state.to_owned();
    for component in ["providers", "antigravity"] {
        path.push(component);
        match path.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
            _ => return false,
        }
    }
    path.push(tern_server_wire::encoding::sha256_hex(id.as_bytes()));
    matches!(path.symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

/// The file's settings, `{}` when it does not exist.
pub fn read(path: &Path) -> Result<Map<String, Value>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(error.to_string()),
    };
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str(&lenient(&text)) {
        Ok(Value::Object(file)) => Ok(file),
        Ok(_) => Err("settings.json does not hold an object".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// The file as plain JSON: upstream's reader (`fromLenientJson`) allows comments and a comma
/// before a closing bracket, which this drops outside strings.
fn lenient(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            plain.push(c);
            if c == '\\' {
                if let Some(escaped) = chars.next() {
                    plain.push(escaped);
                }
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                plain.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                while chars.peek().is_some_and(|&next| next != '\n') {
                    chars.next();
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = '\0';
                for next in chars.by_ref() {
                    if last == '*' && next == '/' {
                        break;
                    }
                    last = next;
                }
                plain.push(' ');
            }
            ',' => {
                let rest: String = chars.clone().collect();
                let after = lenient_skip(&rest);
                if !matches!(after.chars().next(), Some('}' | ']')) {
                    plain.push(c);
                }
            }
            c => plain.push(c),
        }
    }
    plain
}

/// `text` past whitespace and comments.
fn lenient_skip(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        if let Some(rest) = text.strip_prefix("//") {
            text = rest.split_once('\n').map_or("", |(_, rest)| rest);
        } else if let Some(rest) = text.strip_prefix("/*") {
            text = rest.split_once("*/").map_or("", |(_, rest)| rest);
        } else {
            return text;
        }
    }
}

/// `withIdleCompaction(settings, globalIdleCompaction(settings))`: a file from before the mode
/// kept it in `compactIdleThreads`, as a boolean or the mode; both fields show the mode.
fn idle_compaction(file: &Map<String, Value>, settings: &mut Value) {
    let mode = match (file.get("idleCompaction"), file.get("compactIdleThreads")) {
        (Some(Value::String(mode)), _) | (_, Some(Value::String(mode))) => mode.clone(),
        (_, Some(Value::Bool(true))) => "beforeCacheExpires".to_owned(),
        _ => "onReturn".to_owned(),
    };
    settings["compactIdleThreads"] = json!(mode == "beforeCacheExpires");
    settings["idleCompaction"] = json!(mode);
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TextGenerationTable {
    fallback_drivers: Vec<String>,
    default_models: Map<String, Value>,
    disabled_without_config: Vec<String>,
    default_instances_enabled: Vec<String>,
}

fn text_generation_table() -> &'static TextGenerationTable {
    static TABLE: std::sync::OnceLock<TextGenerationTable> = std::sync::OnceLock::new();
    #[expect(
        clippy::expect_used,
        reason = "bundled_text_generation_decode checks this exact included JSON against the same type"
    )]
    let table = TABLE
        .get_or_init(|| serde_json::from_str(TEXT_GENERATION).expect("the recorded table reads"));
    table
}

/// `resolveProviderInstanceEnabled`.
fn instance_enabled(instance: &Value) -> bool {
    let config_enabled = instance["config"]["enabled"].as_bool();
    let enabled = instance["enabled"].as_bool();
    if enabled == Some(false) || config_enabled == Some(false) {
        return false;
    }
    enabled.or(config_enabled).unwrap_or_else(|| {
        let driver = instance["driver"].as_str().unwrap_or_default();
        !text_generation_table()
            .disabled_without_config
            .iter()
            .any(|disabled| disabled == driver)
    })
}

/// `resolveTextGenerationSelectionEnabled`: whether the text generator or provider instance a
/// selection names is on, for a project when `project_id` names one.
pub fn text_generation_selection_enabled(
    settings: &Value,
    project_id: Option<&str>,
    instance_id: &str,
) -> bool {
    if let Some(generator) = settings["textGenerators"].get(instance_id) {
        // `enabled` decodes to true when the file leaves it out.
        return generator["enabled"] != false;
    }
    project_provider_instance_enabled(settings, project_id, instance_id)
}

/// `resolveProjectProviderInstanceEnabled`: whether provider instance `instance_id` is on, for
/// a project when `project_id` names one.
pub fn project_provider_instance_enabled(
    settings: &Value,
    project_id: Option<&str>,
    instance_id: &str,
) -> bool {
    let project_override = project_id.and_then(|project| {
        settings["projectSettingsOverrides"][project]["providerInstances"][instance_id]["enabled"]
            .as_bool()
    });
    if let Some(enabled) = project_override {
        return enabled;
    }
    match settings["providerInstances"].get(instance_id) {
        Some(instance) => instance_enabled(instance),
        None => text_generation_table()
            .default_instances_enabled
            .iter()
            .any(|id| id == instance_id),
    }
}

/// `fallbackTextGenerationModelSelection`: the first selection `is_enabled(instance, driver,
/// model)` takes, over every driver's default instance and then the configured instances, each
/// with its driver's text generation model; the thread default's custom model comes first on its
/// own instance.
pub fn fallback_text_generation_selection(
    provider_instances: &Value,
    default_selection: &Value,
    is_enabled: &dyn Fn(&str, &str, &str) -> bool,
) -> Option<Value> {
    let table = text_generation_table();
    let instances = provider_instances.as_object().cloned().unwrap_or_default();
    let candidates = table
        .fallback_drivers
        .iter()
        .map(|driver| (driver.clone(), driver.clone()))
        .chain(instances.iter().filter_map(|(id, instance)| {
            let driver = instance["driver"].as_str()?;
            table
                .fallback_drivers
                .iter()
                .any(|fallback| fallback == driver)
                .then(|| (id.clone(), driver.to_owned()))
        }));
    for (instance_id, driver) in candidates {
        let custom = default_selection["instanceId"] == instance_id.as_str()
            && instances
                .get(&instance_id)
                .and_then(|instance| instance["config"]["customModels"].as_array())
                .is_some_and(|models| {
                    models.iter().any(|model| {
                        let slug = model.as_str().or_else(|| model["slug"].as_str());
                        slug.map(str::trim).filter(|slug| !slug.is_empty())
                            == default_selection["model"].as_str()
                    })
                });
        let driver_default = json!({
            "instanceId": instance_id,
            "model": table.default_models.get(&driver).cloned().unwrap_or(Value::Null),
        });
        let selections = if custom {
            vec![default_selection.clone(), driver_default]
        } else {
            vec![driver_default]
        };
        for selection in selections {
            if is_enabled(
                &instance_id,
                &driver,
                selection["model"].as_str().unwrap_or_default(),
            ) {
                return Some(selection);
            }
        }
    }
    None
}

/// `resolveTextGenerationProvider`, which upstream applies to every settings value it hands
/// out: a selection whose provider is off gives way to the first provider that is on
/// (`fallbackTextGenerationModelSelection`), and stays when none is.
fn resolve_text_generation(settings: &mut Value) {
    let table = text_generation_table();
    let selection = &settings["textGenerationModelSelection"];
    let Some(selected) = selection["instanceId"].as_str() else {
        return;
    };
    // A missing server-owned account must never silently select Direct.
    if shadows::reserved(selected) {
        return;
    }
    let instances = settings["providerInstances"].clone();
    let selected_enabled = match settings["textGenerators"].get(selected) {
        // `enabled` decodes to true when the file leaves it out.
        Some(generator) => generator["enabled"] != false,
        None => match instances.get(selected) {
            Some(instance) => instance_enabled(instance),
            None => table
                .default_instances_enabled
                .iter()
                .any(|id| id == selected),
        },
    };
    if selected_enabled {
        return;
    }
    let enabled = |instance_id: &str, driver: &str, _model: &str| match instances.get(instance_id) {
        Some(instance) => instance_enabled(instance),
        None => instance_enabled(&json!({ "driver": driver, "config": {} })),
    };
    if let Some(fallback) =
        fallback_text_generation_selection(&instances, &settings["defaultModelSelection"], &enabled)
    {
        settings["textGenerationModelSelection"] = fallback;
    }
}

/// Writes the file as upstream does: two-space JSON and a newline, through a
/// temporary file renamed over it, so a reader never sees half of it.
fn write(path: &Path, file: &Map<String, Value>) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut text = serde_json::to_string_pretty(file)?;
    text.push('\n');
    let temporary = dir.join(format!(".settings.json.{}.tmp", uuid::Uuid::new_v4()));
    let mut handle = std::fs::File::create_new(&temporary)?;
    let result = (|| {
        handle.write_all(text.as_bytes())?;
        handle.sync_all()?;
        drop(handle);
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// Lays `over` on `base`: objects merge key by key, anything else replaces. A model selection
/// (an object with `instanceId`) replaces too, since its schema decodes it whole and its
/// `options` have no default.
fn merge(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) if !over.contains_key("instanceId") => {
            for (key, value) in over {
                match base.get_mut(key) {
                    Some(existing) => merge(existing, value),
                    None => {
                        base.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (base, over) => *base = over.clone(),
    }
}

/// Upstream's `foldProviderInstanceEnabledFlags`: an `enabled` flag inside an
/// instance's config moves up to the instance, and either flag set to false
/// wins.
fn fold_enabled(instance: &mut Value) {
    let Some(instance) = instance.as_object_mut() else {
        return;
    };
    let Some(Value::Object(config)) = instance.get_mut("config") else {
        return;
    };
    let Some(Value::Bool(config_enabled)) = config.get("enabled").cloned() else {
        return;
    };
    config.remove("enabled");
    let enabled = match instance.get("enabled") {
        Some(Value::Bool(false)) => false,
        _ if !config_enabled => false,
        Some(Value::Bool(enabled)) => *enabled,
        _ => config_enabled,
    };
    instance.insert("enabled".into(), Value::Bool(enabled));
}

/// Upstream's `setModelFavorites`: each change says the state it wants, and
/// a new favorite goes last.
fn apply_favorites(current: &Value, changes: &[FavoriteChange]) -> Value {
    let mut favorites: Vec<Value> = current.as_array().cloned().unwrap_or_default();
    let same = |favorite: &Value, change: &FavoriteChange| {
        favorite["provider"] == change.provider && favorite["model"] == change.model
    };
    for change in changes {
        let exists = favorites.iter().any(|favorite| same(favorite, change));
        if change.favorite {
            if !exists {
                favorites.push(json!({ "provider": change.provider, "model": change.model }));
            }
        } else {
            favorites.retain(|favorite| !same(favorite, change));
        }
    }
    Value::Array(favorites)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> (tempfile::TempDir, Arc<Settings>) {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::open(dir.path().join("userdata/settings.json"));
        (dir, settings)
    }

    fn file(settings: &Settings) -> Value {
        serde_json::from_str(&std::fs::read_to_string(settings.path()).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn mcp_server_secrets_stay_out_of_the_file_and_follow_a_rename() {
        let (_dir, settings) = settings();
        let server = |token: Value| {
            json!({"transport": {"type": "http", "url": "https://mcp.example/a", "headers": [
                token, {"name": "X-Team", "value": "core"},
            ]}})
        };
        let typed = json!({"name": "Authorization", "value": "fake-bearer", "sensitive": true});
        let after = settings
            .update(&json!({"patch": {"mcpServers": {"linear": server(typed)}}}))
            .await
            .unwrap();
        let shown = settings.for_client(&after);
        assert_eq!(
            shown["mcpServers"]["linear"]["transport"]["headers"][0],
            json!({"name": "Authorization", "value": "", "sensitive": true, "valueRedacted": true})
        );
        assert!(
            !std::fs::read_to_string(settings.path())
                .unwrap()
                .contains("fake-bearer")
        );
        let header = |settings: &Settings, name: &str| {
            settings.for_bridge(&settings.current())["mcpServers"][name]["transport"]["headers"][0]
                ["value"]
                .clone()
        };
        assert_eq!(header(&settings, "linear"), json!("fake-bearer"));

        // Renamed, as the settings page sends it: the old name goes, and the secret moves.
        let kept = json!({"name": "Authorization", "value": "", "sensitive": true,
            "valueRedacted": true, "storedAs": {"server": "linear", "variable": "Authorization"}});
        let after = settings
            .update(&json!({"patch": {"mcpServers": {"linear": null, "issues": server(kept)}}}))
            .await
            .unwrap();
        assert!(after["mcpServers"].get("linear").is_none());
        assert!(file(&settings).to_string().find("storedAs").is_none());
        assert_eq!(header(&settings, "issues"), json!("fake-bearer"));

        // Off, then gone: the secret goes with it.
        let after = settings
            .update(&json!({"patch": {"mcpServers": {"issues": null}}}))
            .await
            .unwrap();
        assert_eq!(after["mcpServers"], json!({}));
        assert!(
            settings
                .update(
                    &json!({"patch": {"mcpServers": {"t3-code": server(json!({"name": "A"}))}}})
                )
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn swapping_two_saved_secrets_keeps_both_values() {
        let (_dir, settings) = settings();
        let server = |a: Value, b: Value| {
            json!({"patch": {"mcpServers": {"linear": {"transport": {
                "type": "http", "url": "https://mcp.example/a", "headers": [a, b],
            }}}}})
        };
        let typed =
            |name: &str, value: &str| json!({"name": name, "value": value, "sensitive": true});
        settings
            .update(&server(typed("A", "fake-a"), typed("B", "fake-b")))
            .await
            .unwrap();
        // The form renames A to B and B to A, keeping both saved values.
        let kept = |name: &str, was: &str| {
            json!({"name": name, "sensitive": true, "valueRedacted": true,
                "storedAs": {"server": "linear", "variable": was}})
        };
        settings
            .update(&server(kept("B", "A"), kept("A", "B")))
            .await
            .unwrap();
        let headers = settings.for_bridge(&settings.current())["mcpServers"]["linear"]["transport"]
            ["headers"]
            .clone();
        assert_eq!(headers[0]["name"], "B");
        assert_eq!(headers[0]["value"], "fake-a");
        assert_eq!(headers[1]["name"], "A");
        assert_eq!(headers[1]["value"], "fake-b");
    }

    #[tokio::test]
    async fn github_token_updates_preserve_other_hosts_without_exposing_secrets() {
        let (_dir, settings) = settings();
        let patch = |github: Value| json!({"patch": {"sourceControlHosts": {"github": github}}});
        for (host, token) in [
            (" GitHub.COM ", "fake-public"),
            ("enterprise.test", "fake-enterprise"),
        ] {
            let after = settings
                .update(&patch(json!({"tokens": {(host): token}})))
                .await
                .unwrap();
            assert!(!settings.for_client(&after).to_string().contains(token));
            assert!(
                !std::fs::read_to_string(settings.path())
                    .unwrap()
                    .contains(token)
            );
        }
        let after = settings
            .update(&patch(json!({
                "tokens": {"github.com": ""},
                "hosts": {"enterprise.test": {"account": "fake-user", "enabled": false}}
            })))
            .await
            .unwrap();
        let resolved = settings.for_bridge(&after);
        assert!(
            resolved["sourceControlHosts"]["github"]["tokens"]
                .get("github.com")
                .is_none()
        );
        assert_eq!(
            resolved["sourceControlHosts"]["github"]["tokens"]["enterprise.test"],
            "fake-enterprise"
        );
        let after = settings
            .update(&patch(
                json!({"hosts": {"enterprise.test": {"account": null}}}),
            ))
            .await
            .unwrap();
        let choice = &after["sourceControlHosts"]["github"]["hosts"]["enterprise.test"];
        assert_eq!(choice, &json!({"enabled": false}));
        let rejected = settings
            .update(&patch(
                json!({"tokens": {"https://github.com": "fake-invalid"}}),
            ))
            .await
            .unwrap_err();
        assert!(!rejected.to_string().contains("fake-invalid"));
    }

    #[tokio::test]
    async fn app_sessions_are_private_and_refresh_cannot_restore_a_signed_out_session() {
        let (_dir, settings) = settings();
        let session = "fake-app-session";
        let patch = |value: &str| {
            json!({"patch": {"sourceControlHosts": {"github": {
                "signIns": {"github.com": value}
            }}}})
        };
        assert!(settings.update(&patch(session)).await.is_err());
        assert!(
            settings
                .replace_github_session(None, Some(session))
                .await
                .unwrap()
        );
        assert!(settings.github_session().as_deref() == Some(session));
        assert!(
            !settings
                .for_client(&settings.current())
                .to_string()
                .contains(session)
        );
        settings.update(&patch("")).await.unwrap();
        assert!(
            !settings
                .replace_github_session(Some(session), Some("fake-refresh"))
                .await
                .unwrap()
        );
        assert!(settings.github_session().is_none());
    }

    #[tokio::test]
    async fn writing_updates_keep_other_fields_and_restore_the_default_model() {
        let (_dir, settings) = settings();
        settings.update(&json!({"patch": {
            "sourceControlWritingStyle": {"mode": "custom", "customInstructions": "Keep it short."},
            "sourceControlWriterModelSelection": {"instanceId": "codex", "model": "fake-model"}
        }})).await.unwrap();
        let after = settings
            .update(&json!({"patch": {
                "sourceControlWritingStyle": {"followChangeRequestTemplates": false},
                "sourceControlWriterModelSelection": null
            }}))
            .await
            .unwrap();
        assert_eq!(
            after["sourceControlWritingStyle"],
            json!({
                "mode": "custom", "customInstructions": "Keep it short.", "followChangeRequestTemplates": false
            })
        );
        assert!(after["sourceControlWriterModelSelection"].is_null());
    }

    #[tokio::test]
    async fn sleep_policy_is_per_server_and_only_overrides_are_saved() {
        let (_dir, first) = settings();
        let (_other, second) = settings();
        for mode in ["always", "off", "pluggedIn"] {
            first
                .update(&json!({"patch": {"preventSleep": mode}}))
                .await
                .unwrap();
            assert_eq!(Settings::open(first.path()).current()["preventSleep"], mode);
            assert_eq!(second.current()["preventSleep"], "pluggedIn");
        }
        assert_eq!(file(&first), json!({}));
        for invalid in [json!("bad"), json!(true), Value::Null] {
            assert!(
                first
                    .update(&json!({"patch": {"preventSleep": invalid}}))
                    .await
                    .is_err()
            );
            assert_eq!(file(&first), json!({}));
        }
        std::fs::write(first.path(), r#"{"preventSleep": "bad"}"#).unwrap();
        first.reload();
        assert_eq!(first.current()["preventSleep"], "off");
    }

    #[tokio::test]
    async fn a_missing_file_reads_as_the_defaults() {
        let (_dir, settings) = settings();
        let current = settings.current();
        assert_eq!(current["promptSuggestionsEnabled"], json!(false));
        assert_eq!(current["favorites"], Value::Null);
        assert_eq!(current["providerInstances"], json!({}));
        assert_eq!(current, Value::Object(settings.defaults.clone()));
    }

    #[test]
    fn only_the_desktop_server_defaults_an_omitted_google_mode_to_existing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let saved = json!({"providerInstances": {
            "antigravity": {"driver": "antigravity"},
            "custom": {"driver": "antigravity", "config": {"binaryPath": "~/bin/agy"}},
            "managed": {"driver": "antigravity", "config": {"setupMode": "managed"}},
            "existing": {"driver": "antigravity", "config": {"setupMode": "existing"}},
            "invalid": {"driver": "antigravity", "config": {"setupMode": "invalid"}},
            "codex": {"driver": "codex"}
        }});
        let saved_text = saved.to_string();
        std::fs::write(&path, &saved_text).unwrap();

        for local in [true, false] {
            let settings = Settings::open_with_local_provider_defaults(&path, local);
            assert_eq!(
                settings.current()["providerInstances"],
                saved["providerInstances"]
            );
            let mut effective = saved["providerInstances"].clone();
            for instance in effective.as_object_mut().unwrap().values_mut() {
                settings.apply_provider_defaults(instance);
            }
            let mut expected = saved["providerInstances"].clone();
            if local {
                for id in ["antigravity", "custom"] {
                    expected[id]["config"]["setupMode"] = json!("existing");
                }
            }
            assert_eq!(effective, expected);
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved_text);
    }

    #[tokio::test]
    async fn the_file_keeps_only_what_differs_from_the_defaults() {
        let (_dir, settings) = settings();
        let on = settings
            .update(&json!({ "patch": { "promptSuggestionsEnabled": true } }))
            .await
            .unwrap();
        assert_eq!(on["promptSuggestionsEnabled"], json!(true));
        assert_eq!(file(&settings), json!({ "promptSuggestionsEnabled": true }));
        let text = std::fs::read_to_string(settings.path()).unwrap();
        assert_eq!(text, "{\n  \"promptSuggestionsEnabled\": true\n}\n");

        settings
            .update(&json!({ "patch": { "promptSuggestionsEnabled": false } }))
            .await
            .unwrap();
        assert_eq!(file(&settings), json!({}));
    }

    #[tokio::test]
    async fn model_options_follow_each_models_last_choice() {
        let (_dir, settings) = settings();
        assert_eq!(settings.current()["modelOptionsByModel"], json!({}));
        let high =
            json!([{ "id": "effort", "value": "high" }, { "id": "fastMode", "value": true }]);
        let low = json!([{ "id": "effort", "value": "low" }]);
        let choose = |model: &str, options: &Value| json!({ "instanceId": "claude", "model": model, "options": options });
        settings
            .update(&json!({ "patch": { "setModelOptions": [
                choose("opus", &high), choose("sonnet", &high),
            ] } }))
            .await
            .unwrap();
        // One model's change leaves the others, so clients do not undo each other.
        let after = settings
            .update(&json!({ "patch": { "setModelOptions": [choose("opus", &low)] } }))
            .await
            .unwrap();
        let saved = json!({ "claude": { "opus": low, "sonnet": high } });
        assert_eq!(after["modelOptionsByModel"], saved);
        assert_eq!(file(&settings), json!({ "modelOptionsByModel": saved }));

        // A selection without options forgets its model.
        let after = settings
            .update(&json!({ "patch": { "setModelOptions": [
                { "instanceId": "claude", "model": "opus" }, choose("sonnet", &json!([])),
            ] } }))
            .await
            .unwrap();
        assert_eq!(after["modelOptionsByModel"], json!({}));
        assert_eq!(file(&settings), json!({}));

        // One bad entry refuses the whole change.
        for bad in [
            json!({ "model": "opus", "options": low }),
            choose("opus", &json!([{ "id": "effort", "value": 3 }])),
            choose("opus", &json!({ "effort": "low" })),
        ] {
            let patch = json!({ "patch": { "setModelOptions": [choose("sonnet", &low), bad] } });
            let error = settings.update(&patch).await.unwrap_err();
            assert_eq!(error["operation"], "normalize");
            assert_eq!(file(&settings), json!({}));
        }
    }

    #[tokio::test]
    async fn favorites_follow_each_change_in_order() {
        let (_dir, settings) = settings();
        let change = |provider: &str, model: &str, favorite: bool| json!({ "provider": provider, "model": model, "favorite": favorite });
        let after = settings
            .update(&json!({ "patch": { "setModelFavorites": [
                change("claudeAgent", "opus", true),
                change("codex", "gpt", true),
                change("claudeAgent", "opus", true),
            ] } }))
            .await
            .unwrap();
        assert_eq!(
            after["favorites"],
            json!([
                { "provider": "claudeAgent", "model": "opus" },
                { "provider": "codex", "model": "gpt" },
            ])
        );
        let after = settings
            .update(&json!({ "patch": { "setModelFavorites": [
                change("claudeAgent", "opus", false),
                change("claudeAgent", "opus", true),
            ] } }))
            .await
            .unwrap();
        assert_eq!(
            after["favorites"],
            json!([
                { "provider": "codex", "model": "gpt" },
                { "provider": "claudeAgent", "model": "opus" },
            ])
        );
        // An emptied list differs from the default `null`, as upstream keeps it.
        let after = settings
            .update(&json!({ "patch": { "setModelFavorites": [
                change("codex", "gpt", false),
                change("claudeAgent", "opus", false),
            ] } }))
            .await
            .unwrap();
        assert_eq!(after["favorites"], json!([]));
        assert_eq!(file(&settings), json!({ "favorites": [] }));
    }

    fn confirmation(id: &str, driver: &str, saved: Option<&Value>) -> Value {
        serde_json::to_value(
            tern_protocol::server::UpdateSettingsInput::allow_usage_access_if_unchanged(
                id, driver, saved,
            ),
        )
        .unwrap()
    }

    async fn conflict(settings: &Settings, input: &Value) {
        let before = std::fs::read(settings.path()).ok();
        let mut changes = settings.subscribe();
        let error = settings.update_rpc(&input.to_string()).await.unwrap_err();
        assert_eq!(error, json!({"_tag": "ProviderInstanceConflict"}));
        assert_eq!(std::fs::read(settings.path()).ok(), before);
        assert!(matches!(
            changes.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn only_an_explicit_absence_can_create_an_enabled_default() {
        let (_dir, settings) = settings();
        let request = confirmation("codex", "codex", None);
        let mut omitted = request.clone();
        omitted["providerInstanceMutation"]
            .as_object_mut()
            .unwrap()
            .remove("expected");
        assert!(settings.update_rpc(&omitted.to_string()).await.is_err());
        for invalid in [json!(false), json!([]), json!("codex"), json!({})] {
            conflict(&settings, &confirmation("codex", "codex", Some(&invalid))).await;
        }
        for (id, driver) in [
            ("work", "codex"),
            ("codex", "claudeAgent"),
            ("work", "work"),
            ("antigravity", "antigravity"),
        ] {
            conflict(&settings, &confirmation(id, driver, None)).await;
        }
        assert!(!settings.path().exists());
        let default = json!({"driver": "codex"});
        settings
            .update(&json!({"providerInstanceMutation": {
                "operation":"upsert","instanceId":"codex","instance":default
            }}))
            .await
            .unwrap();
        conflict(&settings, &request).await;
        let reviewed = confirmation("codex", "codex", Some(&default));
        settings
            .update(&json!({"providerInstanceMutation": {
                "operation":"remove","instanceId":"codex"
            }}))
            .await
            .unwrap();
        conflict(&settings, &reviewed).await;
        assert_eq!(
            Settings::open(settings.path()).current()["providerInstances"],
            json!({})
        );
    }

    #[tokio::test]
    async fn confirmation_compares_the_visible_entry_and_keeps_private_fields() {
        let (_dir, settings) = settings();
        let save = |id: &str, instance: Value| {
            json!({"providerInstanceMutation":{
                "operation":"upsert", "instanceId": id, "instance":instance
            }})
        };
        let entry = json!({"driver":"antigravity","enabled":true,"config":{"apiKey":"fake-key"},"extra":42});
        let first = settings.update(&save("work", entry.clone())).await.unwrap();
        let shown = settings.for_client(&first);
        let saved = &shown["providerInstances"]["work"];
        assert_ne!(saved, &entry);
        conflict(&settings, &confirmation("work", "codex", Some(saved))).await;
        let ask = confirmation("work", "antigravity", Some(saved));
        settings
            .update(&save("other", json!({"driver":"codex"})))
            .await
            .unwrap();
        settings.update_rpc(&ask.to_string()).await.unwrap();
        let reopened = Settings::open(settings.path());
        let mut allowed = entry;
        allowed["usageAccess"] = json!("allowed");
        assert_eq!(
            reopened.for_bridge(&reopened.current())["providerInstances"],
            json!({"work":allowed,"other":{"driver":"codex"}})
        );
        assert!(!file(&settings).to_string().contains("fake-key"));
        conflict(&settings, &ask).await;
    }

    #[tokio::test]
    async fn an_external_edit_refuses_the_whole_request_before_writing_secrets() {
        let (_dir, settings) = settings();
        let original = json!({"driver": "codex"});
        settings
            .update(&json!({"providerInstanceMutation": {
                "operation": "upsert", "instanceId": "work", "instance": original
            }}))
            .await
            .unwrap();
        let mut stale = confirmation("work", "codex", Some(&original));
        stale["patch"] = json!({
            "promptSuggestionsEnabled": true,
            "sourceControlHosts": {"github": {"tokens": {"github.com": "fake-public"}}}
        });
        // The cached settings still match. Only rereading under the guard
        // sees the other writer's change.
        let edited = json!({"driver": "codex", "displayName": "Edited"});
        std::fs::write(
            settings.path(),
            json!({"providerInstances": {"work": edited}}).to_string(),
        )
        .unwrap();
        conflict(&settings, &stale).await;
        assert!(!settings.secrets_dir.exists());
        assert_eq!(
            Settings::open(settings.path()).current()["providerInstances"]["work"],
            edited
        );
    }

    #[tokio::test]
    async fn a_matching_entry_must_still_be_enabled_and_undecided() {
        let (_dir, settings) = settings();
        for entry in [
            json!({"driver": "codex", "config": {"enabled": false}}),
            json!({"driver": "codex", "usageAccess": "denied"}),
            json!({"driver": "codex", "usageAccess": "allowed"}),
        ] {
            settings
                .update(&json!({"providerInstanceMutation": {
                    "operation": "upsert", "instanceId": "work", "instance": entry
                }}))
                .await
                .unwrap();
            let shown = settings.for_client(&settings.current());
            let saved = &shown["providerInstances"]["work"];
            conflict(&settings, &confirmation("work", "codex", Some(saved))).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn competing_confirmations_commit_and_notify_once() {
        let (_dir, settings) = settings();
        let mut changes = settings.subscribe();
        let start = Arc::new(tokio::sync::Barrier::new(2));
        let client = || {
            let settings = settings.clone();
            let start = start.clone();
            tokio::spawn(async move {
                let input = confirmation("codex", "codex", None).to_string();
                start.wait().await;
                settings.update_rpc(&input).await
            })
        };
        let (a, b) = tokio::join!(client(), client());
        let results = [a.unwrap(), b.unwrap()];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert!(results.contains(&Err(json!({"_tag":"ProviderInstanceConflict"}))));
        let reopened = Settings::open(settings.path()).current();
        assert_eq!(
            reopened["providerInstances"],
            json!({"codex":{"driver":"codex","usageAccess":"allowed"}})
        );
        assert_eq!(changes.try_recv().unwrap(), reopened);
        assert!(matches!(
            changes.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn a_removed_google_profile_cannot_be_claimed_again() {
        let (_dir, settings) = settings();
        let id = "antigravity_work";
        let save = |operation: &str, id: &str| {
            json!({
                "providerInstanceMutation": {
                    "operation": operation, "instanceId": id,
                    "instance": {"driver":"antigravity", "config":{"setupMode":"managed"}}
                }
            })
        };
        settings.update(&save("create", id)).await.unwrap();
        let profile = settings
            .path()
            .parent()
            .unwrap()
            .join("providers/antigravity")
            .join(tern_server_wire::encoding::sha256_hex(id.as_bytes()));
        std::fs::create_dir_all(&profile).unwrap();
        let marker = profile.join("preserved");
        std::fs::write(&marker, "old").unwrap();
        settings.update(&save("upsert", id)).await.unwrap();
        settings
            .update(&json!({
                "providerInstanceMutation": {"operation":"remove", "instanceId": id}
            }))
            .await
            .unwrap();
        let reopened = Settings::open(settings.path());
        for operation in ["create", "upsert"] {
            let err = reopened.update(&save(operation, id)).await.unwrap_err();
            assert_eq!(err["providerInstanceId"], id);
            assert!(reopened.current()["providerInstances"].get(id).is_none());
            assert_eq!(std::fs::read_to_string(&marker).unwrap(), "old");
        }
        reopened
            .update(&save("create", "antigravity_fresh"))
            .await
            .unwrap();
    }

    #[test]
    fn google_profile_checks_refuse_an_unreadable_layout() {
        let (_dir, settings) = settings();
        let state = settings.path().parent().unwrap();
        std::fs::create_dir_all(state).unwrap();
        std::fs::write(state.join("providers"), "not a directory").unwrap();
        assert!(!google_profile_available(settings.path(), "work"));
    }

    #[test]
    fn google_profile_checks_never_follow_a_link_to_an_empty_folder() {
        let (dir, settings) = settings();
        let state = settings.path().parent().unwrap();
        std::fs::create_dir_all(state).unwrap();
        let target = dir.path().join("empty");
        std::fs::create_dir(&target).unwrap();
        let providers = state.join("providers");
        tern_server_paths::testing::link(&target, &providers).unwrap();
        assert!(!google_profile_available(settings.path(), "work"));
        // The folder itself, in the link's place, is empty.
        tern_server_paths::links::remove(&providers).unwrap();
        std::fs::rename(&target, &providers).unwrap();
        assert!(google_profile_available(settings.path(), "work"));
    }

    #[tokio::test]
    async fn provider_instances_are_created_replaced_and_removed() {
        let (_dir, settings) = settings();
        let instance = json!({ "driver": "claudeAgent", "displayName": "Work" });
        let create = json!({
            "patch": {},
            "providerInstanceMutation": {
                "operation": "create", "instanceId": "claude_work", "instance": instance,
            },
        });
        let after = settings.update(&create).await.unwrap();
        assert_eq!(after["providerInstances"]["claude_work"], instance);

        let again = settings.update(&create).await.unwrap_err();
        assert_eq!(again["operation"], json!("create-provider-instance"));
        assert_eq!(again["providerInstanceId"], json!("claude_work"));

        // A config flag moves up to the instance, and false wins.
        let after = settings
            .update(&json!({
                "patch": {},
                "providerInstanceMutation": {
                    "operation": "upsert", "instanceId": "claude_work",
                    "instance": { "driver": "claudeAgent", "enabled": true, "config": { "enabled": false, "home": "~/.claude-work" } },
                },
            }))
            .await
            .unwrap();
        assert_eq!(
            after["providerInstances"]["claude_work"],
            json!({ "driver": "claudeAgent", "enabled": false, "config": { "home": "~/.claude-work" } })
        );
        assert_eq!(
            file(&settings)["providerInstances"]["claude_work"]["enabled"],
            json!(false)
        );

        settings
            .update(&json!({
                "patch": {},
                "providerInstanceMutation": { "operation": "remove", "instanceId": "claude_work" },
            }))
            .await
            .unwrap();
        assert_eq!(file(&settings), json!({}));
    }

    #[tokio::test]
    async fn other_changes_are_refused_and_nothing_is_written() {
        let (_dir, settings) = settings();
        let error = settings
            .update(
                &json!({ "patch": { "promptSuggestionsEnabled": true, "defaultAutoPull": true } }),
            )
            .await
            .unwrap_err();
        assert_eq!(error["_tag"], json!("ServerSettingsError"));
        assert_eq!(error["operation"], json!("normalize"));
        assert!(!settings.path().exists());
    }

    #[tokio::test]
    async fn new_thread_defaults_are_published_persisted_and_reset_individually() {
        let (dir, settings) = settings();
        let mut updates = settings.subscribe();
        let model = json!({
            "instanceId": "codex", "model": "gpt",
            "options": [{"id": "reasoningEffort", "value": "high"}, {"id": "fastMode", "value": true}],
        });
        let fallback = json!({"instanceId": "claude", "model": "sonnet"});
        let saved = settings
            .update(&json!({"patch": {
                "defaultModelSelection": model,
                "fallbackModelSelection": fallback,
                "defaultRuntimeMode": "approval-required",
                "defaultThreadEnvMode": "worktree",
                "enforceNewThreadDefaultsForAgents": true,
            }}))
            .await
            .unwrap();
        assert_eq!(updates.try_recv().unwrap(), saved);
        assert_eq!(saved["enforceNewThreadDefaultsForAgents"], true);
        assert_eq!(saved["defaultModelSelection"], model);
        assert_eq!(file(&settings)["fallbackModelSelection"], fallback);
        settings.reload();
        assert_eq!(settings.current(), saved);

        let reset = settings
            .update(&json!({"patch": {
                "defaultModelSelection": null,
                "defaultThreadEnvMode": null,
            }}))
            .await
            .unwrap();
        assert_eq!(reset["defaultModelSelection"], Value::Null);
        assert!(reset.get("defaultThreadEnvMode").is_none());
        assert_eq!(reset["fallbackModelSelection"], fallback);
        assert_eq!(reset["defaultRuntimeMode"], "approval-required");
        assert_eq!(reset["enforceNewThreadDefaultsForAgents"], true);
        assert!(
            !file(&settings)
                .as_object()
                .unwrap()
                .contains_key("defaultModelSelection")
        );
        drop(dir);
    }

    #[tokio::test]
    async fn an_invalid_new_thread_default_refuses_the_entire_patch() {
        let (_dir, settings) = settings();
        for bad in [
            json!({"defaultThreadEnvMode": "remote"}),
            json!({"defaultRuntimeMode": "elevated"}),
            json!({"defaultModelSelection": {"instanceId": "codex", "model": " "}}),
            json!({"fallbackModelSelection": {"instanceId": "codex", "model": "gpt", "options": 4}}),
            json!({"enforceNewThreadDefaultsForAgents": "yes"}),
        ] {
            let mut patch = bad;
            patch["promptSuggestionsEnabled"] = json!(true);
            let error = settings.update(&json!({"patch": patch})).await.unwrap_err();
            assert_eq!(error["operation"], "normalize");
            assert!(!settings.path().exists());
        }
    }

    #[tokio::test]
    async fn full_access_is_saved_only_when_explicitly_selected() {
        let (_dir, settings) = settings();
        assert!(settings.current().get("defaultRuntimeMode").is_none());
        assert_eq!(
            settings.current()["enforceNewThreadDefaultsForAgents"],
            false
        );
        let saved = settings
            .update(&json!({"patch": {"defaultRuntimeMode": "full-access"}}))
            .await
            .unwrap();
        assert_eq!(saved["defaultRuntimeMode"], "full-access");
        assert_eq!(file(&settings)["defaultRuntimeMode"], "full-access");

        let reset = settings
            .update(&json!({"patch": {"defaultRuntimeMode": null}}))
            .await
            .unwrap();
        assert!(reset.get("defaultRuntimeMode").is_none());
        assert_eq!(file(&settings), json!({}));
    }

    #[tokio::test]
    async fn a_file_it_cannot_read_serves_the_defaults_and_refuses_writes() {
        let (_dir, settings) = settings();
        std::fs::create_dir_all(settings.path().parent().unwrap()).unwrap();
        std::fs::write(settings.path(), "{ not json").unwrap();
        let error = settings
            .update(&json!({ "patch": { "promptSuggestionsEnabled": true } }))
            .await
            .unwrap_err();
        assert_eq!(error["operation"], json!("read-file"));
        assert_eq!(settings.current(), Value::Object(settings.defaults.clone()));
        assert_eq!(
            std::fs::read_to_string(settings.path()).unwrap(),
            "{ not json"
        );
    }

    #[tokio::test]
    async fn an_update_keeps_what_was_edited_on_disk_and_reaches_subscribers() {
        let (_dir, settings) = settings();
        let mut changes = settings.subscribe();
        std::fs::create_dir_all(settings.path().parent().unwrap()).unwrap();
        std::fs::write(settings.path(), r#"{ "defaultRuntimeMode": "auto" }"#).unwrap();
        let after = settings
            .update(&json!({ "patch": { "promptSuggestionsEnabled": true } }))
            .await
            .unwrap();
        assert_eq!(after["defaultRuntimeMode"], json!("auto"));
        assert_eq!(
            file(&settings),
            json!({ "defaultRuntimeMode": "auto", "promptSuggestionsEnabled": true })
        );
        assert_eq!(changes.recv().await.unwrap(), after);
    }

    #[tokio::test]
    async fn the_file_is_read_as_upstream_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("userdata/settings.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{
              // Comments and trailing commas are allowed.
              "defaultRuntimeMode": "auto", /* "x": 1, */
              "compactIdleThreads": true,
              "providerInstances": { "codex": { "driver": "codex", "enabled": false, }, },
            }"#,
        )
        .unwrap();
        let current = Settings::open(&path).current();
        assert_eq!(current["defaultRuntimeMode"], json!("auto"));
        assert_eq!(current["idleCompaction"], json!("beforeCacheExpires"));
        assert_eq!(current["compactIdleThreads"], json!(true));
        // Codex is off, so titles and commit messages fall back to Claude's default.
        assert_eq!(
            current["textGenerationModelSelection"],
            json!({ "instanceId": "claudeAgent", "model": "claude-haiku-5-5" })
        );
    }

    #[tokio::test]
    async fn a_text_generator_that_does_not_say_it_is_off_keeps_the_selection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("userdata/settings.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let selection = json!({ "instanceId": "local", "model": "m1" });
        std::fs::write(
            &path,
            json!({
                "textGenerators": {
                    "local": { "kind": "openaiCompatible", "baseUrl": "http://127.0.0.1:1/v1" },
                },
                "textGenerationModelSelection": selection,
            })
            .to_string(),
        )
        .unwrap();
        let current = Settings::open(&path).current();
        assert_eq!(current["textGenerationModelSelection"], selection);
    }

    #[tokio::test]
    async fn an_inline_credential_moves_to_the_secret_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("userdata/settings.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{ "providerInstances": { "ag": { "driver": "antigravity", "config": { "apiKey": "k-1" } } } }"#,
        )
        .unwrap();
        let settings = Settings::open(&path);
        let stored = file(&settings);
        assert_eq!(
            stored["providerInstances"]["ag"]["config"]["apiKey"],
            json!(settings_secrets::SECRET_REDACTED)
        );
        let current = settings.current();
        assert_eq!(
            settings.for_bridge(&current)["providerInstances"]["ag"]["config"]["apiKey"],
            json!("k-1")
        );
        assert_eq!(
            settings.for_client(&current)["providerInstances"]["ag"]["config"]["apiKey"],
            json!(settings_secrets::SECRET_REDACTED)
        );
        // Removing the instance removes its secret.
        settings
            .update(&json!({
                "patch": {},
                "providerInstanceMutation": { "operation": "remove", "instanceId": "ag" },
            }))
            .await
            .unwrap();
        assert!(
            std::fs::read_dir(dir.path().join("userdata/secrets"))
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_change_on_disk_reaches_subscribers_once() {
        let (_dir, settings) = settings();
        let _watcher = settings.watch().unwrap();
        let mut changes = settings.subscribe();
        std::fs::write(settings.path(), r#"{ "promptSuggestionsEnabled": true }"#).unwrap();
        let changed = tokio::time::timeout(crate::PATIENCE, changes.recv())
            .await
            .expect("the change is seen")
            .unwrap();
        assert_eq!(changed["promptSuggestionsEnabled"], json!(true));
        // Writing the same settings again sends nothing.
        std::fs::write(settings.path(), "{\"promptSuggestionsEnabled\":true}\n").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(500), changes.recv())
                .await
                .is_err()
        );
    }
}

#[cfg(test)]
mod failures;

#[test]
fn bundled_text_generation_decode() {
    serde_json::from_str::<TextGenerationTable>(TEXT_GENERATION).unwrap();
}
