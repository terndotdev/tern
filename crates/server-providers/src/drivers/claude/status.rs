//! Claude's snapshot from what a check found (`checkClaudeProviderStatus` and
//! `makePendingClaudeProvider` in `provider/ClaudeProvider.ts`): its state, message, sign-in and
//! the label of the plan it signs in with.

use serde_json::{Map, Value, json};

use tern_server_claude::pipe::SDK_MISSING_MESSAGE;

use super::probe::{Capabilities, ProbeFailure};
use super::version::Outcome;

/// What a snapshot says besides its models (`ProviderProbeResult`).
pub struct Probe {
    pub installed: bool,
    pub version: Option<String>,
    pub status: &'static str,
    pub auth: Value,
    pub message: Option<String>,
    pub usage_limits: Option<Value>,
}

impl Probe {
    fn unchecked(installed: bool, status: &'static str, message: &str) -> Self {
        Self {
            installed,
            version: None,
            status,
            auth: json!({ "status": "unknown" }),
            message: Some(message.to_owned()),
            usage_limits: None,
        }
    }
}

/// What a snapshot lists.
#[derive(Default)]
pub struct Lists {
    pub models: Vec<Value>,
    pub update_required: Vec<Value>,
    pub slash_commands: Vec<Value>,
    pub skills: Vec<Value>,
    /// The hooks of the user's settings in the instance's config folder.
    pub hooks: Vec<Value>,
}

/// `buildServerProvider` with Claude's presentation; the instance's identity is stamped later.
pub fn provider(enabled: bool, checked_at: &str, lists: Lists, probe: Probe) -> Value {
    let mut snapshot = Map::new();
    snapshot.insert("displayName".into(), json!("Claude"));
    snapshot.insert("showInteractionModeToggle".into(), json!(true));
    snapshot.insert("reportsContextWindow".into(), json!(true));
    snapshot.insert("enabled".into(), json!(enabled));
    snapshot.insert("installed".into(), json!(probe.installed));
    snapshot.insert("version".into(), json!(probe.version));
    let status = if enabled { probe.status } else { "disabled" };
    snapshot.insert("status".into(), json!(status));
    snapshot.insert("auth".into(), probe.auth);
    snapshot.insert(
        "setup".into(),
        // The Claude Agent SDK installs through `provider.install.*` (`sdk.rs`).
        json!({ "canAuthenticate": false, "canInstall": true }),
    );
    snapshot.insert("checkedAt".into(), json!(checked_at));
    if let Some(message) = probe.message.filter(|message| !message.is_empty()) {
        snapshot.insert("message".into(), json!(message));
    }
    snapshot.insert("models".into(), Value::Array(lists.models));
    if !lists.update_required.is_empty() {
        snapshot.insert(
            "updateRequiredModels".into(),
            Value::Array(lists.update_required),
        );
    }
    snapshot.insert("slashCommands".into(), Value::Array(lists.slash_commands));
    snapshot.insert("skills".into(), Value::Array(lists.skills));
    if !lists.hooks.is_empty() {
        snapshot.insert("hooks".into(), Value::Array(lists.hooks));
    }
    if let Some(limits) = probe.usage_limits {
        snapshot.insert("usageLimits".into(), limits);
    }
    Value::Object(snapshot)
}

/// The snapshot before the first check, and of a turned-off instance.
pub fn pending(enabled: bool, checked_at: &str, models: Vec<Value>) -> Value {
    let message = if enabled {
        "Claude provider status has not been checked in this session yet."
    } else {
        "Claude is disabled in tern settings."
    };
    let lists = Lists {
        models,
        ..Lists::default()
    };
    provider(
        enabled,
        checked_at,
        lists,
        Probe::unchecked(false, "warning", message),
    )
}

/// The snapshot of a `--version` run that failed, or `None` when it exited cleanly.
pub fn version_failure(outcome: &Outcome) -> Option<Probe> {
    let (installed, message) = match outcome {
        Outcome::Missing => (false, "Claude Agent CLI (`claude`) was not found on PATH."),
        Outcome::Failed => (true, "Failed to execute Claude Agent CLI health check."),
        Outcome::TimedOut => (
            true,
            "Claude Agent CLI is installed but failed to run. Timed out while running command.",
        ),
        Outcome::Exited { code: 0, .. } => return None,
        Outcome::Exited { .. } => (true, "Claude Agent CLI is installed but failed to run."),
    };
    Some(Probe::unchecked(installed, "error", message))
}

/// Seconds as JavaScript writes `ms / 1000`.
fn seconds(millis: u128) -> String {
    if millis.is_multiple_of(1000) {
        (millis / 1000).to_string()
    } else {
        (millis as f64 / 1000.0).to_string()
    }
}

/// The snapshot of a probe that found no account.
pub fn probe_failure(version: Option<String>, failure: &ProbeFailure) -> Probe {
    let message = match failure {
        ProbeFailure::TimedOut(timeout) => format!(
            "Timed out after {}s while checking Claude account status.",
            seconds(timeout.as_millis())
        ),
        ProbeFailure::Failed(_) => "Claude Agent CLI failed while checking account status.".into(),
        ProbeFailure::SdkMissing => {
            // Nothing runs until it is installed, so it is an error rather than a warning.
            return Probe {
                version,
                message: Some(SDK_MISSING_MESSAGE.into()),
                ..Probe::unchecked(true, "error", "")
            };
        }
    };
    Probe {
        version,
        message: Some(message),
        ..Probe::unchecked(true, "warning", "")
    }
}

