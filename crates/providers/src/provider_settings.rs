//! The AI services section of the settings: which of the server's provider
//! instances each card shows, what state the card is in, what it offers to
//! do, and the provider settings a change saves.
//!
//! Ported from `providerStatus.ts`, the rows `ProviderSettingsPanel.tsx`
//! builds, `ProviderAuthenticationSection.tsx`, `ProviderSetupSection.tsx`
//! and `CodexSetupSection.logic.ts` in
//! `upstream/apps/web/src/components/settings`. The built-in services are
//! Codex, Claude Code and Google. Local ACP agents live in [`local_acp`].

#[cfg(not(target_family = "wasm"))]
pub mod local_acp;

use std::path::{Path, PathBuf, is_separator};

use serde_json::{Map, Value, json};
use tern_protocol::provider_setup::{AuthInteraction, AuthMethod, AuthState, InstallState};
use tern_protocol::server::{AuthStatus, ProviderStatus, ServerConfig, ServerProvider};
use tern_protocol::usage_limits::RefreshProvidersInput;
use tern_providers_interface::provider_status::{
    CLAUDE_CLI_MISSING, CLAUDE_SDK_MISSING, lacks_claude_cli, lacks_claude_sdk,
};

use crate::claude_folders;
use crate::shell::Shell;

/// The page of the accounts of one of the services, or of a local agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountPage {
    BuiltIn(Service),
    /// An agent of the server at `origin`.
    Local {
        id: String,
        origin: String,
    },
}

/// A card of the section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Service {
    Codex,
    Claude,
    Google,
}

impl Service {
    pub const ALL: [Service; 3] = [Service::Codex, Service::Claude, Service::Google];

    /// The server's driver for it.
    pub fn driver(self) -> &'static str {
        match self {
            Service::Codex => CODEX,
            Service::Claude => CLAUDE,
            Service::Google => ANTIGRAVITY,
        }
    }

    /// The service whose agent `driver` runs. Any other agent has no mark of its own.
    pub fn of_driver(driver: &str) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|service| service.driver() == driver)
    }

    /// The instance the server keeps for its driver without being asked,
    /// named after the driver as upstream's `defaultInstanceIdForDriver`.
    pub fn default_instance(self) -> &'static str {
        self.driver()
    }

    /// The CLI command that signs it in, for a service whose CLI keeps its
    /// own sign-in, after its binary.
    pub fn login_args(self) -> Option<&'static [&'static str]> {
        match self {
            Service::Codex => Some(&["login"]),
            Service::Claude => Some(&["auth", "login"]),
            Service::Google => Some(&["acp", "--login"]),
        }
    }

    /// The binary the server runs when no path is set.
    pub fn default_binary(self) -> Option<&'static str> {
        match self {
            Service::Codex => Some("codex"),
            Service::Claude => Some("claude"),
            Service::Google => Some("agy"),
        }
    }
}

const CODEX: &str = "codex";
const CLAUDE: &str = "claudeAgent";
const ANTIGRAVITY: &str = "antigravity";
const ACP_REGISTRY: &str = "acpRegistry";
/// The ACP registry's agent for Antigravity, as upstream's
/// `acpRegistryAgentIds`.
const ANTIGRAVITY_ACP_AGENT: &str = "antigravity-acp";

/// How a Google instance reaches Antigravity. Both speak ACP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoogleVia {
    /// The built-in Antigravity driver.
    Antigravity,
    /// Antigravity's agent from the ACP registry.
    AcpRegistry,
}

/// The instance a card shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub id: String,
    /// For Google, how it connects.
    pub via: Option<GoogleVia>,
}

/// The instance `service`'s card shows, from the instances the user saved
/// and the ones the server runs. Codex and Claude always have their default
/// one. Google has one only once it was added, as upstream lists a driver
/// that is off by default only after it was configured or turned on.
pub fn instance(
    service: Service,
    providers: &[ServerProvider],
    saved: &Map<String, Value>,
) -> Option<Instance> {
    match service {
        Service::Codex | Service::Claude => Some(Instance {
            id: service.default_instance().to_owned(),
            via: None,
        }),
        Service::Google => google_instance(providers, saved),
    }
}

/// The Google instance, if Google was added: a saved Antigravity instance
/// (the default one first), a saved ACP registry instance of Antigravity's
/// agent, or a default Antigravity instance the server runs turned on.
pub fn google_instance(
    providers: &[ServerProvider],
    saved: &Map<String, Value>,
) -> Option<Instance> {
    let antigravity = |id: &str| Instance {
        id: id.to_owned(),
        via: Some(GoogleVia::Antigravity),
    };
    if saved.contains_key(ANTIGRAVITY) && driver_of(saved.get(ANTIGRAVITY)) == Some(ANTIGRAVITY) {
        return Some(antigravity(ANTIGRAVITY));
    }
    let mut ids: Vec<&String> = saved.keys().collect();
    ids.sort();
    if let Some(id) = ids
        .iter()
        .find(|id| driver_of(saved.get(id.as_str())) == Some(ANTIGRAVITY))
    {
        return Some(antigravity(id));
    }
    if let Some(id) = ids
        .iter()
        .find(|id| is_antigravity_agent(saved.get(id.as_str())))
    {
        return Some(Instance {
            id: (*id).clone(),
            via: Some(GoogleVia::AcpRegistry),
        });
    }
    providers
        .iter()
        .find(|provider| {
            provider.driver.as_deref() == Some(ANTIGRAVITY)
                && provider.enabled
                && provider.status != ProviderStatus::Disabled
        })
        .map(|provider| antigravity(&provider.instance_id))
}

/// Whether a saved instance runs Antigravity's agent from the ACP registry,
/// as upstream's `isConfiguredAcpRegistryAgent`.
pub(crate) fn is_antigravity_agent(instance: Option<&Value>) -> bool {
    if driver_of(instance) != Some(ACP_REGISTRY) {
        return false;
    }
    let Some(config) = instance.and_then(|instance| instance.get("config")) else {
        return false;
    };
    config.get("source").and_then(Value::as_str) != Some("local")
        && config.get("agentId").and_then(Value::as_str) == Some(ANTIGRAVITY_ACP_AGENT)
}

fn driver_of(instance: Option<&Value>) -> Option<&str> {
    instance?.get("driver")?.as_str()
}

/// The provider the server reports for `instance`.
pub fn provider<'a>(providers: &'a [ServerProvider], instance: &str) -> Option<&'a ServerProvider> {
    providers
        .iter()
        .find(|provider| provider.instance_id == instance)
}

/// The settings to save to add Google: the default Antigravity instance,
/// turned on, as upstream's Enable Antigravity does.
pub fn google_to_add() -> (&'static str, Value) {
    google_to_add_in(GoogleMode::Managed)
}

/// The settings to save to add Google in `mode`: local `agy` CLI (`Existing`)
/// or the server-managed runtime (`Managed`).
pub fn google_to_add_in(mode: GoogleMode) -> (&'static str, Value) {
    match mode {
        GoogleMode::Existing => (
            ANTIGRAVITY,
            json!({
                "driver": ANTIGRAVITY,
                "enabled": true,
                "config": { "enabled": true, "setupMode": "existing" },
            }),
        ),
        GoogleMode::Managed => (
            ANTIGRAVITY,
            json!({ "driver": ANTIGRAVITY, "enabled": true }),
        ),
    }
}

/// Whether a saved instance is on, as upstream's
/// `resolveProviderInstanceEnabled`: off when it or its config says so,
/// else what it says, else the driver's default. Codex and Claude start
/// on; Antigravity starts off.
pub fn is_enabled(saved: Option<&Value>, driver: &str) -> bool {
    let flag = |value: Option<&Value>| value.and_then(|value| value.get("enabled")?.as_bool());
    let own = flag(saved);
    let config = flag(saved.and_then(|saved| saved.get("config")));
    if own == Some(false) || config == Some(false) {
        return false;
    }
    own.or(config).unwrap_or(driver != ANTIGRAVITY)
}

/// How Codex runs: with the user's own CLI and its sign-in, or with a copy
/// the server installs and signs in with ChatGPT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexMode {
    Existing,
    Managed,
}

/// How Google runs: with the user's own `agy` CLI and its sign-in, or with the server-managed ACP runtime and isolated profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoogleMode {
    Existing,
    Managed,
}

/// Google's explicit mode, or the provider's effective mode when the setting is omitted.
/// An older server with no mode in its status keeps the managed default.
pub fn google_mode(saved: Option<&Value>, provider: Option<&ServerProvider>) -> GoogleMode {
    let mode = saved
        .and_then(|saved| saved.get("config"))
        .and_then(|config| config.get("setupMode"))
        .and_then(Value::as_str)
        .or_else(|| provider.and_then(|provider| provider.setup_mode.as_deref()));
    match mode {
        Some("existing") => GoogleMode::Existing,
        _ => GoogleMode::Managed,
    }
}

/// Whether `provider` runs the user's own `agy`, as its mode asks, so a
/// sign-in there is the one the user's terminal has. A server that ignores
/// the mode, as upstream's does, runs its own ACP runtime and signs in to it.
pub fn runs_own_agy(saved: Option<&Value>, provider: Option<&ServerProvider>) -> bool {
    google_mode(saved, provider) == GoogleMode::Existing
        && provider.is_none_or(|provider| {
            provider.setup_mode.as_deref() == Some("existing") || !signs_in_through_server(provider)
        })
}

/// The enabled Google instances of a server that run with the user's own
/// `agy` CLI and its sign-in.
pub fn local_google(config: &ServerConfig) -> impl Iterator<Item = &ServerProvider> {
    let saved = &config.settings.provider_instances;
    config.providers.iter().filter(|provider| {
        provider.driver.as_deref() == Some(ANTIGRAVITY)
            && provider.enabled
            && google_mode(saved.get(&provider.instance_id), Some(provider)) == GoogleMode::Existing
    })
}

/// Codex's mode in its saved settings, as upstream's `readCodexSetupMode`.
pub fn codex_mode(saved: Option<&Value>) -> CodexMode {
    let mode = saved
        .and_then(|saved| saved.get("config"))
        .and_then(|config| config.get("setupMode"))
        .and_then(Value::as_str);
    if mode == Some("managed") {
        CodexMode::Managed
    } else {
        CodexMode::Existing
    }
}

/// The path the user set for the service's binary, `None` for automatic.
pub fn binary_path(saved: Option<&Value>) -> Option<String> {
    saved?
        .get("config")?
        .get("binaryPath")?
        .as_str()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
}

/// The binary a sign-in runs: the path the user saved, else the one the
/// server says it runs, which is a full path when the server found it off
/// `PATH`, as Anthropic's installer leaves Claude Code.
pub fn run_binary(saved: Option<&Value>, provider: Option<&ServerProvider>) -> Option<String> {
    binary_path(saved).or_else(|| {
        provider?
            .binary_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
    })
}

/// The saved instance, or a new one of `driver`, with its config.
fn instance_with(saved: Option<&Value>, driver: &str) -> (Map<String, Value>, Map<String, Value>) {
    let instance = match saved {
        Some(Value::Object(instance)) => instance.clone(),
        _ => Map::from_iter([("driver".to_owned(), driver.into())]),
    };
    let config = match instance.get("config") {
        Some(Value::Object(config)) => config.clone(),
        _ => Map::new(),
    };
    (instance, config)
}

fn joined(mut instance: Map<String, Value>, config: Map<String, Value>) -> Value {
    if config.is_empty() {
        instance.remove("config");
    } else {
        instance.insert("config".to_owned(), Value::Object(config));
    }
    Value::Object(instance)
}

/// The instance to save with its binary at `path`, or found automatically
/// when `None`, keeping the rest as saved.
pub fn with_binary_path(saved: Option<&Value>, driver: &str, path: Option<&str>) -> Value {
    let (instance, mut config) = instance_with(saved, driver);
    match path.map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) => config.insert("binaryPath".to_owned(), path.into()),
        None => config.remove("binaryPath"),
    };
    joined(instance, config)
}

/// The instance to save running Claude Code in the config folder `path`,
/// or in its own home when `None`, keeping the rest as saved.
pub fn with_home_path(saved: Option<&Value>, driver: &str, path: Option<&str>) -> Value {
    let (instance, mut config) = instance_with(saved, driver);
    match path.map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) => config.insert("homePath".to_owned(), path.into()),
        None => config.remove("homePath"),
    };
    joined(instance, config)
}

