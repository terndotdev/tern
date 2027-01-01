//! The models a user can start a thread with.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::Value;
use serde_json::json;
use tern_protocol::server::{
    ModelFavorite, OptionDescriptor, OptionKind, ServerConfig, ServerProvider,
};
use tern_protocol::shell::ModelSelection;

pub use tern_providers_interface::ModelChoice;
use tern_providers_interface::provider_status;

use crate::model_picker::ModelPickerState;

/// The options that set an agent's own mode whatever its provider says of them:
/// the name they go by now, and the former one that is still read.
const SESSION_MODE_OPTIONS: [&str; 2] = ["_tern/session-mode", "_t3/session-mode"];

/// What a server's providers offer a thread.
#[derive(Default)]
pub struct Models {
    // Shared, as whatever shows them has them all.
    choices: Arc<[ModelChoice]>,
    /// The same as the step of a workflow can have them ([`within_run_mode`]).
    of_steps: Arc<[ModelChoice]>,
    /// All of them, also those that cannot run.
    providers: Arc<[ServerProvider]>,
    /// The models the user starred.
    favorites: Arc<[ModelFavorite]>,
    /// The provider instances that cannot rewind a conversation.
    no_rewind: HashSet<String>,
}

impl Models {
    pub fn of(config: &ServerConfig) -> Self {
        let providers = config.providers.iter();
        let no_rewind = providers
            .filter(|provider| provider.supports_conversation_rollback == Some(false))
            .map(|provider| provider.instance_id.clone());
        let choices = choices(config);
        Self {
            of_steps: choices.iter().map(within_run_mode).collect(),
            choices: choices.into(),
            providers: config.providers.clone().into(),
            favorites: config.settings.favorites.clone().unwrap_or_default().into(),
            no_rewind: no_rewind.collect(),
        }
    }

    /// Those a thread can start with.
    pub fn choices(&self) -> &[ModelChoice] {
        &self.choices
    }

    pub(crate) fn providers(&self) -> &[ServerProvider] {
        &self.providers
    }

    /// The one that `selection` is of, unless it is no longer offered.
    pub(crate) fn choice(&self, selection: &ModelSelection) -> Option<&ModelChoice> {
        self.choices.iter().find(|choice| choice.is(selection))
    }

    /// What a picker of these shows with `selection` picked.
    pub fn picker(&self, selection: Option<ModelSelection>) -> ModelPickerState {
        ModelPickerState {
            models: self.choices.clone(),
            providers: self.providers.clone(),
            favorites: self.favorites.clone(),
            selection,
            unselected: None,
            runtime: None,
        }
    }

    /// The same for the step of a workflow. It offers nothing unless the step `takes`
    /// another agent.
    pub fn step_picker(&self, selection: Option<ModelSelection>, takes: bool) -> ModelPickerState {
        ModelPickerState {
            models: match takes {
                true => self.of_steps.clone(),
                false => Arc::default(),
            },
            ..self.picker(selection)
        }
    }

    /// What the provider instance `id` goes by, while the server lists it.
    pub fn provider_name(&self, id: &str) -> Option<&str> {
        let mut providers = self.providers.iter();
        let provider = providers.find(|provider| provider.instance_id == id);
        provider.map(provider_status::name)
    }

    /// Whether a conversation on `model` can go back to an earlier message. Only a
    /// provider that says so cannot.
    pub fn can_rewind(&self, model: &ModelSelection) -> bool {
        let instance = provider_status::instance_of(model);
        instance.is_none_or(|instance| !self.no_rewind.contains(instance))
    }
}

