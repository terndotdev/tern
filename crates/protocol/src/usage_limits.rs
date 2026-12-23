//! How much of a provider's plan the user has used, such as Claude's session
//! and weekly limits.
//!
//! Ported from `upstream/packages/contracts/src/providerUsageLimits.ts`. Only
//! the fields tern reads are here.

use serde::{Deserialize, Deserializer, Serialize};

/// Takes a [`RefreshProvidersInput`]. The providers it reads again arrive on
/// the config stream.
pub const REFRESH_PROVIDERS: &str = "server.refreshProviders";

/// Takes a [`CheckClaudeAccountInput`] and returns a [`CheckedClaudeAccount`].
/// tern's own: upstream reads only the account in use.
pub const CHECK_CLAUDE_ACCOUNT: &str = "server.checkClaudeAccount";

/// Takes a [`ConsumeResetCreditInput`] and returns a [`ConsumeResetCreditResult`].
pub const CONSUME_RESET_CREDIT: &str = "provider.consumeResetCredit";

/// ChatGPT's usage settings for the account signed into the browser.
pub const CHATGPT_USAGE_URL: &str = "https://chatgpt.com/#settings/Usage";

/// A provider's limits, as its latest check found them.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageLimits {
    pub checked_at: String,
    /// Codex read the account identity with this quota, rather than receiving an
    /// unbound quota notification from an already running session.
    #[serde(default)]
    pub account_verified: bool,
    #[serde(default)]
    pub windows: Vec<UsageWindow>,
    #[serde(default)]
    pub reset_credits: Option<ResetCredits>,
    /// A page of the provider's own that shows usage.
    #[serde(default)]
    pub external_usage: Option<ExternalUsage>,
    /// Reading the limits needs the server to read the provider's sign-in,
    /// and the user has not allowed it yet.
    #[serde(default)]
    pub needs_usage_access: Option<bool>,
    #[serde(default)]
    pub unavailable: Option<Unavailable>,
}

/// One limit that fills as the provider is used and empties when it resets.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    /// Stays the same from check to check.
    pub id: String,
    pub kind: WindowKind,
    /// What the provider calls it, in English, such as "Weekly · Fable".
    pub label: String,
    /// The models the limit applies to, when not all of them.
    #[serde(default)]
    pub model_ids: Option<Vec<String>>,
    /// The provider prefixes a shared limit applies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_ids: Option<Vec<String>>,
    /// From 0 to 100.
    pub used_percent: f64,
    /// An ISO 8601 time.
    #[serde(default)]
    pub resets_at: Option<String>,
    #[serde(default)]
    pub window_duration_mins: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WindowKind {
    Session,
    Weekly,
    Monthly,
    #[serde(other)]
    Other,
}

/// Banked resets that empty the provider's current windows at once.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetCredits {
    pub available_count: u64,
    #[serde(default)]
    pub next_expires_at: Option<String>,
    /// Present when resets differ in what they empty. Each is redeemed by its
    /// own id.
    #[serde(default)]
    pub options: Option<Vec<ResetCreditOption>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetCreditOption {
    pub credit_id: String,
    pub label: String,
    pub description: String,
    pub available_count: u64,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ExternalUsage {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Unavailable {
    pub reason: UnavailableReason,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnavailableReason {
    /// The account has no limits to read.
    Unsupported,
    ProbeFailed,
    #[serde(other)]
    Other,
}

/// Reads limits that do not decode as none, so a provider whose report tern
/// cannot read still offers its models.
pub(crate) fn lenient<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<UsageLimits>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

/// Which Claude account to read the limits of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckClaudeAccountInput {
    /// The Claude instance whose settings Claude Code runs with.
    pub instance_id: String,
    /// The Claude Code config folder the account is signed in to, as the
    /// instance's `homePath` takes it. Claude Code's own when `None`.
    pub home_path: Option<String>,
}

/// What a check of a Claude account found: its limits, or why not.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckedClaudeAccount {
    #[serde(default)]
    pub limits: Option<UsageLimits>,
    /// The account Claude Code said it was signed in to.
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub failure: Option<ClaudeCheckFailure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClaudeCheckFailure {
    SignedOut,
    Offline,
    RateLimited,
    /// A turn runs in the folder.
    TurnRunning,
    /// Claude Code gave no limits.
    #[serde(other)]
    Unavailable,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshProvidersInput {
    /// Checks only this provider instance. All of them when `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Reads the limits again without a full check of each provider.
    pub limits_only: bool,
    /// Replies with no providers: they arrive on the config stream.
    pub omit_providers: bool,
    /// Drops what the server cached of each provider first, such as
    /// Claude's sign-in, which it otherwise keeps for a few minutes.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub refresh_models: bool,
}

impl RefreshProvidersInput {
    pub fn limits() -> Self {
        Self {
            instance_id: None,
            limits_only: true,
            omit_providers: true,
            refresh_models: false,
        }
    }

    /// A full check of one provider instance, or of all of them, such as
    /// whether it is signed in. The result arrives on the config stream.
    pub fn status(instance_id: Option<String>) -> Self {
        Self {
            instance_id,
            limits_only: false,
            omit_providers: true,
            refresh_models: false,
        }
    }

    /// A full check of one provider instance past what the server cached of
    /// it, such as Claude's probe, which it otherwise keeps for a few
    /// minutes.
    pub fn past_cache(instance_id: String) -> Self {
        Self {
            refresh_models: true,
            ..Self::status(Some(instance_id))
        }
    }

    /// A full check of one provider instance whose sign-in changed outside
    /// the server, past what the server cached of it.
    pub fn sign_in(instance_id: String) -> Self {
        Self::past_cache(instance_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsumeResetCreditInput {
    pub instance_id: String,
    /// Which kind of reset to redeem, when the provider has several.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credit_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ConsumeResetCreditResult {
    pub outcome: ResetOutcome,
    #[serde(default)]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResetOutcome {
    Reset,
    NothingToReset,
    NoCredit,
    AlreadyRedeemed,
    #[serde(other)]
    Other,
}