/// The home the instance's saved settings run it in, `None` for its own.
pub fn home_path(saved: Option<&Value>) -> Option<String> {
    saved?
        .get("config")?
        .get("homePath")?
        .as_str()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
}

/// The instance to save turned on or off, keeping the rest as saved.
pub fn with_enabled(saved: Option<&Value>, driver: &str, on: bool) -> Value {
    let (mut instance, mut config) = instance_with(saved, driver);
    instance.insert("enabled".to_owned(), on.into());
    // A config that turned it off would otherwise win over the switch.
    if config.contains_key("enabled") {
        config.insert("enabled".to_owned(), on.into());
    }
    joined(instance, config)
}

/// Codex saved in `mode`, turned on, as upstream's `onModeChange`.
pub fn with_codex_mode(saved: Option<&Value>, mode: CodexMode) -> Value {
    let (mut instance, mut config) = instance_with(saved, CODEX);
    instance.insert("enabled".to_owned(), true.into());
    config.insert("enabled".to_owned(), true.into());
    let mode = match mode {
        CodexMode::Existing => "existing",
        CodexMode::Managed => "managed",
    };
    config.insert("setupMode".to_owned(), mode.into());
    joined(instance, config)
}

/// Google saved in `mode`, turned on.
pub fn with_google_mode(saved: Option<&Value>, mode: GoogleMode) -> Value {
    let (mut instance, mut config) = instance_with(saved, ANTIGRAVITY);
    instance.insert("enabled".to_owned(), true.into());
    config.insert("enabled".to_owned(), true.into());
    let mode = match mode {
        GoogleMode::Existing => "existing",
        GoogleMode::Managed => "managed",
    };
    config.insert("setupMode".to_owned(), mode.into());
    joined(instance, config)
}

/// What a card's header says about its service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// The server has not reported it yet.
    Checking,
    Disabled,
    NotInstalled,
    SignedOut,
    /// Google's runtime is there, and its check does not sign in.
    SignInUnchecked,
    NeedsAttention,
    Unavailable,
    SignedIn,
    Available,
}

/// The dot beside the status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ready,
    Warning,
    Error,
    /// Nothing wrong, nothing confirmed.
    Neutral,
    Disabled,
}

/// Antigravity's own check finds its runtime but not whether Google is
/// signed in, as upstream's `isAntigravitySignInUnchecked`.
fn sign_in_unchecked(provider: &ServerProvider) -> bool {
    let auth = provider.auth.as_ref();
    provider.driver.as_deref() == Some(ANTIGRAVITY)
        && provider.installed
        && provider.status == ProviderStatus::Warning
        && auth.is_none_or(|auth| {
            auth.status == AuthStatus::Unknown
                && matches!(
                    auth.kind.as_deref(),
                    None | Some("oauth-personal" | "oauth-business")
                )
        })
}

/// The card's status, as upstream's `getProviderSummary`, for a service the
/// user turned on (`enabled`) or off.
pub fn status(provider: Option<&ServerProvider>, enabled: bool) -> Status {
    if !enabled {
        return Status::Disabled;
    }
    let Some(provider) = provider else {
        return Status::Checking;
    };
    let auth = provider.auth.as_ref().map(|auth| auth.status);
    if provider.status == ProviderStatus::Disabled {
        Status::Disabled
    } else if !provider.installed {
        Status::NotInstalled
    } else if auth == Some(AuthStatus::Unauthenticated) {
        Status::SignedOut
    } else if sign_in_unchecked(provider) {
        Status::SignInUnchecked
    } else if provider.status == ProviderStatus::Warning {
        Status::NeedsAttention
    } else if provider.status == ProviderStatus::Error {
        Status::Unavailable
    } else if auth == Some(AuthStatus::Authenticated) {
        Status::SignedIn
    } else {
        Status::Available
    }
}

/// How a provider is signed in, beside its status, as upstream's
/// `providerAuthLabel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthMethodLabel {
    /// A custom API endpoint, which tern names in the user's language.
    CustomEndpoint,
    /// A product or plan name, such as "Claude Max".
    Named(String),
}

/// The sign-in method a status names, for a provider signed in or out.
pub fn auth_method(provider: Option<&ServerProvider>) -> Option<AuthMethodLabel> {
    let auth = provider?.auth.as_ref()?;
    if auth.kind.as_deref() == Some("customEndpoint") {
        return Some(AuthMethodLabel::CustomEndpoint);
    }
    auth.label
        .clone()
        .or_else(|| auth.kind.clone())
        .map(|label| plan_name(&label))
        .filter(|label| !label.is_empty())
        .map(AuthMethodLabel::Named)
}

/// A plan as the Usage page names it, from the server's sign-in label
/// ("Claude Max Subscription" reads "Claude Max") or from the tier or the
/// subscription a saved Claude sign-in keeps (`default_claude_max_5x` reads
/// "Claude Max 5x").
pub fn plan_label(plan: &str) -> String {
    let raw = plan.trim().to_ascii_lowercase();
    let tier = raw.strip_prefix("default_").unwrap_or(&raw);
    let tier = tier.strip_prefix("claude_").unwrap_or(tier);
    let known = match tier {
        "pro" => "Claude Pro",
        "max" => "Claude Max",
        "max_5x" => "Claude Max 5x",
        "max_20x" => "Claude Max 20x",
        "ultra" => "Claude Ultra",
        "team" => "Claude Team",
        "enterprise" => "Claude Enterprise",
        _ => return plan_name(plan),
    };
    known.to_owned()
}

/// A plan as the card names it: "Claude Max", not "Claude Max
/// Subscription", since the card already says it is signed in.
fn plan_name(label: &str) -> String {
    let label = label.trim();
    let name = [" Subscription", " subscription", " 구독"]
        .into_iter()
        .find_map(|suffix| label.strip_suffix(suffix))
        .unwrap_or(label);
    name.trim().to_owned()
}

/// The dot's tone, as upstream's `getProviderStatusKey` with one change:
/// upstream takes it from the server's status, which calls a signed-out
/// Codex an error and a signed-out Antigravity a warning. tern keys a
/// signed-out provider on its sign-in instead, so every one reads the same,
/// as a warning. An error is left for a provider that is not installed or
/// that fails for another reason.
pub fn tone(provider: Option<&ServerProvider>, enabled: bool) -> Tone {
    if !enabled {
        return Tone::Disabled;
    }
    let Some(provider) = provider else {
        return Tone::Warning;
    };
    if provider.status == ProviderStatus::Disabled {
        return Tone::Disabled;
    }
    if !provider.installed {
        return Tone::Error;
    }
    let signed_out = provider
        .auth
        .as_ref()
        .is_some_and(|auth| auth.status == AuthStatus::Unauthenticated);
    if signed_out {
        return Tone::Warning;
    }
    if sign_in_unchecked(provider) {
        return Tone::Neutral;
    }
    match provider.status {
        ProviderStatus::Ready => Tone::Ready,
        ProviderStatus::Error => Tone::Error,
        ProviderStatus::Disabled => Tone::Disabled,
        ProviderStatus::Warning | ProviderStatus::Unknown => Tone::Warning,
    }
}

/// A version to show: Antigravity's build names as dates, numbers with a
/// `v`, as upstream's `getProviderVersionLabel`.
pub fn version_label(version: Option<&str>) -> Option<String> {
    let version = version?.trim();
    if version.is_empty() {
        return None;
    }
    if let Some(rest) = version.strip_prefix("agy_acp_server_") {
        let mut parts = rest.splitn(3, '_');
        let date = parts.next().unwrap_or_default();
        let build = parts.next().unwrap_or_default();
        let candidate = parts.next();
        let valid = date.len() == 8
            && date.bytes().all(|byte| byte.is_ascii_digit())
            && !build.is_empty()
            && build.bytes().all(|byte| byte.is_ascii_digit())
            && candidate.is_none_or(|candidate| {
                !candidate.is_empty()
                    && candidate
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            });
        if valid {
            let label = format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..]);
            return Some(match candidate {
                Some(candidate) => format!("{label} {candidate}"),
                None => label,
            });
        }
    }
    Some(if version.starts_with(|char: char| char.is_ascii_digit()) {
        format!("v{version}")
    } else {
        version.to_owned()
    })
}

/// What the account row says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountLine {
    /// Signed in, with the account when the provider names it.
    SignedIn(Option<String>),
    Starting,
    Verifying,
    /// The page is open, or ready to open, in the browser.
    FinishInBrowser,
    /// Enter this code on the page.
    EnterCode(String),
    FinishInTerminal,
    EnterCredentials,
    /// Sign in through the server.
    SignIn,
    /// Claude Code's CLI, which signs in, is not on the server's computer.
    NeedsClaudeCode,
    /// The service's CLI keeps its own sign-in, and is signed out.
    SignInWithCli,
    /// The server does not know whether it is signed in.
    Unknown,
    /// The provider offers no sign-in here.
    ExternalSetup,
}

/// What the account row offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountAction {
    /// Starts a sign-in through the server.
    SignIn,
    /// Starts one again after a failed or cancelled one.
    RetrySignIn,
    /// Signs in with another account.
    ChangeAccount,
    /// Opens the ChatGPT account picker, for a Codex with saved accounts.
    ChooseAccount,
    /// Opens the sign-in page.
    OpenPage(String),
    /// Copies the sign-in page's address.
    CopyLink(String),
    /// Stops the sign-in under way.
    Cancel,
    SignOut,
    /// Runs the CLI's own sign-in in a terminal.
    RunLogin,
    /// Opens the provider's setup guide.
    OpenDocs(String),
}

/// The account row of a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub line: AccountLine,
    pub actions: Vec<AccountAction>,
    /// Why the last sign-in failed, in the server's words.
    pub failure: Option<String>,
    /// The step the sign-in waits on that the card shows under the row: a
    /// terminal's output, or the fields to fill in.
    pub step: Option<AuthInteraction>,
}

/// How to install Claude Code, on every system it runs on.
pub const CLAUDE_CODE_SETUP: &str = "https://code.claude.com/docs/en/setup";

/// Whether Claude accounts can sign in on a server that lists `providers`:
/// Claude Code's CLI runs the sign-in, so not while the server cannot find
/// it.
pub fn can_add_claude_accounts(providers: &[ServerProvider]) -> bool {
    !provider(providers, Service::Claude.default_instance()).is_some_and(lacks_claude_cli)
}

/// Whether the server signs `provider` in itself.
pub fn signs_in_through_server(provider: &ServerProvider) -> bool {
    provider
        .setup
        .as_ref()
        .is_some_and(|setup| setup.can_authenticate)
}

/// The ChatGPT accounts saved before, as upstream's account picker lists
/// them.
pub fn chatgpt_profiles(methods: &[AuthMethod]) -> Vec<&AuthMethod> {
    methods
        .iter()
        .filter(|method| method.id.starts_with(CHATGPT_PROFILE))
        .collect()
}

const CHATGPT_PROFILE: &str = "chatgpt-profile:";
/// The picker's choice to sign in with an account not saved yet.
pub const CHATGPT_OTHER_ACCOUNT: &str = "chatgpt-change-account";

/// The account the picker starts on: the chosen one while it is still
/// listed, else the first saved, else another account.
pub fn picked_account(methods: &[AuthMethod], chosen: Option<&str>) -> String {
    let profiles = chatgpt_profiles(methods);
    match chosen {
        Some(CHATGPT_OTHER_ACCOUNT) => CHATGPT_OTHER_ACCOUNT.to_owned(),
        Some(chosen) if profiles.iter().any(|profile| profile.id == chosen) => chosen.to_owned(),
        _ => profiles
            .first()
            .map_or(CHATGPT_OTHER_ACCOUNT, |profile| profile.id.as_str())
            .to_owned(),
    }
}