/// The models of every provider that can run now, in the server's order
/// with the user's own order over it, without the models the user hid.
///
/// Ported from `getAppModelOptions` in `upstream/apps/web/src/modelSelection.ts`.
pub fn choices(config: &ServerConfig) -> Vec<ModelChoice> {
    let preferences = config.settings.provider_model_preferences.as_ref();
    config
        .providers
        .iter()
        .filter(|provider| provider_status::is_usable(provider))
        .flat_map(|provider| {
            let name = provider
                .display_name
                .clone()
                .unwrap_or_else(|| provider.instance_id.clone());
            let arranged = preferences.and_then(|all| all.get(&provider.instance_id));
            let mut models: Vec<_> = provider
                .models
                .iter()
                .filter(|model| {
                    arranged.is_none_or(|arranged| !arranged.hidden_models.contains(&model.slug))
                })
                .collect();
            if let Some(arranged) = arranged {
                // A stable sort keeps the server's order among the models the
                // user did not place.
                models.sort_by_key(|model| {
                    arranged
                        .model_order
                        .iter()
                        .position(|slug| slug == &model.slug)
                        .unwrap_or(usize::MAX)
                });
            }
            let runtime_modes = provider
                .supported_runtime_modes
                .clone()
                .filter(|modes| !modes.is_empty());
            let plan_mode = provider.show_interaction_mode_toggle == Some(true);
            models.into_iter().map(move |model| ModelChoice {
                instance_id: provider.instance_id.clone(),
                provider: name.clone(),
                driver: provider.driver.clone(),
                slug: model.slug.clone(),
                name: model.name.clone(),
                short_name: short_name(
                    &model.name,
                    model.short_name.as_deref(),
                    provider.driver.as_deref(),
                ),
                is_legacy: model.is_legacy == Some(true),
                runtime_modes: runtime_modes.clone(),
                plan_mode,
                options: model
                    .capabilities
                    .as_ref()
                    .map(|capabilities| {
                        capabilities
                            .option_descriptors
                            .iter()
                            .filter(|option| option.kind != OptionKind::Unknown)
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// The family prefixes a provider's own models carry, which its mark
/// already says.
fn native_families(driver: Option<&str>) -> &'static [&'static str] {
    match driver {
        Some("codex") => &["GPT-", "GPT "],
        Some("claudeAgent") => &["Claude "],
        Some("antigravity") => &["Gemini "],
        _ => &[],
    }
}

const FAMILY_PREFIXES: [&str; 6] = ["Claude ", "GPT-", "GPT ", "Gemini ", "Muse ", "Grok "];

/// Words that name a variant within a family rather than a model.
const VARIANT_WORDS: &[&str] = &[
    "pro",
    "flash",
    "mini",
    "max",
    "lite",
    "nano",
    "ultra",
    "plus",
    "fast",
    "turbo",
    "preview",
    "latest",
    "thinking",
    "reasoning",
    "build",
    "code",
    "image",
    "vision",
    "audio",
    "live",
    "custom",
    "tools",
    "exp",
    "experimental",
    "chat",
    "tts",
    "stt",
    "non",
    "transcribe",
];

/// A model's name without its family, such as `Opus 5.5` for
/// `Claude Opus 5.5` on Claude, when what is left still names a model.
///
/// Ported from `modelShortName` in
/// `upstream/packages/provider-core/src/modelShortName.ts`.
pub fn short_name(name: &str, short: Option<&str>, driver: Option<&str>) -> String {
    if let Some(short) = short.filter(|short| !short.trim().is_empty()) {
        return short.to_owned();
    }
    let unprefixed = strip_vendor(name);
    let families = native_families(driver);
    without_family(unprefixed, families).unwrap_or_else(|| {
        if names_model(unprefixed) {
            unprefixed.to_owned()
        } else {
            name.to_owned()
        }
    })
}

/// `name` without a vendor's `Vendor: ` prefix.
fn strip_vendor(name: &str) -> &str {
    let Some((vendor, rest)) = name.split_once(": ") else {
        return name;
    };
    let mut chars = vendor.chars();
    let vendor_like = chars.next().is_some_and(|first| first.is_ascii_uppercase())
        && vendor.len() <= 25
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '&' | '-' | ' '));
    if vendor_like && rest.starts_with(|c: char| !c.is_whitespace()) {
        rest
    } else {
        name
    }
}

fn without_family(name: &str, families: &[&str]) -> Option<String> {
    let prefix = FAMILY_PREFIXES
        .iter()
        .find(|prefix| name.starts_with(**prefix))?;
    let rest = name[prefix.len()..].trim();
    let keep = if families.contains(prefix) {
        !non_version_words(rest).is_empty()
    } else {
        names_model(rest)
    };
    if !keep {
        return None;
    }
    Some(if rest.contains(char::is_whitespace) {
        rest.to_owned()
    } else {
        rest.replace('-', " ")
    })
}

fn is_version(word: &str) -> bool {
    let word = word.strip_prefix(['v', 'V']).unwrap_or(word);
    let word = word
        .strip_suffix(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(word);
    !word.is_empty()
        && word
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

fn non_version_words(text: &str) -> Vec<String> {
    // Words in parentheses describe a variant.
    let mut kept = String::new();
    let mut inside = false;
    for c in text.chars() {
        match c {
            '(' => inside = true,
            ')' if inside => {
                inside = false;
                kept.push(' ');
            }
            _ if !inside => kept.push(c),
            _ => {}
        }
    }
    kept.split(|c: char| c.is_whitespace() || c == '-')
        .filter(|word| !word.is_empty() && !is_version(word))
        .map(str::to_owned)
        .collect()
}

fn names_model(text: &str) -> bool {
    non_version_words(text)
        .iter()
        .any(|word| !VARIANT_WORDS.contains(&word.to_lowercase().as_str()))
}

/// The value of one option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptionValue {
    Choice(String),
    Flag(bool),
}

impl OptionValue {
    pub(crate) fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::String(choice) => Some(Self::Choice(choice.clone())),
            Value::Bool(flag) => Some(Self::Flag(*flag)),
            _ => None,
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        match self {
            Self::Choice(choice) => Value::String(choice.clone()),
            Self::Flag(flag) => Value::Bool(*flag),
        }
    }
}

/// The options `selection` sets, by id. Servers send them as a list of
/// `{ id, value }`, and older ones as an object of id to value.
pub fn set_options(selection: &ModelSelection) -> Vec<(String, Value)> {
    match selection.0.get("options") {
        Some(Value::Array(options)) => options
            .iter()
            .filter_map(|option| {
                Some((
                    option.get("id")?.as_str()?.to_owned(),
                    option.get("value")?.clone(),
                ))
            })
            .collect(),
        Some(Value::Object(options)) => options
            .iter()
            .map(|(id, value)| (id.clone(), value.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

/// The value `option` has in `selection`: what the selection sets, else the
/// provider's default, which is the value the provider says it uses, the
/// choice marked default, the first choice, or off.
///
/// Ported from `getProviderOptionCurrentValue` in
/// `upstream/packages/shared/src/model.ts`.
pub fn option_value(selection: &ModelSelection, option: &OptionDescriptor) -> OptionValue {
    let set = set_options(selection)
        .into_iter()
        .find(|(id, _)| id == &option.id)
        .and_then(|(_, value)| OptionValue::from_json(&value));
    match (&option.kind, set) {
        (OptionKind::Select { options, .. }, Some(OptionValue::Choice(choice)))
            if options.iter().any(|candidate| candidate.id == choice) =>
        {
            OptionValue::Choice(choice)
        }
        (OptionKind::Select { options, .. }, _) => OptionValue::Choice(
            option
                .current_value
                .as_ref()
                .and_then(Value::as_str)
                .filter(|current| options.iter().any(|choice| choice.id == *current))
                .map(str::to_owned)
                .or_else(|| {
                    options
                        .iter()
                        .find(|choice| choice.is_default == Some(true))
                        .or(options.first())
                        .map(|choice| choice.id.clone())
                })
                .unwrap_or_default(),
        ),
        (_, Some(OptionValue::Flag(flag))) => OptionValue::Flag(flag),
        _ => {
            OptionValue::Flag(option.current_value.as_ref().and_then(Value::as_bool) == Some(true))
        }
    }
}

/// `selection` with `id` set to `value`, and its other options kept. The
/// options go as a list, the form servers send now.
pub fn with_option(selection: &ModelSelection, id: &str, value: OptionValue) -> ModelSelection {
    let mut options: Vec<Value> = set_options(selection)
        .into_iter()
        .filter(|(existing, _)| existing != id)
        .map(|(id, value)| json!({ "id": id, "value": value }))
        .collect();
    options.push(json!({ "id": id, "value": value.to_json() }));
    let mut next = selection.0.clone();
    next["options"] = Value::Array(options);
    ModelSelection(next)
}

/// `choice` without the options that set an agent's own mode. A step of a
/// workflow works in the access mode its workflow gives it, which such an
/// option would go around, so servers refuse one.
fn within_run_mode(choice: &ModelChoice) -> ModelChoice {
    let mut choice = choice.clone();
    choice.options.retain(|option| {
        let id = option.id.as_str();
        option.role.as_deref() != Some("mode") && !SESSION_MODE_OPTIONS.contains(&id)
    });
    choice
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ServerConfig {
        serde_json::from_value(json!({
            "providers": [
                {
                    "instanceId": "codex", "displayName": "Codex", "enabled": true,
                    "installed": true, "status": "ready",
                    "models": [
                        { "slug": "mini", "name": "Mini" },
                        { "slug": "big", "name": "Big", "isDefault": true },
                        { "slug": "old", "name": "Old" },
                    ],
                },
                {
                    "instanceId": "cursor", "enabled": false, "installed": false,
                    "status": "disabled", "models": [{ "slug": "x", "name": "X" }],
                },
                {
                    "instanceId": "broken", "enabled": true, "installed": true,
                    "status": "error", "models": [{ "slug": "y", "name": "Y" }],
                },
                {
                    "instanceId": "devReplay", "enabled": true, "installed": true,
                    "status": "warning", "models": [{ "slug": "showcase", "name": "Showcase" }],
                },
                {
                    "instanceId": "signedOut", "enabled": true, "installed": true,
                    "status": "ready", "auth": { "status": "unauthenticated" },
                    "models": [{ "slug": "z", "name": "Z" }],
                },
                {
                    "instanceId": "elsewhere", "enabled": true, "installed": true,
                    "status": "ready", "availability": "unavailable",
                    "models": [{ "slug": "w", "name": "W" }],
                },
            ],
        }))
        .unwrap()
    }

    #[test]
    fn offers_only_providers_that_can_run_in_the_servers_order() {
        let offered: Vec<(String, String)> = choices(&config())
            .into_iter()
            .map(|choice| (choice.provider, choice.slug))
            .collect();
        assert_eq!(
            offered,
            [
                ("Codex".into(), "mini".into()),
                ("Codex".into(), "big".into()),
                ("Codex".into(), "old".into()),
                // Without a display name, a provider goes by its instance id.
                ("devReplay".into(), "showcase".into()),
                // A signed-out provider, and one that cannot run here, offer
                // nothing.
            ],
        );
    }

    #[test]
    fn local_agents_share_model_names_without_sharing_instance_selection_or_usage() {
        let mut config = config();
        for (id, name) in [("acp_one", "Oh My Pi"), ("acp_two", "Review")] {
            config.providers.push(
                serde_json::from_value(json!({
                    "instanceId":id,"driver":"acpRegistry","displayName":name,
                    "enabled":true,"installed":true,"status":"ready",
                    "models":[{"slug":"fast","name":"Fast"}],
                    "usageLimits":{"checkedAt":"2026-12-01T12:00:00Z","windows":[]}
                }))
                .unwrap(),
            );
        }
        let local = |config: &ServerConfig| {
            choices(config)
                .into_iter()
                .filter(|choice| choice.driver.as_deref() == Some("acpRegistry"))
                .map(|choice| (choice.instance_id, choice.provider))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            local(&config),
            [
                ("acp_one".into(), "Oh My Pi".into()),
                ("acp_two".into(), "Review".into())
            ]
        );
        config.providers.last_mut().unwrap().enabled = false;
        assert_eq!(local(&config), [("acp_one".into(), "Oh My Pi".into())]);
        let limits = crate::usage_limits::providers(&config.providers);
        assert_eq!(limits.len(), 1);
        assert_eq!(
            (limits[0].instance_id, limits[0].name),
            ("acp_one", "Oh My Pi")
        );
    }

    #[test]
    fn the_users_order_goes_first_and_hidden_models_go() {
        let mut config = config();
        config.settings.provider_model_preferences = serde_json::from_value(json!({
            "codex": { "hiddenModels": ["mini"], "modelOrder": ["old"] },
        }))
        .unwrap();
        let offered: Vec<String> = choices(&config)
            .into_iter()
            .filter(|choice| choice.instance_id == "codex")
            .map(|choice| choice.slug)
            .collect();
        assert_eq!(offered, ["old", "big"]);
    }

    #[test]
    fn a_short_name_drops_the_family_its_provider_already_shows() {
        assert_eq!(
            short_name("Claude Opus 5.5", None, Some("claudeAgent")),
            "Opus 5.5"
        );
        assert_eq!(short_name("GPT-6.1 Sol", None, Some("codex")), "6.1 Sol");
        // Without a word besides the version, the family stays.
        assert_eq!(short_name("GPT-5.5", None, Some("codex")), "GPT-5.5");
        // Off its own provider, a family stays unless the rest names a model.
        assert_eq!(
            short_name("Claude Opus 5.5", None, Some("cursor")),
            "Opus 5.5"
        );
        assert_eq!(
            short_name("Gemini 3 Pro", None, Some("cursor")),
            "Gemini 3 Pro"
        );
        assert_eq!(
            short_name("Anthropic: Claude Haiku 5", None, None),
            "Haiku 5"
        );
        // The server's own short name wins.
        assert_eq!(short_name("Claude Opus 5.5", Some("Opus"), None), "Opus");
    }

    fn effort() -> OptionDescriptor {
        serde_json::from_value(json!({
            "id": "effort", "label": "Reasoning", "type": "select",
            "options": [
                { "id": "low", "label": "Low" },
                { "id": "medium", "label": "Medium", "isDefault": true },
            ],
        }))
        .unwrap()
    }

    fn fast() -> OptionDescriptor {
        serde_json::from_value(json!({ "id": "fastMode", "label": "Fast Mode", "type": "boolean" }))
            .unwrap()
    }

    fn selection(options: Value) -> ModelSelection {
        ModelSelection(json!({ "instanceId": "claude", "model": "opus", "options": options }))
    }

    #[test]
    fn an_unset_option_takes_the_providers_default() {
        let bare = ModelSelection(json!({ "instanceId": "claude", "model": "opus" }));
        assert_eq!(
            option_value(&bare, &effort()),
            OptionValue::Choice("medium".into())
        );
        assert_eq!(option_value(&bare, &fast()), OptionValue::Flag(false));
        // The value the provider says it uses comes before the marked default.
        let mut told = effort();
        told.current_value = Some(json!("low"));
        assert_eq!(
            option_value(&bare, &told),
            OptionValue::Choice("low".into())
        );
        let mut on = fast();
        on.current_value = Some(json!(true));
        assert_eq!(option_value(&bare, &on), OptionValue::Flag(true));
        // A choice the model does not offer falls back too.
        let stale = selection(json!([{ "id": "effort", "value": "max" }]));
        assert_eq!(
            option_value(&stale, &effort()),
            OptionValue::Choice("medium".into())
        );
    }

    #[test]
    fn reads_options_in_either_form() {
        let list = selection(
            json!([{ "id": "effort", "value": "low" }, { "id": "fastMode", "value": true }]),
        );
        assert_eq!(
            option_value(&list, &effort()),
            OptionValue::Choice("low".into())
        );
        assert_eq!(option_value(&list, &fast()), OptionValue::Flag(true));
        let legacy = selection(json!({ "effort": "low" }));
        assert_eq!(
            option_value(&legacy, &effort()),
            OptionValue::Choice("low".into())
        );
    }

    #[test]
    fn setting_an_option_keeps_the_others() {
        let before = selection(json!({ "effort": "low", "fastMode": true }));
        let after = with_option(&before, "effort", OptionValue::Choice("medium".into()));
        assert_eq!(
            option_value(&after, &effort()),
            OptionValue::Choice("medium".into())
        );
        assert_eq!(option_value(&after, &fast()), OptionValue::Flag(true));
        assert_eq!(after.0["model"], "opus");
        assert!(after.0["options"].is_array());
    }

    #[test]
    fn a_choice_knows_its_selection() {
        let choice = &choices(&config())[0];
        assert!(choice.is(&choice.selection()));
        assert!(!choice.is(&ModelSelection(
            json!({ "instanceId": "codex", "model": "big" })
        )));
    }
}