fn normalized(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .collect()
}

fn title_case(value: &str) -> String {
    value
        .split(|c: char| c.is_whitespace() || c == '_' || c == '-')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            let first = chars.next().map(|c| c.to_uppercase().to_string());
            first.unwrap_or_default() + &chars.as_str().to_lowercase()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `claudeSubscriptionLabel`.
fn subscription_label(subscription: &str) -> String {
    match normalized(subscription).as_str() {
        "claudemaxsubscription" | "claudemax5xsubscription" | "max" | "maxplan" | "max5" => "Max",
        "claudemax20xsubscription" | "max20" => "Ultra",
        "claudeenterprisesubscription" | "enterprise" => "Enterprise",
        "claudeteamsubscription" | "team" => "Team",
        "claudeprosubscription" | "pro" => "Pro",
        "claudefreesubscription" | "free" => "Free",
        _ => return title_case(subscription),
    }
    .to_owned()
}

/// `formatClaudeSubscriptionAuthLabel`: `max` reads `Claude Max Subscription`.
pub fn subscription_auth_label(subscription: &str) -> String {
    let label = subscription_label(subscription);
    let key = normalized(&label);
    match (key.starts_with("claude"), key.ends_with("subscription")) {
        (true, true) => label,
        (true, false) => format!("{label} Subscription"),
        (false, true) => format!("Claude {label}"),
        (false, false) => format!("Claude {label} Subscription"),
    }
}

fn has_api_key(source: Option<&str>) -> bool {
    source.is_some_and(|source| !source.is_empty() && source != "none")
}

/// `claudeAuthStatus`: finishing the probe only proves Claude started; only a token source of
/// `none` without a key or account says it is signed out.
pub fn signed_in(capabilities: &Capabilities) -> bool {
    if capabilities
        .api_provider
        .as_deref()
        .is_some_and(|provider| provider != "firstParty")
    {
        return true;
    }
    capabilities.token_source.as_deref() != Some("none")
        || has_api_key(capabilities.api_key_source.as_deref())
        || capabilities
            .email
            .as_deref()
            .is_some_and(|email| !email.is_empty())
        || capabilities
            .subscription_type
            .as_deref()
            .is_some_and(|plan| !plan.is_empty())
}

/// The sign-in's `type` and `label`: Bedrock, a custom endpoint (`endpoint`, its origin, whose
/// proxy token reads as an API key), an API key, then the plan.
pub fn auth_metadata(capabilities: &Capabilities, endpoint: Option<&str>) -> Map<String, Value> {
    let mut auth = Map::new();
    let mut set = |kind: &str, label: &str| {
        auth.insert("type".into(), json!(kind));
        auth.insert("label".into(), json!(label));
    };
    if capabilities.api_provider.as_deref() == Some("bedrock") {
        set("bedrock", "Amazon Bedrock");
    } else if let Some(endpoint) = endpoint {
        set("customEndpoint", "Custom API endpoint");
        auth.insert("endpoint".into(), json!(endpoint));
    } else if capabilities.token_source.as_deref().is_some_and(|source| {
        matches!(
            normalized(source).as_str(),
            "apikey" | "anthropicapikey" | "anthropicauthtoken"
        )
    }) || has_api_key(capabilities.api_key_source.as_deref())
    {
        set("apiKey", "Claude API Key");
    } else if let Some(plan) = capabilities
        .subscription_type
        .as_deref()
        .filter(|plan| !plan.is_empty())
    {
        set(plan, &subscription_auth_label(plan));
    }
    auth
}

/// `customClaudeApiEndpointHost`: an `http` or `https` base URL to a host other than Anthropic's
/// API, as its origin, or `None` for Anthropic's own.
pub fn custom_endpoint(base_url: Option<&str>) -> Option<String> {
    let url = url::Url::parse(base_url?.trim()).ok()?;
    let host = url.host_str().filter(|host| !host.is_empty())?;
    (matches!(url.scheme(), "http" | "https") && host != "api.anthropic.com")
        .then(|| url.origin().ascii_serialization())
}

/// What a signed-out instance tells the user to do: `claude auth login`, on the instance's Claude
/// home when it has its own (`claudeSignedOutMessage`). Upstream writes the folders as JSON, which
/// doubles the backslashes of a Windows path.
pub fn signed_out_message(config_dir: Option<&str>, cwd: &str) -> String {
    let Some(config_dir) = config_dir else {
        return "Claude Code is not authenticated. Run `claude auth login` and try again.".into();
    };
    format!(
        "Claude could not authenticate. For subscription login, run `claude auth login` on this environment's machine from \"{cwd}\", with CLAUDE_CONFIG_DIR set to \"{config_dir}\", then start a new thread. For API-key authentication, check this instance's configured credentials."
    )
}