/// The account row for `service`, as upstream's
/// `ProviderAuthenticationSection` for a provider the server signs in, and
/// as its summary for one whose CLI keeps its own sign-in. `auth` is the
/// server's sign-in state, for a provider it signs in. `cli_login` says
/// whether tern can launch the CLI's sign-in for this provider and server.
pub fn account(
    service: Service,
    provider: &ServerProvider,
    auth: Option<&AuthState>,
    enabled: bool,
    cli_login: bool,
) -> Account {
    if service == Service::Claude && enabled && lacks_claude_cli(provider) {
        return Account {
            line: AccountLine::NeedsClaudeCode,
            actions: vec![AccountAction::OpenDocs(CLAUDE_CODE_SETUP.to_owned())],
            failure: None,
            step: None,
        };
    }
    let provider_auth = provider.auth.as_ref();
    let email = provider_auth
        .and_then(|auth| auth.email.as_deref())
        .map(str::trim)
        .filter(|email| !email.is_empty())
        .map(str::to_owned);
    let authenticated = provider_auth.is_some_and(|auth| auth.status == AuthStatus::Authenticated);
    if !signs_in_through_server(provider) {
        let unauthenticated =
            provider_auth.is_some_and(|auth| auth.status == AuthStatus::Unauthenticated);
        let (line, actions) = if authenticated {
            (AccountLine::SignedIn(email), Vec::new())
        } else if unauthenticated {
            let run = cli_login && enabled && provider.installed && service.login_args().is_some();
            (
                AccountLine::SignInWithCli,
                run.then_some(AccountAction::RunLogin).into_iter().collect(),
            )
        } else {
            (AccountLine::Unknown, Vec::new())
        };
        return Account {
            line,
            actions,
            failure: None,
            step: None,
        };
    }

    let phase = auth.map(|auth| auth.phase);
    let active = phase.is_some_and(|phase| phase.is_active());
    let signed_in = authenticated
        || (provider_auth.is_none_or(|auth| auth.status == AuthStatus::Unknown)
            && phase == Some(tern_protocol::provider_setup::AuthPhase::Succeeded));
    let interaction = auth.and_then(|auth| auth.interaction.as_ref());
    let methods = auth.and_then(|auth| auth.methods.as_deref());
    let url = match interaction {
        Some(AuthInteraction::Browser { url, .. } | AuthInteraction::DeviceCode { url, .. }) => {
            Some(url.clone())
        }
        _ => auth.and_then(|auth| auth.authorization_url.clone()),
    };
    let external = !active && !signed_in && methods.is_some_and(<[AuthMethod]>::is_empty);
    use tern_protocol::provider_setup::AuthPhase;
    let line = if active {
        match (phase, interaction) {
            (Some(AuthPhase::Starting), _) => AccountLine::Starting,
            (Some(AuthPhase::Verifying), _) => AccountLine::Verifying,
            (_, Some(AuthInteraction::Terminal { .. })) => AccountLine::FinishInTerminal,
            (_, Some(AuthInteraction::Credentials { .. })) => AccountLine::EnterCredentials,
            (_, Some(AuthInteraction::DeviceCode { user_code, .. })) => {
                AccountLine::EnterCode(user_code.clone())
            }
            _ => AccountLine::FinishInBrowser,
        }
    } else if signed_in {
        AccountLine::SignedIn(email)
    } else if external {
        AccountLine::ExternalSetup
    } else {
        AccountLine::SignIn
    };

    let mut actions = Vec::new();
    if let Some(url) = &url {
        actions.push(AccountAction::OpenPage(url.clone()));
        actions.push(AccountAction::CopyLink(url.clone()));
    }
    let documentation = provider
        .setup
        .as_ref()
        .and_then(|setup| setup.documentation_url.clone());
    if external {
        actions.extend(documentation.map(AccountAction::OpenDocs));
    } else if active {
        if auth.is_some_and(|auth| auth.flow_id.is_some()) {
            actions.push(AccountAction::Cancel);
        }
    } else if enabled && provider.installed && auth.is_some() {
        let saved_accounts = service == Service::Codex
            && methods.is_some_and(|methods| !chatgpt_profiles(methods).is_empty());
        actions.push(if saved_accounts {
            AccountAction::ChooseAccount
        } else if signed_in {
            AccountAction::ChangeAccount
        } else if matches!(phase, Some(AuthPhase::Failed | AuthPhase::Cancelled)) {
            AccountAction::RetrySignIn
        } else {
            AccountAction::SignIn
        });
        // The existing agy signs in here as well as in a terminal. Never
        // offer a local command for a managed profile or an active flow.
        if cli_login
            && !signed_in
            && service == Service::Google
            && provider.setup_mode.as_deref() == Some("existing")
        {
            actions.push(AccountAction::RunLogin);
        }
    }
    let can_logout = provider_auth
        .and_then(|auth| auth.can_logout)
        .unwrap_or(true);
    if !active && signed_in && can_logout && auth.is_some() {
        actions.push(AccountAction::SignOut);
    }
    Account {
        line,
        actions,
        failure: auth
            .filter(|auth| auth.phase == AuthPhase::Failed)
            .and_then(|auth| auth.message.clone())
            .filter(|message| !message.trim().is_empty()),
        step: interaction
            .filter(|interaction| {
                matches!(
                    interaction,
                    AuthInteraction::Terminal { .. } | AuthInteraction::Credentials { .. }
                )
            })
            .cloned(),
    }
}

/// What the runtime row says, for a service the server installs.
#[derive(Debug, Clone, PartialEq)]
pub enum InstallLine {
    Checking,
    /// Megabytes so far, and of how many when known.
    Downloading(f64, Option<f64>),
    Extracting,
    Verifying,
    Installed,
    /// Codex runs the copy installed on the computer, of this version.
    UsingLocal(Option<String>),
    /// Codex runs the copy the server installed, of this version.
    Managed(Option<String>),
    /// A path the user set, which the server could not run.
    CustomUnavailable,
    /// A path the user set, not checked while the service is off.
    CustomUnchecked,
    /// Not installed, a download of this many megabytes.
    Download(u64),
    NotInstalled,
}

/// What the runtime row offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallAction {
    Install,
    Update,
    Reinstall,
    RetryInstall,
    /// Installs the server's own copy beside one found on the computer.
    InstallManaged,
    Cancel,
    /// Deletes the copy the server downloaded.
    Remove,
}

/// The runtime row.
#[derive(Debug, Clone, PartialEq)]
pub struct Install {
    pub line: InstallLine,
    pub actions: Vec<InstallAction>,
    /// The server cannot install it here, so a path has to be set.
    pub cannot_install: bool,
    /// What the server said about the last install, when it says more than
    /// the line.
    pub message: Option<String>,
}

const MEGABYTE: f64 = 1_000_000.;

/// The runtime row, as upstream's `ProviderSetupSection`, and for Codex as
/// its `CodexSetupSection`: a Codex already on the computer is used as it
/// is, and only the server's own copy updates. `install` is the server's
/// install state, `None` until it sends it, and `custom` whether the user
/// set a path for the binary.
pub fn install(
    service: Service,
    provider: &ServerProvider,
    install: Option<&InstallState>,
    custom: bool,
    enabled: bool,
) -> Install {
    use tern_protocol::provider_setup::InstallPhase;
    let can_install = provider
        .setup
        .as_ref()
        .is_some_and(|setup| setup.can_install);
    if service == Service::Claude {
        return claude_sdk(can_install, install);
    }
    let installed = provider.installed
        || (!custom && install.is_some_and(|install| install.installed_version.is_some()));
    let phase = install.map(|install| install.phase);
    let active = phase.is_some_and(InstallPhase::is_active);
    let line = match install {
        None => InstallLine::Checking,
        Some(install) => match install.phase {
            InstallPhase::Downloading => InstallLine::Downloading(
                install.downloaded_bytes as f64 / MEGABYTE,
                install.total_bytes.map(|total| total as f64 / MEGABYTE),
            ),
            InstallPhase::Extracting => InstallLine::Extracting,
            InstallPhase::Verifying => InstallLine::Verifying,
            _ if installed && service == Service::Codex => {
                let version = install
                    .installed_version
                    .as_deref()
                    .and_then(|version| version_label(Some(version)));
                if install.source.as_deref() == Some("local") {
                    InstallLine::UsingLocal(version)
                } else {
                    InstallLine::Managed(version)
                }
            }
            _ if installed => InstallLine::Installed,
            _ if custom && enabled => InstallLine::CustomUnavailable,
            _ if custom => InstallLine::CustomUnchecked,
            _ => match install.total_bytes.filter(|total| *total > 0) {
                Some(total) => InstallLine::Download((total as f64 / MEGABYTE).ceil() as u64),
                None => InstallLine::NotInstalled,
            },
        },
    };
    let mut actions = Vec::new();
    if active {
        if install.is_some_and(|install| install.operation_id.is_some()) {
            actions.push(InstallAction::Cancel);
        }
    } else if can_install && service == Service::Codex {
        // Codex offers an update of the server's own copy only.
        let update = install.is_some_and(|state| {
            state.source.as_deref() != Some("local")
                && state.installed_version.is_some()
                && state.version.is_some()
                && state.version != state.installed_version
        });
        if update {
            actions.push(InstallAction::Update);
        } else if !installed {
            actions.push(
                if matches!(phase, Some(InstallPhase::Failed | InstallPhase::Cancelled)) {
                    InstallAction::RetryInstall
                } else {
                    InstallAction::Install
                },
            );
        }
    } else if can_install {
        let state = install;
        actions.push(
            match state.and_then(|state| state.installed_version.as_ref()) {
                Some(installed_version) => {
                    if state
                        .and_then(|state| state.version.as_ref())
                        .is_some_and(|version| version != installed_version)
                    {
                        InstallAction::Update
                    } else {
                        InstallAction::Reinstall
                    }
                }
                None if matches!(phase, Some(InstallPhase::Failed | InstallPhase::Cancelled)) => {
                    InstallAction::RetryInstall
                }
                None if installed => InstallAction::InstallManaged,
                None => InstallAction::Install,
            },
        );
    }
    if !active && install.is_some_and(|install| install.can_remove) {
        actions.push(InstallAction::Remove);
    }
    Install {
        line,
        actions,
        cannot_install: !installed && !can_install,
        message: install
            .filter(|_| !active)
            .and_then(|install| install.message.clone())
            .filter(|message| !message.trim().is_empty()),
    }
}

/// Claude's runtime row, which is the Claude Agent SDK the server installs
/// rather than the `claude` it runs: the server says the SDK is there in
/// `installed_version`, its own copy or one it found (`source: "local"`).
/// The version is pinned by the server, so it offers no update.
fn claude_sdk(can_install: bool, install: Option<&InstallState>) -> Install {
    use tern_protocol::provider_setup::InstallPhase;
    let Some(state) = install else {
        return Install {
            line: InstallLine::Checking,
            actions: Vec::new(),
            cannot_install: !can_install,
            message: None,
        };
    };
    let version = state
        .installed_version
        .as_deref()
        .and_then(|version| version_label(Some(version)));
    let local = state.source.as_deref() == Some("local");
    let installed = state.installed_version.is_some();
    let failed = matches!(state.phase, InstallPhase::Failed | InstallPhase::Cancelled);
    let line = match state.phase {
        InstallPhase::Downloading => InstallLine::Downloading(
            state.downloaded_bytes as f64 / MEGABYTE,
            state.total_bytes.map(|total| total as f64 / MEGABYTE),
        ),
        InstallPhase::Extracting => InstallLine::Extracting,
        InstallPhase::Verifying => InstallLine::Verifying,
        _ if installed && local => InstallLine::UsingLocal(version),
        _ if installed => InstallLine::Managed(version),
        _ => InstallLine::NotInstalled,
    };
    let active = state.phase.is_active();
    let mut actions = Vec::new();
    if active {
        if state.operation_id.is_some() {
            actions.push(InstallAction::Cancel);
        }
    } else if can_install && !installed {
        actions.push(if failed {
            InstallAction::RetryInstall
        } else {
            InstallAction::Install
        });
    }
    if !active && installed && !local && state.can_remove {
        actions.push(InstallAction::Remove);
    }
    Install {
        line,
        actions,
        cannot_install: !installed && !can_install,
        message: (!active)
            .then(|| state.message.clone())
            .flatten()
            .filter(|message| !message.trim().is_empty()),
    }
}

/// Whether Claude Code's card leaves out the Claude Agent SDK's row: once the
/// SDK is installed, with nothing under way and nothing the server said, there
/// is nothing left to do there.
pub fn claude_sdk_settled(install: &Install) -> bool {
    matches!(
        install.line,
        InstallLine::UsingLocal(_) | InstallLine::Managed(_)
    ) && install.message.is_none()
        && install
            .actions
            .iter()
            .all(|action| *action == InstallAction::Remove)
}

/// Whether Claude Code's card offers the SDK's removal beside its refresh, as
/// Google's card offers its own: the row that would offer it is out of the
/// card, and the server can remove its copy. One the server found beside its
/// adapter is not its to remove.
pub fn claude_sdk_removal_in_header(install: &Install) -> bool {
    claude_sdk_settled(install) && install.actions.contains(&InstallAction::Remove)
}

/// Whether a turn on a provider can go for want of the Claude Agent SDK.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnSdk {
    /// It goes: the provider is not Claude, its server does not install the
    /// SDK, has not said yet, or has it.
    Ready,
    /// It waits for the user to install the SDK.
    Missing,
    /// It waits for the install under way.
    Installing,
}

/// Whether a turn on `provider` waits for the Claude Agent SDK, from the
/// install state its server sent, or before that from the provider's own
/// status. When neither says it is missing, it does not wait.
pub fn turn_sdk(provider: &ServerProvider, install: Option<&InstallState>) -> TurnSdk {
    let claude = provider.driver.as_deref() == Some(CLAUDE);
    let can_install = provider
        .setup
        .as_ref()
        .is_some_and(|setup| setup.can_install);
    match install {
        Some(state) if claude && can_install && state.installed_version.is_none() => {
            if state.phase.is_active() {
                TurnSdk::Installing
            } else {
                TurnSdk::Missing
            }
        }
        None if claude && can_install && lacks_claude_sdk(provider) => TurnSdk::Missing,
        _ => TurnSdk::Ready,
    }
}

/// Whether the card shows a runtime row: Google always, Codex when the
/// server runs its own copy.
pub fn has_runtime(service: Service, codex_mode: CodexMode) -> bool {
    match service {
        Service::Google => true,
        Service::Codex => codex_mode == CodexMode::Managed,
        // The Claude Agent SDK's row depends on the server: `shows_runtime`.
        Service::Claude => false,
    }
}

/// Whether the card shows a runtime row, taking Google's CLI mode and the
/// server's own install capability into account. A remote upstream server
/// that ignores `setupMode: "existing"` still reports `can_install: true` and
/// keeps its runtime row.
pub fn shows_runtime(
    service: Service,
    codex_mode: CodexMode,
    google_mode: GoogleMode,
    provider: &ServerProvider,
) -> bool {
    match service {
        Service::Codex => codex_mode == CodexMode::Managed,
        // Its row is the Claude Agent SDK, which a server that installs it says.
        Service::Claude => provider
            .setup
            .as_ref()
            .is_some_and(|setup| setup.can_install),
        Service::Google => {
            google_mode == GoogleMode::Managed
                || provider
                    .setup
                    .as_ref()
                    .is_some_and(|setup| setup.can_install)
        }
    }
}

/// What tern finds at a path the user typed for a binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Missing,
    Folder,
    File { executable: bool },
}

/// What checking a binary path found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathCheck {
    /// No path: the server finds the binary itself.
    Automatic,
    /// A file that can run, at this place.
    Runs(PathBuf),
    /// A command name, which the server looks up on its `PATH`, as the
    /// default `codex` is.
    Command(String),
    /// A relative path, which the server's own folder would decide.
    NotAbsolute,
    Missing(PathBuf),
    Folder(PathBuf),
    NotExecutable(PathBuf),
}

/// Checks `typed`, with `~` for `home`, through `probe`, which looks at the
/// file system. tern checks paths on this computer only.
pub fn check_path(
    typed: &str,
    home: Option<&Path>,
    probe: impl Fn(&Path) -> PathKind,
) -> PathCheck {
    let typed = typed.trim();
    if typed.is_empty() {
        return PathCheck::Automatic;
    }
    let path = match home {
        Some(home) => claude_folders::expand(typed, home),
        None => PathBuf::from(typed),
    };
    if !path.is_absolute() {
        return if typed.contains(is_separator) || typed.starts_with('~') {
            PathCheck::NotAbsolute
        } else {
            PathCheck::Command(typed.to_owned())
        };
    }
    match probe(&path) {
        PathKind::Missing => PathCheck::Missing(path),
        PathKind::Folder => PathCheck::Folder(path),
        PathKind::File { executable: false } => PathCheck::NotExecutable(path),
        PathKind::File { executable: true } => PathCheck::Runs(path),
    }
}

/// What is at `path` on this computer.
#[cfg(not(target_family = "wasm"))]
pub fn probe(path: &Path) -> PathKind {
    match std::fs::metadata(path) {
        Err(_) => PathKind::Missing,
        Ok(metadata) if metadata.is_dir() => PathKind::Folder,
        Ok(metadata) => PathKind::File {
            executable: runs(path, &metadata),
        },
    }
}

/// Whether a file at `path` runs: an execute bit is set.
#[cfg(unix)]
fn runs(_path: &Path, metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o111 != 0
}

/// Whether a file at `path` runs: Windows runs a file by its extension.
#[cfg(windows)]
fn runs(path: &Path, _metadata: &std::fs::Metadata) -> bool {
    tern_core::cli::runs_by_extension(path, std::env::var_os("PATHEXT").as_deref())
}

/// A message of the server's that tern words itself, in the user's
/// language: those of Google's ACP runtime and sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownMessage {
    CodexChanged,
    CodexIdentity,
    CodexWorkspace,
    /// The server cannot find Claude Code's CLI, `claude`.
    ClaudeCliMissing,
    /// The Claude Agent SDK is not installed (`SDK_MISSING_MESSAGE` in
    /// `tern-server-claude`).
    ClaudeSdkMissing,
    /// The SDK's download did not reach the npm registry.
    ClaudeSdkUnreachable,
    /// The SDK's download did not match the checksum tern pins.
    ClaudeSdkChecksum,
    /// The disk had no room for the SDK.
    ClaudeSdkDiskFull,
    /// The Antigravity ACP runtime is not installed, or cannot be found.
    AcpRuntimeMissing,
    /// The ACP agent could not finish signing in.
    AcpAuthFailed,
    /// Antigravity is installed, and its check does not sign in to Google.
    GoogleUnchecked,
    /// The Google sign-in timed out.
    GoogleSignInExpired,
    GoogleProfileMissing,
    GoogleVersionRequired,
    /// The Google sign-in failed, or the user did not approve it.
    GoogleSignInFailed,
    /// The user's own `agy` signed in, and the server cannot read where it
    /// keeps the sign-in.
    GoogleSignInNotFound,
    GoogleSignInCancelled,
}

/// Which [`KnownMessage`] the server's `message` is, if any.
pub fn known_message(message: &str) -> Option<KnownMessage> {
    let message = message.trim();
    if message
        == "Could not access this ChatGPT workspace. Check its sharing permission and try again."
    {
        Some(KnownMessage::CodexWorkspace)
    } else if message == "Could not verify this ChatGPT account and workspace. Sign in again." {
        Some(KnownMessage::CodexIdentity)
    } else if message == "The ChatGPT connection changed. Choose the account again." {
        Some(KnownMessage::CodexChanged)
    } else if message.starts_with(CLAUDE_CLI_MISSING) {
        Some(KnownMessage::ClaudeCliMissing)
    } else if message.starts_with(CLAUDE_SDK_MISSING) {
        Some(KnownMessage::ClaudeSdkMissing)
    } else if message.starts_with("Could not download the Claude Agent SDK from the npm registry.")
    {
        Some(KnownMessage::ClaudeSdkUnreachable)
    } else if message.starts_with("The Claude Agent SDK download did not match the checksum") {
        Some(KnownMessage::ClaudeSdkChecksum)
    } else if message
        .starts_with("There is not enough free disk space to install the Claude Agent SDK.")
    {
        Some(KnownMessage::ClaudeSdkDiskFull)
    } else if message.starts_with("Antigravity ACP runtime is not installed") {
        Some(KnownMessage::AcpRuntimeMissing)
    } else if message == "The ACP agent could not complete authentication." {
        Some(KnownMessage::AcpAuthFailed)
    } else if message == "Antigravity is installed. Google account access is not checked yet." {
        Some(KnownMessage::GoogleUnchecked)
    } else if message == "Google sign-in expired. Start sign-in again." {
        Some(KnownMessage::GoogleSignInExpired)
    } else if message
        == "No usable Google sign-in was found in this profile. Sign in again from this instance in provider settings."
    {
        Some(KnownMessage::GoogleProfileMissing)
    } else if message
        == "Managed Google sign-in needs a supported Antigravity CLI version (1.5.30 or newer). Update Antigravity and try again."
    {
        Some(KnownMessage::GoogleVersionRequired)
    } else if matches!(
        message,
        "Google sign-in failed. Start sign-in again."
            | "Google sign-in was not approved. Start sign-in again."
            | "Could not start Google sign-in. Try again."
            | "Antigravity could not finish Google sign-in. Start sign-in again."
            | "Antigravity sign-in stopped unexpectedly."
    ) {
        Some(KnownMessage::GoogleSignInFailed)
    } else if message.starts_with("agy signed in, but tern could not find where it keeps") {
        Some(KnownMessage::GoogleSignInNotFound)
    } else if message.starts_with("Google sign-in was cancelled") {
        Some(KnownMessage::GoogleSignInCancelled)
    } else {
        None
    }
}

/// An account's email with its name hidden but its first letter, as
/// upstream hides it: `o•••@example.com`.
pub fn mask_email(email: &str) -> String {
    match email.split_once('@') {
        Some((name, domain)) => {
            let first: String = name.chars().take(1).collect();
            format!("{first}•••@{domain}")
        }
        None => "•••".to_owned(),
    }
}

/// `text` with `email` in it masked, for text the cursor cannot reveal it
/// in, such as a tooltip or a placeholder.
pub fn mask_email_in(text: &str, email: Option<&str>) -> String {
    match email.filter(|email| !email.is_empty()) {
        Some(email) => text.replace(email, &mask_email(email)),
        None => text.to_owned(),
    }
}

/// The command that runs `service`'s own sign-in in `shell`, with the binary
/// the user set or the one on `PATH`.
pub fn login_command(service: Service, binary: Option<&str>, shell: Shell) -> Option<String> {
    let args = service.login_args()?;
    let binary = binary
        .map(str::trim)
        .filter(|binary| !binary.is_empty())
        .or(service.default_binary())?;
    let run = shell.run(binary);
    Some(
        std::iter::once(run.as_str())
            .chain(args.iter().copied())
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// What the refresh on `service`'s card for `instance` asks the server.
/// Claude Code's goes past the probe the server keeps for 5 minutes
/// (`refreshModels`), so the account in use is read again as the others
/// are. Codex reads its sign-in and limits afresh on every check, and for
/// Google `refreshModels` would read its models again in a session of its
/// own, which a refresh of the card does not want, so theirs stay as they
/// were. The automatic refreshes keep the cache.
pub fn card_refresh(service: Service, instance: String) -> RefreshProvidersInput {
    match service {
        Service::Claude => RefreshProvidersInput::past_cache(instance),
        Service::Codex | Service::Google => RefreshProvidersInput::status(Some(instance)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_claudes_card_refresh_goes_past_the_servers_cache() {
        let ask = |service| card_refresh(service, "id".to_owned());
        let claude = ask(Service::Claude);
        assert!(claude.refresh_models && !claude.limits_only);
        assert_eq!(claude.instance_id.as_deref(), Some("id"));
        for service in [Service::Codex, Service::Google] {
            assert!(!ask(service).refresh_models, "{service:?}");
            assert_eq!(ask(service).instance_id.as_deref(), Some("id"));
        }
        // The automatic refreshes keep the cache.
        assert!(!RefreshProvidersInput::limits().refresh_models);
        assert!(!RefreshProvidersInput::status(None).refresh_models);
        assert!(!RefreshProvidersInput::status(Some("id".to_owned())).refresh_models);
    }

    fn provider(instance: &str, driver: &str, fields: Value) -> ServerProvider {
        let mut value = json!({
            "instanceId": instance, "driver": driver, "enabled": true, "installed": true,
            "status": "ready", "auth": { "status": "authenticated" }, "models": [],
        });
        for (key, field) in fields.as_object().unwrap() {
            value[key] = field.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    fn saved(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn auth(fields: Value) -> AuthState {
        let mut value = json!({ "instanceId": "x", "phase": "idle" });
        for (key, field) in fields.as_object().unwrap() {
            value[key] = field.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    fn installing(fields: Value) -> InstallState {
        let mut value = json!({ "driver": "antigravity", "phase": "idle" });
        for (key, field) in fields.as_object().unwrap() {
            value[key] = field.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    fn server_setup() -> Value {
        json!({ "canAuthenticate": true, "canInstall": true })
    }

    // Instances.

    #[test]
    fn codex_and_claude_always_have_their_default_instance() {
        for service in [Service::Codex, Service::Claude] {
            let instance = instance(service, &[], &Map::new()).unwrap();
            assert_eq!(instance.id, service.default_instance());
            assert_eq!(instance.via, None);
        }
    }

    #[test]
    fn google_is_not_added_until_an_acp_instance_exists() {
        // The server lists its default Antigravity instance, turned off.
        let off = provider(
            "antigravity",
            "antigravity",
            json!({ "enabled": false, "status": "disabled" }),
        );
        assert_eq!(
            google_instance(std::slice::from_ref(&off), &Map::new()),
            None
        );
        // Another ACP agent from the registry is not Google.
        let other = saved(
            json!({ "kiro": { "driver": "acpRegistry", "config": { "agentId": "kiro-acp" } } }),
        );
        assert_eq!(google_instance(std::slice::from_ref(&off), &other), None);
        // A local agent that happens to share the id is not the registry's.
        let local = saved(
            json!({ "mine": { "driver": "acpRegistry", "config": { "source": "local", "agentId": "antigravity-acp" } } }),
        );
        assert_eq!(google_instance(&[off], &local), None);
    }

    #[test]
    fn google_is_found_through_either_acp_driver() {
        let added = saved(json!({ "antigravity": { "driver": "antigravity", "enabled": true } }));
        assert_eq!(
            google_instance(&[], &added),
            Some(Instance {
                id: "antigravity".into(),
                via: Some(GoogleVia::Antigravity)
            })
        );
        let named = saved(json!({ "work": { "driver": "antigravity" } }));
        assert_eq!(google_instance(&[], &named).unwrap().id, "work");
        let registry = saved(
            json!({ "agy": { "driver": "acpRegistry", "config": { "agentId": "antigravity-acp" } } }),
        );
        assert_eq!(
            google_instance(&[], &registry),
            Some(Instance {
                id: "agy".into(),
                via: Some(GoogleVia::AcpRegistry)
            })
        );
        // The built-in driver wins over the registry's agent.
        let both = saved(json!({
            "agy": { "driver": "acpRegistry", "config": { "agentId": "antigravity-acp" } },
            "antigravity": { "driver": "antigravity" },
        }));
        assert_eq!(google_instance(&[], &both).unwrap().id, "antigravity");
        // A server that runs it turned on, with nothing saved.
        let on = provider("antigravity", "antigravity", json!({ "status": "warning" }));
        assert_eq!(
            google_instance(&[on], &Map::new()).unwrap().id,
            "antigravity"
        );
    }

    #[test]
    fn adding_google_turns_the_default_antigravity_instance_on() {
        let (id, instance) = google_to_add();
        assert_eq!(id, "antigravity");
        assert_eq!(
            instance,
            json!({ "driver": "antigravity", "enabled": true })
        );
        let added = saved(json!({ id: instance }));
        assert!(google_instance(&[], &added).is_some());
        assert!(is_enabled(added.get(id), "antigravity"));
    }

    #[test]
    fn enabled_follows_the_saved_settings_then_the_drivers_default() {
        assert!(is_enabled(None, "codex"));
        assert!(is_enabled(None, "claudeAgent"));
        assert!(!is_enabled(None, "antigravity"));
        assert!(!is_enabled(Some(&json!({ "enabled": false })), "codex"));
        assert!(!is_enabled(
            Some(&json!({ "enabled": true, "config": { "enabled": false } })),
            "codex"
        ));
        assert!(is_enabled(
            Some(&json!({ "config": { "enabled": true } })),
            "antigravity"
        ));
    }

    // Saved settings.

    #[test]
    fn a_binary_path_is_saved_and_reset_keeping_the_rest() {
        let saved = json!({ "driver": "codex", "usageAccess": "allowed", "config": { "setupMode": "existing" } });
        let set = with_binary_path(Some(&saved), "codex", Some("  /opt/codex  "));
        assert_eq!(set["config"]["binaryPath"], "/opt/codex");
        assert_eq!(set["config"]["setupMode"], "existing");
        assert_eq!(set["usageAccess"], "allowed");
        assert_eq!(binary_path(Some(&set)).as_deref(), Some("/opt/codex"));
        let reset = with_binary_path(Some(&set), "codex", None);
        assert_eq!(binary_path(Some(&reset)), None);
        assert_eq!(reset["config"]["setupMode"], "existing");
        // Nothing saved before: a new instance of the driver.
        let new = with_binary_path(None, "claudeAgent", Some("/x/claude"));
        assert_eq!(
            new,
            json!({ "driver": "claudeAgent", "config": { "binaryPath": "/x/claude" } })
        );
        // Clearing it on an instance with nothing else leaves no config.
        assert_eq!(
            with_binary_path(Some(&new), "claudeAgent", Some("   ")),
            json!({ "driver": "claudeAgent" })
        );
    }

    #[test]
    fn switching_a_claude_account_sets_only_the_home() {
        let saved = json!({ "driver": "claudeAgent", "config": { "binaryPath": "/x/claude", "launchArgs": "--verbose" } });
        let folder = with_home_path(Some(&saved), "claudeAgent", Some("/t/claude-profiles/a"));
        assert_eq!(
            folder,
            json!({ "driver": "claudeAgent", "config": { "binaryPath": "/x/claude", "launchArgs": "--verbose", "homePath": "/t/claude-profiles/a" } })
        );
        assert_eq!(
            home_path(Some(&folder)).as_deref(),
            Some("/t/claude-profiles/a")
        );
        // Back to its own home, as it was saved.
        assert_eq!(with_home_path(Some(&folder), "claudeAgent", None), saved);
        assert_eq!(home_path(Some(&saved)), None);
    }

    #[test]
    fn the_switch_also_overrides_a_config_that_turned_it_off() {
        let saved = json!({ "driver": "codex", "config": { "enabled": false } });
        let on = with_enabled(Some(&saved), "codex", true);
        assert!(is_enabled(Some(&on), "codex"));
        let off = with_enabled(Some(&on), "codex", false);
        assert!(!is_enabled(Some(&off), "codex"));
    }

    #[test]
    fn codex_mode_switches_between_its_cli_and_the_servers_copy() {
        assert_eq!(codex_mode(None), CodexMode::Existing);
        let managed = with_codex_mode(
            Some(&json!({ "driver": "codex", "enabled": false })),
            CodexMode::Managed,
        );
        assert_eq!(codex_mode(Some(&managed)), CodexMode::Managed);
        assert!(is_enabled(Some(&managed), "codex"));
        let back = with_codex_mode(Some(&managed), CodexMode::Existing);
        assert_eq!(codex_mode(Some(&back)), CodexMode::Existing);
        assert!(has_runtime(Service::Codex, CodexMode::Managed));
        assert!(!has_runtime(Service::Codex, CodexMode::Existing));
        assert!(!has_runtime(Service::Claude, CodexMode::Managed));
        assert!(has_runtime(Service::Google, CodexMode::Existing));
    }

    // Card status.

    #[test]
    fn the_status_says_installed_signed_in_or_what_is_wrong() {
        let ready = provider("codex", "codex", json!({}));
        assert_eq!(status(Some(&ready), true), Status::SignedIn);
        assert_eq!(tone(Some(&ready), true), Tone::Ready);
        let signed_out = provider(
            "codex",
            "codex",
            json!({ "status": "error", "auth": { "status": "unauthenticated" } }),
        );
        assert_eq!(status(Some(&signed_out), true), Status::SignedOut);
        assert_eq!(tone(Some(&signed_out), true), Tone::Warning);
        let missing = provider(
            "codex",
            "codex",
            json!({ "installed": false, "status": "error" }),
        );
        assert_eq!(status(Some(&missing), true), Status::NotInstalled);
        assert_eq!(tone(Some(&missing), true), Tone::Error);
        // Not installed is an error even when the server only warns.
        let warned_missing = provider(
            "antigravity",
            "antigravity",
            json!({ "installed": false, "status": "warning", "auth": { "status": "unknown" } }),
        );
        assert_eq!(tone(Some(&warned_missing), true), Tone::Error);
        // Signed out is a warning whatever the server's status says.
        let ready_but_signed_out = provider(
            "claudeAgent",
            "claudeAgent",
            json!({ "status": "ready", "auth": { "status": "unauthenticated" } }),
        );
        assert_eq!(tone(Some(&ready_but_signed_out), true), Tone::Warning);
        let broken = provider(
            "codex",
            "codex",
            json!({ "status": "error", "auth": { "status": "unknown" } }),
        );
        assert_eq!(status(Some(&broken), true), Status::Unavailable);
        let warned = provider("codex", "codex", json!({ "status": "warning" }));
        assert_eq!(status(Some(&warned), true), Status::NeedsAttention);
        assert_eq!(tone(Some(&warned), true), Tone::Warning);
        let unchecked = provider("codex", "codex", json!({ "auth": { "status": "unknown" } }));
        assert_eq!(status(Some(&unchecked), true), Status::Available);
    }

    #[test]
    fn a_disabled_service_says_so_whatever_its_check_found() {
        let ready = provider("codex", "codex", json!({}));
        assert_eq!(status(Some(&ready), false), Status::Disabled);
        assert_eq!(tone(Some(&ready), false), Tone::Disabled);
        let off = provider("codex", "codex", json!({ "status": "disabled" }));
        assert_eq!(status(Some(&off), true), Status::Disabled);
        // Not reported yet.
        assert_eq!(status(None, true), Status::Checking);
        assert_eq!(tone(None, true), Tone::Warning);
    }

    #[test]
    fn googles_runtime_check_does_not_claim_a_sign_in() {
        let google = provider(
            "antigravity",
            "antigravity",
            json!({ "status": "warning", "auth": { "status": "unknown", "type": "oauth-personal" } }),
        );
        assert_eq!(status(Some(&google), true), Status::SignInUnchecked);
        assert_eq!(tone(Some(&google), true), Tone::Neutral);
        // An API key that needs attention still says so.
        let key = provider(
            "antigravity",
            "antigravity",
            json!({ "status": "warning", "auth": { "status": "unknown", "type": "gemini-api-key" } }),
        );
        assert_eq!(status(Some(&key), true), Status::NeedsAttention);
    }

    #[test]
    fn every_state_has_its_status_and_tone_whatever_the_provider() {
        // (driver, fields, status, tone), in getProviderSummary's order.
        let cases = [
            (
                "codex",
                json!({ "status": "disabled" }),
                Status::Disabled,
                Tone::Disabled,
            ),
            (
                "claudeAgent",
                json!({ "installed": false, "status": "error" }),
                Status::NotInstalled,
                Tone::Error,
            ),
            (
                "codex",
                json!({ "status": "error", "auth": { "status": "unauthenticated" } }),
                Status::SignedOut,
                Tone::Warning,
            ),
            (
                "antigravity",
                json!({ "status": "warning", "auth": { "status": "unauthenticated" } }),
                Status::SignedOut,
                Tone::Warning,
            ),
            (
                "antigravity",
                json!({ "status": "warning", "auth": { "status": "unknown" } }),
                Status::SignInUnchecked,
                Tone::Neutral,
            ),
            (
                "antigravity",
                json!({ "status": "warning", "auth": { "status": "unknown", "type": "oauth-business" } }),
                Status::SignInUnchecked,
                Tone::Neutral,
            ),
            (
                "claudeAgent",
                json!({ "status": "warning", "auth": { "status": "unknown" } }),
                Status::NeedsAttention,
                Tone::Warning,
            ),
            (
                "claudeAgent",
                json!({ "status": "error", "auth": { "status": "unknown" } }),
                Status::Unavailable,
                Tone::Error,
            ),
            ("claudeAgent", json!({}), Status::SignedIn, Tone::Ready),
            ("antigravity", json!({}), Status::SignedIn, Tone::Ready),
            (
                "codex",
                json!({ "auth": { "status": "unknown" } }),
                Status::Available,
                Tone::Ready,
            ),
        ];
        for (driver, fields, expected_status, expected_tone) in cases {
            let provider = provider(driver, driver, fields.clone());
            assert_eq!(
                status(Some(&provider), true),
                expected_status,
                "{driver} {fields}"
            );
            assert_eq!(
                tone(Some(&provider), true),
                expected_tone,
                "{driver} {fields}"
            );
        }
        // Antigravity's unchecked sign-in is only for its own driver.
        let other = provider(
            "codex",
            "codex",
            json!({ "status": "warning", "auth": { "status": "unknown" } }),
        );
        assert_eq!(status(Some(&other), true), Status::NeedsAttention);
    }

    #[test]
    fn the_status_names_the_sign_in_method() {
        let plan = provider(
            "claudeAgent",
            "claudeAgent",
            json!({ "auth": { "status": "authenticated", "type": "Claude Max", "label": "Claude Max Subscription" } }),
        );
        assert_eq!(
            auth_method(Some(&plan)),
            Some(AuthMethodLabel::Named("Claude Max".into()))
        );
        assert_eq!(plan_name("ChatGPT Plus subscription"), "ChatGPT Plus");
        assert_eq!(plan_name("Claude Pro 구독"), "Claude Pro");
        // A label that is only the word, or has it elsewhere, stays.
        assert_eq!(plan_name("Subscription"), "Subscription");
        assert_eq!(plan_name("Subscription Pro"), "Subscription Pro");
        // The Usage page names a saved Claude sign-in's tier as a plan.
        assert_eq!(plan_label("default_claude_max_20x"), "Claude Max 20x");
        assert_eq!(plan_label("pro"), "Claude Pro");
        assert_eq!(
            plan_label("ChatGPT Pro 200 Subscription"),
            "ChatGPT Pro 200"
        );
        let typed = provider(
            "antigravity",
            "antigravity",
            json!({ "auth": { "status": "unauthenticated", "type": "oauth-personal" } }),
        );
        assert_eq!(
            auth_method(Some(&typed)),
            Some(AuthMethodLabel::Named("oauth-personal".into()))
        );
        let endpoint = provider(
            "codex",
            "codex",
            json!({ "auth": { "status": "authenticated", "type": "customEndpoint", "label": "x" } }),
        );
        assert_eq!(
            auth_method(Some(&endpoint)),
            Some(AuthMethodLabel::CustomEndpoint)
        );
        let plain = provider("codex", "codex", json!({}));
        assert_eq!(auth_method(Some(&plain)), None);
        assert_eq!(auth_method(None), None);
    }

    #[test]
    fn versions_read_as_upstream_shows_them() {
        assert_eq!(version_label(Some("0.172.0")).as_deref(), Some("v0.172.0"));
        assert_eq!(version_label(Some("nightly")).as_deref(), Some("nightly"));
        assert_eq!(
            version_label(Some("agy_acp_server_20261120_3")).as_deref(),
            Some("2026-11-20")
        );
        assert_eq!(
            version_label(Some("agy_acp_server_20261120_3_rc1")).as_deref(),
            Some("2026-11-20 rc1")
        );
        assert_eq!(version_label(Some(" ")), None);
        assert_eq!(version_label(None), None);
    }

    // The account row.

    fn actions(account: &Account) -> Vec<AccountAction> {
        account.actions.clone()
    }

    #[test]
    fn a_cli_signed_out_offers_its_own_sign_in_on_this_mac_only() {
        let claude = provider(
            "claudeAgent",
            "claudeAgent",
            json!({ "status": "error", "auth": { "status": "unauthenticated" }, "setup": { "canAuthenticate": false, "canInstall": false } }),
        );
        let here = account(Service::Claude, &claude, None, true, true);
        assert_eq!(here.line, AccountLine::SignInWithCli);
        assert_eq!(actions(&here), vec![AccountAction::RunLogin]);
        // A server on another computer, or a service turned off.
        assert!(
            account(Service::Claude, &claude, None, true, false)
                .actions
                .is_empty()
        );
        assert!(
            account(Service::Claude, &claude, None, false, true)
                .actions
                .is_empty()
        );
        // Signed in through the CLI: nothing to do here, the account shown.
        let signed_in = provider(
            "claudeAgent",
            "claudeAgent",
            json!({ "auth": { "status": "authenticated", "email": "a@b.c" } }),
        );
        let row = account(Service::Claude, &signed_in, None, true, true);
        assert_eq!(row.line, AccountLine::SignedIn(Some("a@b.c".into())));
        assert!(row.actions.is_empty());
    }

    #[test]
    fn a_server_sign_in_offers_to_start_then_open_the_page_then_cancel() {
        let google = provider(
            "antigravity",
            "antigravity",
            json!({ "status": "warning", "auth": { "status": "unknown" }, "setup": server_setup() }),
        );
        let idle = auth(json!({}));
        let row = account(Service::Google, &google, Some(&idle), true, true);
        assert_eq!(row.line, AccountLine::SignIn);
        assert_eq!(actions(&row), vec![AccountAction::SignIn]);
        // Until the server sends its state, nothing starts.
        assert!(
            account(Service::Google, &google, None, true, true)
                .actions
                .is_empty()
        );

        let waiting = auth(json!({
            "phase": "waiting", "flowId": "f",
            "interaction": { "type": "browser", "id": "i", "url": "https://accounts.example/x", "requiresConsent": false },
        }));
        let row = account(Service::Google, &google, Some(&waiting), true, true);
        assert_eq!(row.line, AccountLine::FinishInBrowser);
        assert_eq!(
            actions(&row),
            vec![
                AccountAction::OpenPage("https://accounts.example/x".into()),
                AccountAction::CopyLink("https://accounts.example/x".into()),
                AccountAction::Cancel,
            ]
        );

        let code = auth(json!({
            "phase": "waiting", "flowId": "f",
            "interaction": { "type": "deviceCode", "id": "i", "url": "https://x.example/d", "userCode": "ABCD-1234" },
        }));
        let row = account(Service::Google, &google, Some(&code), true, true);
        assert_eq!(row.line, AccountLine::EnterCode("ABCD-1234".into()));
    }

    #[test]
    fn a_terminal_or_credentials_step_shows_under_the_row() {
        let google = provider(
            "antigravity",
            "antigravity",
            json!({ "auth": { "status": "unknown" }, "setup": server_setup() }),
        );
        let terminal = auth(json!({
            "phase": "waiting", "flowId": "f",
            "interaction": { "type": "terminal", "id": "t", "output": "Paste the code:" },
        }));
        let row = account(Service::Google, &google, Some(&terminal), true, true);
        assert_eq!(row.line, AccountLine::FinishInTerminal);
        assert!(matches!(row.step, Some(AuthInteraction::Terminal { .. })));
        assert_eq!(actions(&row), vec![AccountAction::Cancel]);
        // A browser step has nothing to show under the row.
        let browser = auth(json!({
            "phase": "waiting", "flowId": "f",
            "interaction": { "type": "browser", "id": "i", "url": "https://x.example", "requiresConsent": false },
        }));
        assert_eq!(
            account(Service::Google, &google, Some(&browser), true, true).step,
            None
        );
    }

    #[test]
    fn a_failed_sign_in_offers_a_retry_with_the_servers_reason() {
        let google = provider(
            "antigravity",
            "antigravity",
            json!({ "auth": { "status": "unknown" }, "setup": server_setup() }),
        );
        let failed = auth(json!({ "phase": "failed", "message": "The code expired." }));
        let row = account(Service::Google, &google, Some(&failed), true, true);
        assert_eq!(actions(&row), vec![AccountAction::RetrySignIn]);
        assert_eq!(row.failure.as_deref(), Some("The code expired."));
        let cancelled = auth(json!({ "phase": "cancelled" }));
        let row = account(Service::Google, &google, Some(&cancelled), true, true);
        assert_eq!(actions(&row), vec![AccountAction::RetrySignIn]);
        assert_eq!(row.failure, None);
    }

    #[test]
    fn signed_in_offers_another_account_and_sign_out() {
        let google = provider(
            "antigravity",
            "antigravity",
            json!({ "auth": { "status": "authenticated", "email": "me@example.com" }, "setup": server_setup() }),
        );
        let row = account(Service::Google, &google, Some(&auth(json!({}))), true, true);
        assert_eq!(
            row.line,
            AccountLine::SignedIn(Some("me@example.com".into()))
        );
        assert_eq!(
            actions(&row),
            vec![AccountAction::ChangeAccount, AccountAction::SignOut]
        );
        // A provider the server cannot sign out.
        let kept = provider(
            "antigravity",
            "antigravity",
            json!({ "auth": { "status": "authenticated", "canLogout": false }, "setup": server_setup() }),
        );
        let row = account(Service::Google, &kept, Some(&auth(json!({}))), true, true);
        assert_eq!(actions(&row), vec![AccountAction::ChangeAccount]);
        // A flow that just succeeded counts while the check catches up.
        let unknown = provider(
            "antigravity",
            "antigravity",
            json!({ "auth": { "status": "unknown" }, "setup": server_setup() }),
        );
        let done = auth(json!({ "phase": "succeeded" }));
        assert_eq!(
            account(Service::Google, &unknown, Some(&done), true, true).line,
            AccountLine::SignedIn(None)
        );
    }

    #[test]
    fn a_service_off_or_not_installed_cannot_start_a_sign_in() {
        let missing = provider(
            "antigravity",
            "antigravity",
            json!({ "installed": false, "auth": { "status": "unknown" }, "setup": server_setup() }),
        );
        assert!(
            account(
                Service::Google,
                &missing,
                Some(&auth(json!({}))),
                true,
                true
            )
            .actions
            .is_empty()
        );
        let google = provider(
            "antigravity",
            "antigravity",
            json!({ "auth": { "status": "unknown" }, "setup": server_setup() }),
        );
        assert!(
            account(
                Service::Google,
                &google,
                Some(&auth(json!({}))),
                false,
                true
            )
            .actions
            .is_empty()
        );
    }

    #[test]
    fn codex_with_saved_chatgpt_accounts_opens_the_account_picker() {
        let codex = provider(
            "codex",
            "codex",
            json!({ "status": "error", "auth": { "status": "unauthenticated" }, "setup": server_setup() }),
        );
        let methods = json!([
            { "id": "chatgpt", "name": "ChatGPT", "type": "agent", "description": null },
            { "id": "chatgpt-profile:1", "name": "me@work.com", "type": "agent", "description": null },
        ]);
        let state = auth(json!({ "methods": methods }));
        let row = account(Service::Codex, &codex, Some(&state), true, true);
        assert_eq!(actions(&row), vec![AccountAction::ChooseAccount]);
        // Without a saved account, a plain sign-in.
        let plain = auth(
            json!({ "methods": [{ "id": "chatgpt", "name": "ChatGPT", "type": "agent", "description": null }] }),
        );
        assert_eq!(
            actions(&account(Service::Codex, &codex, Some(&plain), true, true)),
            vec![AccountAction::SignIn]
        );
        // Google never has ChatGPT accounts, whatever the server lists.
        let google = provider(
            "antigravity",
            "antigravity",
            json!({ "auth": { "status": "unknown" }, "setup": server_setup() }),
        );
        assert_eq!(
            actions(&account(Service::Google, &google, Some(&state), true, true)),
            vec![AccountAction::SignIn]
        );
    }

    #[test]
    fn the_account_picker_starts_on_a_saved_account() {
        let methods: Vec<AuthMethod> = serde_json::from_value(json!([
            { "id": "chatgpt", "name": "ChatGPT" },
            { "id": "chatgpt-profile:1", "name": "one@x.com" },
            { "id": "chatgpt-profile:2", "name": "two@x.com" },
        ]))
        .unwrap();
        assert_eq!(chatgpt_profiles(&methods).len(), 2);
        assert_eq!(picked_account(&methods, None), "chatgpt-profile:1");
        assert_eq!(
            picked_account(&methods, Some("chatgpt-profile:2")),
            "chatgpt-profile:2"
        );
        assert_eq!(
            picked_account(&methods, Some(CHATGPT_OTHER_ACCOUNT)),
            CHATGPT_OTHER_ACCOUNT
        );
        // A choice that is gone falls back to the first.
        assert_eq!(
            picked_account(&methods, Some("chatgpt-profile:9")),
            "chatgpt-profile:1"
        );
        assert_eq!(picked_account(&[], None), CHATGPT_OTHER_ACCOUNT);
    }

    #[test]
    fn a_provider_without_sign_in_methods_points_at_its_docs() {
        let agent = provider(
            "agy",
            "acpRegistry",
            json!({ "auth": { "status": "unknown" }, "setup": { "canAuthenticate": true, "canInstall": false, "documentationUrl": "https://docs.example" } }),
        );
        let state = auth(json!({ "methods": [] }));
        let row = account(Service::Google, &agent, Some(&state), true, true);
        assert_eq!(row.line, AccountLine::ExternalSetup);
        assert_eq!(
            actions(&row),
            vec![AccountAction::OpenDocs("https://docs.example".into())]
        );
    }

    // The runtime row.

    #[test]
    fn the_runtime_row_offers_install_then_follows_the_download() {
        let missing = provider(
            "antigravity",
            "antigravity",
            json!({ "installed": false, "auth": { "status": "unknown" }, "setup": server_setup() }),
        );
        let fresh = installing(json!({ "version": "1.5.20", "totalBytes": 48_200_000 }));
        let row = install(Service::Google, &missing, Some(&fresh), false, true);
        assert_eq!(row.line, InstallLine::Download(49));
        assert_eq!(row.actions, vec![InstallAction::Install]);
        assert!(!row.cannot_install);
        // Not reported yet.
        assert_eq!(
            install(Service::Google, &missing, None, false, true).line,
            InstallLine::Checking
        );

        let downloading = installing(json!({
            "phase": "downloading", "operationId": "op", "downloadedBytes": 12_000_000, "totalBytes": 48_000_000,
        }));
        let row = install(Service::Google, &missing, Some(&downloading), false, true);
        assert_eq!(row.line, InstallLine::Downloading(12., Some(48.)));
        assert_eq!(row.actions, vec![InstallAction::Cancel]);

        let failed = installing(json!({ "phase": "failed", "message": "Checksum mismatch." }));
        let row = install(Service::Google, &missing, Some(&failed), false, true);
        assert_eq!(row.actions, vec![InstallAction::RetryInstall]);
        assert_eq!(row.message.as_deref(), Some("Checksum mismatch."));
    }

    #[test]
    fn an_installed_runtime_offers_update_or_reinstall_and_removal() {
        let google = provider(
            "antigravity",
            "antigravity",
            json!({ "auth": { "status": "unknown" }, "setup": server_setup() }),
        );
        let current = installing(
            json!({ "version": "1.5.20", "installedVersion": "1.5.20", "canRemove": true }),
        );
        let row = install(Service::Google, &google, Some(&current), false, true);
        assert_eq!(row.line, InstallLine::Installed);
        assert_eq!(
            row.actions,
            vec![InstallAction::Reinstall, InstallAction::Remove]
        );
        let behind = installing(json!({ "version": "1.6.0", "installedVersion": "1.5.20" }));
        assert_eq!(
            install(Service::Google, &google, Some(&behind), false, true).actions,
            vec![InstallAction::Update]
        );
        // One found on the computer, with no copy of the server's own.
        let local = installing(json!({ "version": "1.6.0" }));
        assert_eq!(
            install(Service::Google, &google, Some(&local), false, true).actions,
            vec![InstallAction::InstallManaged]
        );
    }

    #[test]
    fn a_custom_path_the_server_cannot_run_says_so() {
        let missing = provider(
            "antigravity",
            "antigravity",
            json!({ "installed": false, "setup": { "canAuthenticate": true, "canInstall": false } }),
        );
        let idle = installing(json!({ "installedVersion": "1.5.20" }));
        // The server's own copy does not count while a path is set.
        let row = install(Service::Google, &missing, Some(&idle), true, true);
        assert_eq!(row.line, InstallLine::CustomUnavailable);
        assert!(row.cannot_install);
        assert!(row.actions.is_empty());
        assert_eq!(
            install(Service::Google, &missing, Some(&idle), true, false).line,
            InstallLine::CustomUnchecked
        );
    }

    #[test]
    fn codex_uses_a_local_copy_as_it_is_and_updates_only_its_own() {
        let codex = provider(
            "codex",
            "codex",
            json!({ "status": "error", "auth": { "status": "unauthenticated" }, "setup": server_setup() }),
        );
        // The server found Codex on the computer, newer than its own.
        let local = installing(json!({
            "phase": "succeeded", "version": "0.166.0", "installedVersion": "0.172.0", "source": "local",
        }));
        let row = install(Service::Codex, &codex, Some(&local), false, true);
        assert_eq!(row.line, InstallLine::UsingLocal(Some("v0.172.0".into())));
        assert!(row.actions.is_empty());
        // Its own copy, behind the latest.
        let managed = installing(json!({
            "phase": "succeeded", "version": "0.173.0", "installedVersion": "0.172.0", "source": "managed",
        }));
        let row = install(Service::Codex, &codex, Some(&managed), false, true);
        assert_eq!(row.line, InstallLine::Managed(Some("v0.172.0".into())));
        assert_eq!(row.actions, vec![InstallAction::Update]);
        // Up to date: nothing to do.
        let current = installing(json!({ "version": "0.172.0", "installedVersion": "0.172.0" }));
        assert!(
            install(Service::Codex, &codex, Some(&current), false, true)
                .actions
                .is_empty()
        );
        // Not on the computer yet.
        let missing = provider(
            "codex",
            "codex",
            json!({ "installed": false, "status": "error", "setup": server_setup() }),
        );
        let none = installing(json!({ "totalBytes": 165_951_869 }));
        assert_eq!(
            install(Service::Codex, &missing, Some(&none), false, true).actions,
            vec![InstallAction::Install]
        );
    }

    #[test]
    fn claudes_row_is_the_sdk_whatever_claude_code_says() {
        // Claude Code is installed, which says nothing of the SDK.
        let claude = provider(
            "claudeAgent",
            "claudeAgent",
            json!({ "installed": true, "status": "error", "setup": server_setup() }),
        );
        assert!(shows_runtime(
            Service::Claude,
            CodexMode::Existing,
            GoogleMode::Existing,
            &claude
        ));
        let missing = installing(json!({ "version": "0.3.321" }));
        let row = install(Service::Claude, &claude, Some(&missing), false, true);
        assert_eq!(row.line, InstallLine::NotInstalled);
        assert_eq!(row.actions, vec![InstallAction::Install]);
        assert!(!claude_sdk_settled(&row));
        assert!(!claude_sdk_removal_in_header(&row));
        // A failed install offers itself again, with the server's words.
        let failed = installing(json!({ "phase": "failed", "message": "No network." }));
        let row = install(Service::Claude, &claude, Some(&failed), false, true);
        assert_eq!(row.actions, vec![InstallAction::RetryInstall]);
        assert_eq!(row.message.as_deref(), Some("No network."));
        assert!(!claude_sdk_settled(&row));
        // The server's own copy can be removed, never updated: the server pins it.
        let installed = installing(json!({
            "phase": "succeeded", "version": "0.3.321", "installedVersion": "0.3.321", "canRemove": true,
        }));
        let row = install(Service::Claude, &claude, Some(&installed), false, true);
        assert_eq!(row.line, InstallLine::Managed(Some("v0.3.321".into())));
        assert_eq!(row.actions, vec![InstallAction::Remove]);
        // Installed, the card leaves the row out, and its removal moves beside
        // the card's refresh.
        assert!(claude_sdk_settled(&row));
        assert!(claude_sdk_removal_in_header(&row));
        // A removal that failed brings the row back, with the server's words
        // and the row's own remove button.
        let unremoved = installing(json!({
            "phase": "succeeded", "installedVersion": "0.3.321", "canRemove": true,
            "message": "Could not remove it.",
        }));
        let row = install(Service::Claude, &claude, Some(&unremoved), false, true);
        assert!(!claude_sdk_settled(&row));
        assert!(!claude_sdk_removal_in_header(&row));
        // Unless the server has something to say, such as a failed removal.
        let unsaid = installing(json!({
            "phase": "succeeded", "installedVersion": "0.3.321", "message": "Could not remove it.",
        }));
        let row = install(Service::Claude, &claude, Some(&unsaid), false, true);
        assert!(!claude_sdk_settled(&row));
        // One the server found beside its adapter is used as it is.
        let local = installing(
            json!({ "installedVersion": "0.3.321", "source": "local", "canRemove": true }),
        );
        let row = install(Service::Claude, &claude, Some(&local), false, true);
        assert_eq!(row.line, InstallLine::UsingLocal(Some("v0.3.321".into())));
        assert!(row.actions.is_empty());
        assert!(claude_sdk_settled(&row));
        assert!(!claude_sdk_removal_in_header(&row));
        // An install under way shows.
        let downloading = installing(json!({ "phase": "downloading", "downloadedBytes": 10 }));
        let row = install(Service::Claude, &claude, Some(&downloading), false, true);
        assert!(!claude_sdk_settled(&row));
        // A server that does not install it shows no row.
        let older = provider("claudeAgent", "claudeAgent", json!({ "status": "ready" }));
        assert!(!shows_runtime(
            Service::Claude,
            CodexMode::Existing,
            GoogleMode::Existing,
            &older
        ));
    }

    /// Installing the SDK does not bring `claude`, which signs in.
    #[test]
    fn a_missing_claude_code_is_told_apart_from_the_sdk_and_asks_to_be_installed() {
        let message = "Claude Agent CLI (`claude`) was not found on PATH.";
        assert_eq!(known_message(message), Some(KnownMessage::ClaudeCliMissing));
        let claude = |fields| provider("claudeAgent", "claudeAgent", fields);
        let missing = claude(json!({
            "installed": false, "status": "error", "message": message,
            "auth": { "status": "unknown" },
        }));
        let row = account(Service::Claude, &missing, None, true, true);
        assert_eq!(row.line, AccountLine::NeedsClaudeCode);
        assert_eq!(
            row.actions,
            vec![AccountAction::OpenDocs(CLAUDE_CODE_SETUP.to_owned())]
        );
        assert!(!can_add_claude_accounts(&[missing]));

        // Before the first check nothing is known to be missing.
        let unchecked = claude(json!({
            "installed": false, "status": "warning",
            "message": "Claude provider status has not been checked in this session yet.",
        }));
        assert!(can_add_claude_accounts(&[unchecked]));
        // Without the SDK, `claude` still signs in.
        let without_sdk = claude(json!({
            "installed": true, "status": "error", "message": CLAUDE_SDK_MISSING,
        }));
        assert!(can_add_claude_accounts(&[without_sdk]));
    }

    #[test]
    fn a_claude_turn_waits_for_the_sdk_only_when_the_server_says_it_has_none() {
        let claude = provider(
            "claudeAgent",
            "claudeAgent",
            json!({ "status": "error", "setup": server_setup() }),
        );
        let missing = installing(json!({ "version": "0.3.321" }));
        assert_eq!(turn_sdk(&claude, Some(&missing)), TurnSdk::Missing);
        let failed = installing(json!({ "phase": "failed", "message": "No network." }));
        assert_eq!(turn_sdk(&claude, Some(&failed)), TurnSdk::Missing);
        let downloading = installing(json!({ "phase": "downloading", "operationId": "op" }));
        assert_eq!(turn_sdk(&claude, Some(&downloading)), TurnSdk::Installing);
        // Not said yet, or installed: it goes.
        assert_eq!(turn_sdk(&claude, None), TurnSdk::Ready);
        // Before the install state comes, the provider's status says it.
        let lacking = provider(
            "claudeAgent",
            "claudeAgent",
            json!({
                "status": "error", "setup": server_setup(),
                "message": "The Claude Agent SDK is not installed. Install it from Claude Code in tern's settings.",
            }),
        );
        assert_eq!(turn_sdk(&lacking, None), TurnSdk::Missing);
        let local = installing(json!({ "installedVersion": "0.3.321", "source": "local" }));
        assert_eq!(turn_sdk(&claude, Some(&local)), TurnSdk::Ready);
        // Another provider, or a server that does not install the SDK.
        let codex = provider("codex", "codex", json!({ "setup": server_setup() }));
        assert_eq!(turn_sdk(&codex, Some(&missing)), TurnSdk::Ready);
        let older = provider("claudeAgent", "claudeAgent", json!({ "status": "ready" }));
        assert_eq!(turn_sdk(&older, Some(&missing)), TurnSdk::Ready);
    }

    #[test]
    fn the_sdks_usual_failures_read_as_known_messages() {
        // The words of `tern-server-claude` and the SDK's installer.
        for (message, known) in [
            (
                "The Claude Agent SDK is not installed. Install it from Claude Code in tern's settings.",
                KnownMessage::ClaudeSdkMissing,
            ),
            (
                "Could not download the Claude Agent SDK from the npm registry. Check the network connection and any proxy settings, then try again.",
                KnownMessage::ClaudeSdkUnreachable,
            ),
            (
                "The Claude Agent SDK download did not match the checksum tern expects, so nothing was installed. Try again; if it keeps happening, the download is being changed on the way.",
                KnownMessage::ClaudeSdkChecksum,
            ),
            (
                "There is not enough free disk space to install the Claude Agent SDK. Free some space, then try again.",
                KnownMessage::ClaudeSdkDiskFull,
            ),
        ] {
            assert_eq!(known_message(message), Some(known), "{message}");
        }
        // One that names a path or a status is shown as the server says it.
        assert_eq!(
            known_message(
                "The npm registry answered HTTP 503 for @anthropic-ai/claude-agent-sdk 0.3.321. Try again later."
            ),
            None
        );
    }

    // Paths.

    /// `path` as this OS writes an absolute one.
    fn local(path: &str) -> String {
        if cfg!(windows) {
            format!("C:{}", path.replace('/', r"\"))
        } else {
            path.to_owned()
        }
    }

    fn fs(path: &Path) -> PathKind {
        let is = |known: &str| path == Path::new(&local(known));
        if is("/usr/local/bin/codex") || is("/Users/me/bin/claude") {
            PathKind::File { executable: true }
        } else if is("/usr/local/bin/notes.txt") {
            PathKind::File { executable: false }
        } else if is("/usr/local/bin") {
            PathKind::Folder
        } else {
            PathKind::Missing
        }
    }

    #[test]
    fn a_path_is_checked_before_the_server_runs_it() {
        let home = PathBuf::from(local("/Users/me"));
        let check = |typed: &str| check_path(typed, Some(&home), fs);
        let path = |path: &str| PathBuf::from(local(path));
        assert_eq!(check("  "), PathCheck::Automatic);
        assert_eq!(
            check(&local("/usr/local/bin/codex")),
            PathCheck::Runs(path("/usr/local/bin/codex"))
        );
        assert_eq!(
            check("~/bin/claude"),
            PathCheck::Runs(path("/Users/me/bin/claude"))
        );
        if cfg!(windows) {
            assert_eq!(check(r"~\bin\claude"), check("~/bin/claude"));
            assert_eq!(check(r"bin\codex"), PathCheck::NotAbsolute);
        }
        assert_eq!(check("codex"), PathCheck::Command("codex".into()));
        assert_eq!(check("bin/codex"), PathCheck::NotAbsolute);
        assert_eq!(
            check(&local("/usr/local/bin")),
            PathCheck::Folder(path("/usr/local/bin"))
        );
        assert_eq!(
            check(&local("/usr/local/bin/notes.txt")),
            PathCheck::NotExecutable(path("/usr/local/bin/notes.txt"))
        );
        assert_eq!(
            check(&local("/nowhere/codex")),
            PathCheck::Missing(path("/nowhere/codex"))
        );
        // Without a home, `~` stays as typed and is not absolute.
        assert_eq!(check_path("~/bin/claude", None, fs), PathCheck::NotAbsolute);
    }

    #[test]
    fn googles_acp_messages_are_worded_by_tern() {
        assert_eq!(
            known_message(
                "Antigravity ACP runtime is not installed. Install it in this environment's provider settings or set a custom ACP executable path."
            ),
            Some(KnownMessage::AcpRuntimeMissing)
        );
        assert_eq!(
            known_message(
                "Antigravity ACP runtime is not installed or its executable could not be found."
            ),
            Some(KnownMessage::AcpRuntimeMissing)
        );
        assert_eq!(
            known_message("The ACP agent could not complete authentication."),
            Some(KnownMessage::AcpAuthFailed)
        );
        assert_eq!(
            known_message(" Antigravity is installed. Google account access is not checked yet. "),
            Some(KnownMessage::GoogleUnchecked)
        );
        assert_eq!(
            known_message("Google sign-in expired. Start sign-in again."),
            Some(KnownMessage::GoogleSignInExpired)
        );
        assert_eq!(
            known_message("Google sign-in was not approved. Start sign-in again."),
            Some(KnownMessage::GoogleSignInFailed)
        );
        // What `agy acp --login` ends with after a wrong code.
        assert_eq!(
            known_message("Antigravity could not finish Google sign-in. Start sign-in again."),
            Some(KnownMessage::GoogleSignInFailed)
        );
        assert_eq!(
            known_message(
                "agy signed in, but tern could not find where it keeps the sign-in. Run this instance with the managed runtime and sign in there."
            ),
            Some(KnownMessage::GoogleSignInNotFound)
        );
        assert_eq!(
            known_message("Google sign-in was cancelled by sign-out."),
            Some(KnownMessage::GoogleSignInCancelled)
        );
        assert_eq!(
            known_message(
                "Managed Google sign-in needs a supported Antigravity CLI version (1.5.30 or newer). Update Antigravity and try again."
            ),
            Some(KnownMessage::GoogleVersionRequired)
        );
        assert_eq!(
            known_message(
                "Managed Google sign-in needs a supported Antigravity CLI version (1.5.30 or newer). Update Antigravity and try again. Other details."
            ),
            None
        );
        assert_eq!(
            known_message(
                "No usable Google sign-in was found in this profile. Sign in again from this instance in provider settings."
            ),
            Some(KnownMessage::GoogleProfileMissing)
        );
        assert_eq!(
            known_message(
                "No usable Google sign-in was found in this profile. Sign in again from this instance in provider settings. Other details."
            ),
            None
        );
        // Anything else shows as the server says it.
        assert_eq!(known_message("Codex CLI is not authenticated."), None);
    }

    #[test]
    fn an_email_hides_its_name_until_revealed() {
        assert_eq!(mask_email("someone@example.com"), "s•••@example.com");
        assert_eq!(mask_email("not an email"), "•••");
        assert_eq!(
            mask_email_in("Switch to someone@example.com", Some("someone@example.com")),
            "Switch to s•••@example.com"
        );
        assert_eq!(mask_email_in("Switch to Work", None), "Switch to Work");
    }

    #[test]
    fn a_sign_in_runs_the_saved_path_else_the_one_the_server_found() {
        let found = provider(
            "claudeAgent",
            "claudeAgent",
            json!({ "binaryPath": "/Users/me/.local/bin/claude" }),
        );
        let saved = json!({ "config": { "binaryPath": " /opt/claude " } });
        assert_eq!(
            run_binary(Some(&saved), Some(&found)).as_deref(),
            Some("/opt/claude")
        );
        assert_eq!(
            run_binary(None, Some(&found)).as_deref(),
            Some("/Users/me/.local/bin/claude")
        );
        let older = provider("claudeAgent", "claudeAgent", json!({}));
        assert_eq!(run_binary(None, Some(&older)), None);
        assert_eq!(run_binary(None, None), None);
    }

    #[test]
    fn the_cli_sign_in_runs_the_binary_the_user_set() {
        assert_eq!(
            login_command(Service::Codex, None, Shell::Posix).as_deref(),
            Some("codex login")
        );
        assert_eq!(
            login_command(Service::Claude, Some(" "), Shell::PowerShell).as_deref(),
            Some("claude auth login")
        );
        assert_eq!(
            login_command(Service::Claude, Some("/opt/my tools/claude"), Shell::Posix).as_deref(),
            Some("'/opt/my tools/claude' auth login")
        );
        assert_eq!(
            login_command(
                Service::Codex,
                Some(r"C:\my tools\codex.exe"),
                Shell::PowerShell
            )
            .as_deref(),
            Some(r"& 'C:\my tools\codex.exe' login")
        );
        assert_eq!(
            login_command(Service::Google, None, Shell::Posix).as_deref(),
            Some("agy acp --login")
        );
        assert_eq!(
            login_command(Service::Google, Some("/opt/homebrew/bin/agy"), Shell::Posix).as_deref(),
            Some("/opt/homebrew/bin/agy acp --login")
        );
    }

    #[test]
    fn google_mode_switches_between_local_agy_cli_and_managed_runtime() {
        assert_eq!(google_mode(None, None), GoogleMode::Managed);
        let (id, existing) = google_to_add_in(GoogleMode::Existing);
        assert_eq!(id, "antigravity");
        assert_eq!(google_mode(Some(&existing), None), GoogleMode::Existing);
        assert!(is_enabled(Some(&existing), "antigravity"));

        let managed = with_google_mode(Some(&existing), GoogleMode::Managed);
        assert_eq!(google_mode(Some(&managed), None), GoogleMode::Managed);
        let back = with_google_mode(Some(&managed), GoogleMode::Existing);
        assert_eq!(google_mode(Some(&back), None), GoogleMode::Existing);

        let cli_provider = provider(
            "antigravity",
            "antigravity",
            json!({ "setup": { "canAuthenticate": false, "canInstall": false } }),
        );
        assert!(!shows_runtime(
            Service::Google,
            CodexMode::Existing,
            GoogleMode::Existing,
            &cli_provider,
        ));
        assert!(shows_runtime(
            Service::Google,
            CodexMode::Existing,
            GoogleMode::Managed,
            &cli_provider,
        ));
        // A remote server that ignores `existing` still reports `canInstall: true`.
        let remote_provider = provider(
            "antigravity",
            "antigravity",
            json!({ "setup": server_setup() }),
        );
        assert!(shows_runtime(
            Service::Google,
            CodexMode::Existing,
            GoogleMode::Existing,
            &remote_provider,
        ));
    }

    #[test]
    fn a_server_that_runs_the_users_agy_is_told_from_one_that_ignores_the_mode() {
        let google = |extra: Value| provider("antigravity", "antigravity", extra);
        let (_, existing) = google_to_add_in(GoogleMode::Existing);
        let own = json!({ "canAuthenticate": true, "canInstall": false });
        let signs_in = google(
            json!({ "setupMode": "existing", "setup": own, "auth":{"status":"unauthenticated"} }),
        );
        // The server's default, with nothing saved, and the mode the user chose.
        assert!(runs_own_agy(None, Some(&signs_in)));
        assert!(runs_own_agy(Some(&existing), Some(&signs_in)));
        // An older server, which leaves the sign-in to a terminal.
        let terminal = json!({ "canAuthenticate": false, "canInstall": false });
        let older = google(json!({ "setup": terminal }));
        assert!(runs_own_agy(Some(&existing), Some(&older)));
        let ignores =
            google(json!({ "setup": server_setup(), "auth":{"status":"unauthenticated"} }));
        assert!(!runs_own_agy(Some(&existing), Some(&ignores)));
        assert!(!runs_own_agy(None, Some(&ignores)));
        let idle = auth(json!({}));
        let local = account(Service::Google, &signs_in, Some(&idle), true, true);
        assert_eq!(
            local.actions,
            [AccountAction::SignIn, AccountAction::RunLogin]
        );
        let remote = account(Service::Google, &signs_in, Some(&idle), true, false);
        assert_eq!(remote.actions, [AccountAction::SignIn]);
        let managed = account(Service::Google, &ignores, Some(&idle), true, true);
        assert_eq!(managed.actions, [AccountAction::SignIn]);
        // The user's own CLI signs in here, and signs out in agy itself.
        let mut signed_in = signs_in.clone();
        signed_in.auth = serde_json::from_value(
            json!({ "status": "authenticated", "email": "me@example.com", "canLogout": false }),
        )
        .unwrap();
        let row = account(Service::Google, &signed_in, Some(&idle), true, true);
        assert_eq!(actions(&row), vec![AccountAction::ChangeAccount]);
    }

    #[test]
    fn google_reads_the_servers_default_without_saving_it_on_edits() {
        let cli = provider(
            "antigravity",
            "antigravity",
            json!({ "setupMode": "existing" }),
        );
        let (_, saved) = google_to_add();
        assert_eq!(google_mode(Some(&saved), Some(&cli)), GoogleMode::Existing);

        let disabled = with_enabled(Some(&saved), "antigravity", false);
        let edited = with_binary_path(Some(&disabled), "antigravity", Some("/path/to/agy"));
        assert!(edited["config"].get("setupMode").is_none());
        assert_eq!(google_mode(Some(&edited), Some(&cli)), GoogleMode::Existing);
        assert_eq!(google_mode(Some(&edited), None), GoogleMode::Managed);

        let managed = with_google_mode(Some(&edited), GoogleMode::Managed);
        assert_eq!(google_mode(Some(&managed), Some(&cli)), GoogleMode::Managed);
        let existing = with_google_mode(Some(&edited), GoogleMode::Existing);
        assert_eq!(google_mode(Some(&existing), None), GoogleMode::Existing);
    }
}
