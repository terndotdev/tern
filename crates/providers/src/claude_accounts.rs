//! Several Claude accounts on this Mac, and switching the Claude Code CLI
//! between them while its config folder, and the sessions in it, stay as
//! they are.
//!
//! The CLI keeps its sign-in in two places: the credential in the login
//! Keychain and the account it names under `oauthAccount` in `.claude.json`.
//! Switching writes another account's credential and `oauthAccount` there,
//! as signing out and in with the CLI would. The design is in
//! `docs/accounts.md`.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::time::Duration;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tern_protocol::ids::{RunId, ThreadId};
use tern_protocol::shell::{ShellThreadStatus, ThreadShell};
use tern_protocol::usage_limits::{UsageLimits, UsageWindow, WindowKind};

use crate::claude_sign_in;
use crate::usage_limits;

/// The Keychain service the CLI keeps its credential under, with no config
/// folder of its own.
const SERVICE: &str = "Claude Code-credentials";

/// The parts of the CLI's credential that belong to the account signed in:
/// what `claude auth logout` removes. Everything else in it, such as MCP
/// sign-ins and plugin secrets, stays with the config folder.
pub const ACCOUNT_KEYS: [&str; 12] = [
    "claudeAiOauth",
    "organizationUuid",
    "trustedDeviceToken",
    "trustedDeviceEnrolledAfterRefusalAtMs",
    "enterpriseGateway",
    "designOauth",
    "chatHistoryOauth",
    "cloudSessionsOauth",
    "cloudSessionsSignInEnded",
    "hybridOauth",
    "hybridGatewayAuth",
    "hybridGatewayIdp",
];

/// How long a running Claude Code keeps the credential it read before it
/// reads the Keychain again (30 seconds in the CLI), with some room. A turn
/// resumed after a switch waits this long, so it runs on the new account.
pub const RESUME_AFTER: Duration = Duration::from_secs(35);

/// How long after a switch tern waits before it switches again on its own,
/// so a limit the old account still reports cannot set off another.
pub const COOLDOWN: Duration = Duration::from_secs(60);

/// The Keychain service the CLI reads its credential from: its own name,
/// with the first 8 hex digits of the SHA-256 of the config folder when
/// `CLAUDE_CONFIG_DIR` names one. `CLAUDE_SECURESTORAGE_CONFIG_DIR`, when
/// set, takes the place of the folder, and empty means none.
pub fn keychain_service(config_dir: Option<&OsStr>, secure_storage: Option<&OsStr>) -> String {
    let folder = match secure_storage {
        Some(dir) => Some(dir),
        None => config_dir.filter(|dir| !dir.is_empty()),
    };
    match folder.filter(|dir| !dir.is_empty()) {
        None => SERVICE.to_owned(),
        Some(dir) => {
            let hash = Sha256::digest(dir.to_string_lossy().as_bytes());
            let hex: String = hash[..4].iter().map(|byte| format!("{byte:02x}")).collect();
            format!("{SERVICE}-{hex}")
        }
    }
}

/// The Keychain account the CLI files its credential under: the user name,
/// or `claude-code-user` when it has characters the CLI does not take.
pub fn keychain_account(user: Option<&str>) -> String {
    match user {
        Some(user)
            if !user.is_empty()
                && user
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)) =>
        {
            user.to_owned()
        }
        _ => "claude-code-user".to_owned(),
    }
}

/// Why a credential could not be read or written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CredentialError {
    #[error("the credential is not JSON")]
    NotJson,
    #[error("Claude Code is not signed in")]
    SignedOut,
    /// The CLI moved the sign-in into an encrypted overflow item, which
    /// tern does not read.
    #[error("Claude Code keeps this sign-in sealed")]
    Sealed,
}

/// The account's part of the CLI's credential, as `blob` holds it.
pub fn sign_in(blob: &str) -> Result<Map<String, Value>, CredentialError> {
    let Ok(Value::Object(credential)) = serde_json::from_str::<Value>(blob) else {
        return Err(CredentialError::NotJson);
    };
    if !credential.contains_key("claudeAiOauth") {
        // An empty organization marks a sign-in moved into the overflow item.
        let sealed = credential.get("organizationUuid") == Some(&Value::from(""))
            || credential.contains_key("keychainOverflow");
        return Err(if sealed {
            CredentialError::Sealed
        } else {
            CredentialError::SignedOut
        });
    }
    Ok(credential
        .into_iter()
        .filter(|(key, value)| {
            ACCOUNT_KEYS.contains(&key.as_str())
                // The overflow marker belongs to the item it came from.
                && !(key == "organizationUuid" && value == "")
        })
        .collect())
}

/// `current` with its account's part replaced by `sign_in`, as signing out
/// and in again leaves it: the rest of it stays. No credential yet is an
/// empty one, but one that is not JSON is left alone.
pub fn swap_sign_in(
    current: Option<&str>,
    sign_in: &Map<String, Value>,
) -> Result<String, CredentialError> {
    let mut credential = match current.map(str::trim).filter(|text| !text.is_empty()) {
        None => Map::new(),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(credential)) => credential,
            _ => return Err(CredentialError::NotJson),
        },
    };
    credential.retain(|key, _| !ACCOUNT_KEYS.contains(&key.as_str()));
    for (key, value) in sign_in {
        if ACCOUNT_KEYS.contains(&key.as_str()) {
            credential.insert(key.clone(), value.clone());
        }
    }
    Ok(Value::Object(credential).to_string())
}

/// The account the CLI is signed in to, as `.claude.json` names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    /// The account and its organization, as [`claude_sign_in::account`]
    /// names them.
    pub id: String,
    pub email: Option<String>,
    pub organization: Option<String>,
    /// `oauthAccount` as the CLI wrote it, to write back whole.
    pub oauth_account: Value,
}

/// The account `.claude.json`'s text names, or `None` when signed out.
pub fn identity(config: &str) -> Option<Identity> {
    let id = claude_sign_in::account(config)?;
    let value: Value = serde_json::from_str(config).ok()?;
    let oauth_account = value.get("oauthAccount")?.clone();
    let text = |key: &str| {
        oauth_account
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    Some(Identity {
        id,
        email: text("emailAddress"),
        organization: text("organizationName"),
        oauth_account,
    })
}

/// `.claude.json`'s text with `oauth_account` as its account, the rest as
/// it was, written as the CLI writes it.
pub fn with_identity(config: &str, oauth_account: &Value) -> Result<String, CredentialError> {
    let mut value = match config.trim() {
        "" => Value::Object(Map::new()),
        text => serde_json::from_str::<Value>(text).map_err(|_| CredentialError::NotJson)?,
    };
    let Value::Object(object) = &mut value else {
        return Err(CredentialError::NotJson);
    };
    object.insert("oauthAccount".to_owned(), oauth_account.clone());
    serde_json::to_string_pretty(&value).map_err(|_| CredentialError::NotJson)
}

/// A limit window as tern last saw it for an account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownWindow {
    pub id: String,
    /// `session`, `weekly`, `monthly` or another kind.
    pub kind: String,
    pub label: String,
    pub used_percent: f64,
    #[serde(default)]
    pub resets_at: Option<String>,
    /// How fast its use has been rising in this period of the window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burn: Option<Burn>,
}

/// How long the readings a burn rate runs between must be apart at least,
/// so a rate is not read off two readings seconds apart.
pub const BURN_SPAN: jiff::SignedDuration = jiff::SignedDuration::from_mins(5);

/// How fast a window's use has been rising, from the readings tern kept of
/// it in one period of the window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Burn {
    /// The reading the next rate runs from: when it was taken, and the use
    /// it read.
    pub since: String,
    pub since_used: f64,
    /// Points per hour between the last two readings at least
    /// [`BURN_SPAN`] apart, once there were two.
    #[serde(default)]
    pub per_hour: Option<f64>,
}

impl Burn {
    /// The burn of `window`, read at `checked`, after `before`, the same
    /// window as tern last kept it, read at `checked_before`. A window that
    /// reset in between, or readings out of order, start over.
    fn after(
        window: &KnownWindow,
        checked: Timestamp,
        before: Option<(&KnownWindow, Timestamp)>,
    ) -> Self {
        let fresh = Burn {
            since: checked.to_string(),
            since_used: window.used_percent,
            per_hour: None,
        };
        // The same period of the window: its reset has not moved, give or
        // take how two sources may round it, and has not passed.
        let same_period = |before: &KnownWindow| match (before.resets_at(), window.resets_at()) {
            (Some(was), Some(is)) => was.duration_since(is).abs() < BURN_SPAN && was > checked,
            _ => false,
        };
        let Some((before, checked_before)) = before.filter(|(before, _)| {
            before.id == window.id
                && same_period(before)
                && before.used_percent <= window.used_percent
        }) else {
            return fresh;
        };
        let (since, since_used, per_hour) = match &before.burn {
            Some(burn) => match burn.since.parse::<Timestamp>() {
                Ok(since) => (since, burn.since_used, burn.per_hour),
                Err(_) => return fresh,
            },
            None => (checked_before, before.used_percent, None),
        };
        let span = checked.duration_since(since);
        if span.is_negative() || since_used > window.used_percent {
            return fresh;
        }
        if span < BURN_SPAN {
            return Burn {
                since: since.to_string(),
                since_used,
                per_hour,
            };
        }
        Burn {
            per_hour: Some((window.used_percent - since_used) / (span.as_secs_f64() / 3600.)),
            ..fresh
        }
    }
}

impl KnownWindow {
    fn of(window: &UsageWindow) -> Self {
        Self {
            id: window.id.clone(),
            kind: match window.kind {
                WindowKind::Session => "session",
                WindowKind::Weekly => "weekly",
                WindowKind::Monthly => "monthly",
                WindowKind::Other => "other",
            }
            .to_owned(),
            label: window.label.clone(),
            used_percent: window.used_percent,
            resets_at: window.resets_at.clone(),
            burn: None,
        }
    }

    /// The window as the server sends one, to show as the thread panel does.
    pub fn window(&self) -> UsageWindow {
        UsageWindow {
            id: self.id.clone(),
            kind: match self.kind.as_str() {
                "session" => WindowKind::Session,
                "weekly" => WindowKind::Weekly,
                "monthly" => WindowKind::Monthly,
                _ => WindowKind::Other,
            },
            label: self.label.clone(),
            model_ids: None,
            provider_ids: None,
            used_percent: self.used_percent,
            resets_at: self.resets_at.clone(),
            window_duration_mins: None,
        }
    }

    /// How much of it is used at `now`: nothing once it has reset.
    pub(crate) fn used_at(&self, now: Timestamp) -> f64 {
        match self.resets_at() {
            Some(at) if at <= now => 0.,
            _ => self.used_percent,
        }
    }

    pub(crate) fn resets_at(&self) -> Option<Timestamp> {
        self.resets_at.as_deref()?.parse().ok()
    }
}

/// An account's limits, as tern last saw them while it was signed in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownLimits {
    pub checked_at: String,
    /// The windows for every model, in the order they show.
    pub windows: Vec<KnownWindow>,
}

/// The last successful reading for a saved account, including model windows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComparisonLimits {
    pub checked_at: String,
    pub windows: Vec<UsageWindow>,
}

/// A Claude account tern keeps. Its credential lives in tern's Keychain
/// items, by [`Account::id`]; this holds only what the list shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    /// A name the user gave it.
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub organization: Option<String>,
    /// `oauthAccount` as the CLI wrote it.
    pub oauth_account: Value,
    #[serde(default)]
    pub limits: Option<KnownLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison_limits: Option<ComparisonLimits>,
    /// The plan it is on, as its sign-in names it ([`plan_of`]), kept when
    /// tern keeps its sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
}

/// The plan a sign-in, the account's part of the CLI's credential, is on:
/// the rate-limit tier the CLI keeps, such as `default_claude_max_5x`, or
/// else the subscription type, such as `pro`.
pub fn plan_of(sign_in: &Map<String, Value>) -> Option<String> {
    let oauth = sign_in.get("claudeAiOauth")?;
    let text = |key: &str| {
        oauth
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty() && *text != "default")
            .map(str::to_owned)
    };
    text("rateLimitTier").or_else(|| text("subscriptionType"))
}

/// How much a plan holds, in Pro plans: Max holds 5 or 20 (its tier says
/// which, and 5 when it does not), Ultra 10. An unknown plan counts as Pro,
/// so an account whose plan tern has not read yet is not put ahead.
pub fn plan_size(plan: Option<&str>) -> f64 {
    let Some(plan) = plan.map(str::to_ascii_lowercase) else {
        return 1.;
    };
    if plan.contains("20x") {
        20.
    } else if plan.contains("ultra") {
        10.
    } else if plan.contains("5x") || plan.contains("max") {
        5.
    } else {
        1.
    }
}

/// An account's name as tern shows it, and whether that name is the
/// account's email, which tern shows masked until the cursor is over it. A
/// name the user gave is shown as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownName {
    pub text: String,
    pub email: bool,
}

impl ShownName {
    /// The email the name is, to mask.
    pub fn email(&self) -> Option<&str> {
        self.email.then_some(self.text.as_str())
    }
}

impl Account {
    /// Retains a newer comparison reading while an account edit is applied.
    pub fn merge_comparison(&mut self, other: &Self) {
        let Some(reading) = &other.comparison_limits else {
            return;
        };
        let at = |reading: &ComparisonLimits| reading.checked_at.parse::<Timestamp>().ok();
        if at(reading) > self.comparison_limits.as_ref().and_then(at) {
            self.comparison_limits = Some(reading.clone());
        }
    }

    /// Retains a newer reading of its limits while an account edit is
    /// applied.
    pub fn merge_limits(&mut self, other: &Self) {
        let Some(reading) = &other.limits else {
            return;
        };
        let at = |reading: &KnownLimits| reading.checked_at.parse::<Timestamp>().ok();
        if at(reading) > self.limits.as_ref().and_then(at) {
            self.limits = Some(reading.clone());
        }
    }

    /// What the list calls it: the user's name for it, its email, its
    /// organization, or its id.
    pub fn name(&self) -> &str {
        self.label
            .as_deref()
            .or(self.email.as_deref())
            .or(self.organization.as_deref())
            .unwrap_or(&self.id)
    }

    /// Its email, when [`Self::name`] is it rather than a name the user
    /// gave.
    pub fn email_name(&self) -> Option<&str> {
        self.label
            .is_none()
            .then_some(self.email.as_deref())
            .flatten()
    }

    /// [`Self::name`], with whether it is the email.
    pub fn shown_name(&self) -> ShownName {
        ShownName {
            text: self.name().to_owned(),
            email: self.email_name().is_some(),
        }
    }

    /// The most used of its windows at `now`, or `None` with none known.
    pub fn used(&self, now: Timestamp) -> Option<f64> {
        let limits = self.limits.as_ref()?;
        limits
            .windows
            .iter()
            .map(|window| window.used_at(now))
            .reduce(f64::max)
    }

    /// The room it has left at `now` for its plan, in Pro plans: what its
    /// most used window leaves, times [`plan_size`]. A plan with no 5-hour
    /// window counts its weekly one. `None` with no window known.
    pub fn room(&self, now: Timestamp) -> Option<f64> {
        let used = self.used(now)?;
        Some(plan_size(self.plan.as_deref()) * (100. - used).max(0.) / 100.)
    }

    /// Whether it may run at `now`: no known window of it is full.
    pub fn has_room(&self, now: Timestamp) -> bool {
        self.used(now).is_none_or(|used| used < 100.)
    }

    /// When it has room again, if it is full at `now`: when its last full
    /// window resets. `None` when a full window does not say.
    pub fn room_at(&self, now: Timestamp) -> Option<Timestamp> {
        let limits = self.limits.as_ref()?;
        let mut latest: Option<Timestamp> = None;
        for window in &limits.windows {
            if window.used_at(now) >= 100. {
                let at = window.resets_at()?;
                latest = Some(latest.map_or(at, |latest| latest.max(at)));
            }
        }
        latest
    }
}

/// The accounts tern keeps, in the user's order, which starts as the order
/// they were added.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Accounts {
    #[serde(default)]
    pub accounts: Vec<Account>,
    /// An account the user removed while the CLI was signed in to it, which
    /// tern does not keep again until the CLI signs in to it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined: Option<String>,
}

impl Accounts {
    pub fn get(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|account| account.id == id)
    }

    /// Keeps `identity`, or brings a kept one's details up to date. Returns
    /// whether it is new.
    pub fn keep(&mut self, identity: &Identity) -> bool {
        if let Some(account) = self.accounts.iter_mut().find(|a| a.id == identity.id) {
            account.email = identity.email.clone();
            account.organization = identity.organization.clone();
            account.oauth_account = identity.oauth_account.clone();
            return false;
        }
        self.accounts.push(Account {
            id: identity.id.clone(),
            label: None,
            email: identity.email.clone(),
            organization: identity.organization.clone(),
            oauth_account: identity.oauth_account.clone(),
            limits: None,
            comparison_limits: None,
            plan: None,
        });
        true
    }

    /// Notes `plan` as account `id`'s, as its sign-in names it. A sign-in
    /// that names none leaves the one kept. Returns whether it changed.
    pub fn note_plan(&mut self, id: &str, plan: Option<String>) -> bool {
        match (self.accounts.iter_mut().find(|a| a.id == id), plan) {
            (Some(account), Some(plan)) if account.plan.as_ref() != Some(&plan) => {
                account.plan = Some(plan);
                true
            }
            _ => false,
        }
    }

    /// Names the account `label`, or takes its name away when it is blank.
    pub fn rename(&mut self, id: &str, label: &str) {
        if let Some(account) = self.accounts.iter_mut().find(|a| a.id == id) {
            let label = label.trim();
            account.label = (!label.is_empty()).then(|| label.to_owned());
        }
    }

    /// Forgets account `id`. When the CLI is still signed in to it
    /// (`signed_in`), tern does not keep it again on its own until the CLI
    /// signs in to it again.
    pub fn remove(&mut self, id: &str, signed_in: Option<&str>) {
        self.accounts.retain(|account| account.id != id);
        if signed_in == Some(id) {
            self.declined = Some(id.to_owned());
        }
    }

    /// Takes in the account the CLI is signed in to now, and says whether
    /// tern keeps it on its own: one it does not keep yet, unless the user
    /// removed it while the CLI stayed signed in to it. Leaving that
    /// account, by signing out or in to another, lifts it, so signing in to
    /// it again keeps it.
    pub fn should_keep(&mut self, signed_in: Option<&str>) -> bool {
        if self.declined.is_some() && self.declined.as_deref() != signed_in {
            self.declined = None;
        }
        signed_in.is_some_and(|id| self.get(id).is_none() && self.declined.as_deref() != Some(id))
    }

    /// Notes `limits` as account `id`'s. Only the windows for every model
    /// count, since a window for some models stops only those. A reading
    /// older than the one kept is left out. Returns whether anything
    /// changed.
    pub fn record(&mut self, id: &str, limits: &UsageLimits) -> bool {
        let Some(account) = self.accounts.iter_mut().find(|a| a.id == id) else {
            return false;
        };
        if limits.unavailable.is_some() && limits.windows.is_empty() {
            return false;
        }
        let checked = limits.checked_at.parse::<Timestamp>().ok();
        let before = account.limits.as_ref().and_then(|before| {
            let at = before.checked_at.parse::<Timestamp>().ok()?;
            Some((before, at))
        });
        // A reading older than the one kept, as a check that took longer
        // than the server's probe, never replaces it.
        if let (Some(checked), Some((_, before_at))) = (checked, before)
            && checked < before_at
        {
            return false;
        }
        let known = KnownLimits {
            checked_at: limits.checked_at.clone(),
            windows: usage_limits::ordered(&limits.windows)
                .into_iter()
                .filter(|window| usage_limits::scope(window).is_none())
                .map(|window| {
                    let mut window = KnownWindow::of(window);
                    window.burn = checked.map(|checked| {
                        let same = before.and_then(|(limits, at)| {
                            let same = limits.windows.iter().find(|w| w.id == window.id)?;
                            Some((same, at))
                        });
                        Burn::after(&window, checked, same)
                    });
                    window
                })
                .collect(),
        };
        if account.limits.as_ref() == Some(&known) {
            return false;
        }
        account.limits = Some(known);
        true
    }

    /// Saves a reading attributed to this account for the comparison view.
    pub fn record_comparison(&mut self, id: &str, limits: &UsageLimits) -> bool {
        let Some(account) = self.accounts.iter_mut().find(|a| a.id == id) else {
            return false;
        };
        let Ok(checked_at) = limits.checked_at.parse::<Timestamp>() else {
            return false;
        };
        if limits.windows.is_empty()
            || limits.unavailable.is_some()
            || limits.needs_usage_access == Some(true)
            || account
                .comparison_limits
                .as_ref()
                .and_then(|saved| saved.checked_at.parse::<Timestamp>().ok())
                .is_some_and(|saved| saved > checked_at)
        {
            return false;
        }
        let known = ComparisonLimits {
            checked_at: limits.checked_at.clone(),
            windows: limits.windows.clone(),
        };
        if account.comparison_limits.as_ref() == Some(&known) {
            return false;
        }
        account.comparison_limits = Some(known);
        true
    }
}

/// Where to go when the active account is at its limit.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick<'a> {
    /// The account most likely to have room.
    Switch(&'a Account),
    /// Every other account is full too, with when the soonest one has room
    /// again, if any says.
    AllLimited(Option<Timestamp>),
    /// No other account is kept.
    NoOther,
}

/// The account to switch to from `active`: of the others with room, the one
/// with the most room for its plan at `now` ([`Account::room`]), a window
/// that has reset counting as empty. One whose limits tern has not seen yet
/// comes after those known to have room, and among equals the first in the
/// user's order wins.
pub fn pick<'a>(accounts: &'a [Account], active: Option<&str>, now: Timestamp) -> Pick<'a> {
    let others: Vec<&Account> = accounts
        .iter()
        .filter(|account| Some(account.id.as_str()) != active)
        .collect();
    if others.is_empty() {
        return Pick::NoOther;
    }
    let best = others
        .iter()
        .filter(|account| account.has_room(now))
        .min_by(|a, b| {
            let rank = |account: &Account| match account.room(now) {
                Some(room) => (false, -room),
                None => (true, 0.),
            };
            let (a, b) = (rank(a), rank(b));
            a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
        });
    match best {
        Some(account) => Pick::Switch(account),
        None => Pick::AllLimited(others.iter().filter_map(|a| a.room_at(now)).min()),
    }
}

/// Whether `limits` say Claude cannot run at `now`: a window for every
/// model is full and has not reset.
pub fn at_limit(limits: &UsageLimits, now: Timestamp) -> bool {
    limits.windows.iter().any(|window| {
        usage_limits::scope(window).is_none()
            && window.used_percent >= 100.
            && KnownWindow::of(window).used_at(now) >= 100.
    })
}

/// What tern offers to do about a Claude limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// The server runs on another computer, where the sign-in is.
    Remote,
    /// No other account is kept: add one.
    Add,
    /// Switch to another kept account.
    Switch,
}

/// What to offer for a server, by whether it runs on this Mac, with
/// `accounts` kept and `active` signed in.
pub fn offer(local: bool, accounts: &Accounts, active: Option<&str>) -> Offer {
    if !local {
        return Offer::Remote;
    }
    if accounts
        .accounts
        .iter()
        .any(|account| Some(account.id.as_str()) != active)
    {
        Offer::Switch
    } else {
        Offer::Add
    }
}

/// What switching to an account does first.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// Keeps the credential of the account signed in now, since the CLI
    /// rotates it while it is in use and the copy tern has goes stale, then
    /// writes the target's.
    CaptureThenWrite { capture: Identity, target: String },
    /// Nobody is signed in: writes the target's.
    Write { target: String },
}

/// Why switching cannot start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("that account is already signed in")]
    AlreadyActive,
    #[error("that account is not kept")]
    Unknown,
}

/// Why a step with the accounts failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountError {
    /// Nobody is signed in to the CLI.
    SignedOut,
    /// The CLI keeps the sign-in sealed in its overflow item.
    Sealed,
    /// The CLI's credential or `.claude.json` is not what tern can read.
    Broken,
    /// tern has no credential kept for the account.
    Missing,
    AlreadyActive,
    Unknown,
    /// A test run would reach the real sign-in.
    NotInTests,
    /// `claude auth logout` did not sign the folder out, in its words, so
    /// the folder stays.
    LogoutFailed(String),
    /// The Keychain or a file refused, as it explains it.
    Failed(String),
}

impl From<CredentialError> for AccountError {
    fn from(error: CredentialError) -> Self {
        match error {
            CredentialError::NotJson => AccountError::Broken,
            CredentialError::SignedOut => AccountError::SignedOut,
            CredentialError::Sealed => AccountError::Sealed,
        }
    }
}

impl From<PlanError> for AccountError {
    fn from(error: PlanError) -> Self {
        match error {
            PlanError::AlreadyActive => AccountError::AlreadyActive,
            PlanError::Unknown => AccountError::Unknown,
        }
    }
}

impl From<std::io::Error> for AccountError {
    fn from(error: std::io::Error) -> Self {
        AccountError::Failed(error.to_string())
    }
}

/// How to switch to `target`, with `on_disk` signed in now. The account
/// signed in is captured whether or not it is kept, so switching never
/// loses a sign-in.
pub fn plan(
    accounts: &Accounts,
    on_disk: Option<&Identity>,
    target: &str,
) -> Result<Plan, PlanError> {
    if accounts.get(target).is_none() {
        return Err(PlanError::Unknown);
    }
    match on_disk {
        Some(identity) if identity.id == target => Err(PlanError::AlreadyActive),
        Some(identity) => Ok(Plan::CaptureThenWrite {
            capture: identity.clone(),
            target: target.to_owned(),
        }),
        None => Ok(Plan::Write {
            target: target.to_owned(),
        }),
    }
}

/// Turns of Claude threads that a usage limit stopped, as they come in.
#[derive(Debug, Default)]
pub struct LimitedRuns {
    /// The limited run of each thread, as last seen.
    seen: HashMap<ThreadId, RunId>,
    primed: bool,
}

impl LimitedRuns {
    /// The latest run, if a usage limit still holds this thread.
    pub fn stopped_run(thread: &ThreadShell) -> Option<&RunId> {
        if thread.status == ShellThreadStatus::Failed
            && thread.last_error_class.as_deref() == Some("usage_limit")
            && thread.archived_at.is_none()
            && thread.deleted_at.is_none()
        {
            thread.latest_run_id.as_ref()
        } else {
            None
        }
    }

    /// Takes in `threads`, those `is_claude` runs on Claude, and returns
    /// the runs a usage limit stopped since the last look. The first look
    /// only remembers, so a limit hit before tern started sets nothing off.
    pub fn observe<'a>(
        &mut self,
        threads: impl IntoIterator<Item = &'a ThreadShell>,
        is_claude: impl Fn(&ThreadShell) -> bool,
    ) -> Vec<(ThreadId, RunId)> {
        let mut now = HashMap::new();
        for thread in threads {
            if let Some(run) = Self::stopped_run(thread)
                && is_claude(thread)
            {
                now.insert(thread.id.clone(), run.clone());
            }
        }
        let fresh = if self.primed {
            now.iter()
                .filter(|(thread, run)| self.seen.get(*thread) != Some(*run))
                .map(|(thread, run)| (thread.clone(), run.clone()))
                .collect()
        } else {
            Vec::new()
        };
        self.seen = now;
        self.primed = true;
        fresh
    }

    /// Whether `run` of `thread` is still stopped by its limit, so resuming
    /// it is still wanted.
    pub fn still_limited(&self, thread: &ThreadId, run: &RunId) -> bool {
        self.seen.get(thread) == Some(run)
    }

    /// The runs stopped by a limit now, whose notices offer a switch.
    pub fn runs(&self) -> impl Iterator<Item = &RunId> {
        self.seen.values()
    }

    /// The runs stopped by a limit now, with their threads.
    pub fn stopped(&self) -> impl Iterator<Item = (&ThreadId, &RunId)> {
        self.seen.iter()
    }

    /// Whether it has looked yet.
    pub fn primed(&self) -> bool {
        self.primed
    }
}

/// When tern last switched accounts on its own, which keeps it from
/// switching again on limits that still belong to the account it left.
#[derive(Debug, Default)]
pub struct AutoSwitch {
    last: Option<Timestamp>,
    /// Runs waiting to be resumed once the new account is in use.
    pub resume: HashSet<(ThreadId, RunId)>,
}

impl AutoSwitch {
    /// Whether an automatic switch may happen at `now`.
    pub fn due(&self, now: Timestamp) -> bool {
        self.last.is_none_or(|last| {
            now.duration_since(last)
                .try_into()
                .is_ok_and(|since: Duration| since >= COOLDOWN)
        })
    }

    /// Notes a switch at `now`, made by tern or by the user.
    pub fn switched(&mut self, now: Timestamp) {
        self.last = Some(now);
    }

    /// Whether limits checked at `checked_at` were read after the last
    /// switch, so they are the account signed in now.
    pub fn fresh(&self, checked_at: &str) -> bool {
        let Some(last) = self.last else {
            return true;
        };
        checked_at
            .parse::<Timestamp>()
            .is_ok_and(|checked| checked > last)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    const NOW: &str = "2026-12-01T12:00:00Z";

    fn account(id: &str, windows: &[(f64, Option<&str>)]) -> Account {
        Account {
            id: id.to_owned(),
            label: None,
            email: Some(format!("{id}@example.com")),
            organization: None,
            oauth_account: json!({ "accountUuid": id }),
            comparison_limits: None,
            limits: (!windows.is_empty()).then(|| KnownLimits {
                checked_at: "2026-12-01T11:00:00Z".to_owned(),
                windows: windows
                    .iter()
                    .enumerate()
                    .map(|(index, (used, resets))| KnownWindow {
                        id: format!("w{index}"),
                        kind: "session".to_owned(),
                        label: "Session".to_owned(),
                        used_percent: *used,
                        resets_at: resets.map(str::to_owned),
                        burn: None,
                    })
                    .collect(),
            }),
            plan: None,
        }
    }

    fn window(id: &str, used: f64, resets: Option<&str>, models: Option<&[&str]>) -> UsageWindow {
        UsageWindow {
            id: id.to_owned(),
            kind: WindowKind::Weekly,
            label: "Weekly".to_owned(),
            model_ids: models.map(|models| models.iter().map(|m| (*m).to_owned()).collect()),
            provider_ids: None,
            used_percent: used,
            resets_at: resets.map(str::to_owned),
            window_duration_mins: None,
        }
    }

    #[test]
    fn the_keychain_service_follows_the_config_folder() {
        assert_eq!(keychain_service(None, None), "Claude Code-credentials");
        assert_eq!(
            keychain_service(Some(OsStr::new("")), None),
            "Claude Code-credentials"
        );
        // The first 8 hex digits of SHA-256("/tmp/claude").
        let folder = keychain_service(Some(OsStr::new("/tmp/claude")), None);
        let hash = Sha256::digest(b"/tmp/claude");
        assert_eq!(
            folder,
            format!(
                "Claude Code-credentials-{:02x}{:02x}{:02x}{:02x}",
                hash[0], hash[1], hash[2], hash[3]
            )
        );
        assert_ne!(folder, "Claude Code-credentials");
        // The secure storage folder wins, and empty means the plain name.
        assert_eq!(
            keychain_service(Some(OsStr::new("/a")), Some(OsStr::new("/tmp/claude"))),
            folder
        );
        assert_eq!(
            keychain_service(Some(OsStr::new("/a")), Some(OsStr::new(""))),
            "Claude Code-credentials"
        );
    }

    #[test]
    fn the_keychain_account_is_the_user_when_the_cli_takes_it() {
        assert_eq!(keychain_account(Some("me.dev_1-x")), "me.dev_1-x");
        assert_eq!(keychain_account(Some("my name")), "claude-code-user");
        assert_eq!(keychain_account(Some("")), "claude-code-user");
        assert_eq!(keychain_account(None), "claude-code-user");
    }

    #[test]
    fn a_sign_in_is_the_account_part_of_the_credential() {
        let blob = json!({
            "claudeAiOauth": { "accessToken": "a", "refreshToken": "r" },
            "organizationUuid": "o-1",
            "designOauth": { "accessToken": "d" },
            "mcpOAuth": { "server": { "accessToken": "m" } },
            "pluginSecrets": { "p": 1 },
        })
        .to_string();
        let part = sign_in(&blob).unwrap();
        let keys: HashSet<&str> = part.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            HashSet::from(["claudeAiOauth", "organizationUuid", "designOauth"])
        );
        assert_eq!(sign_in("{}"), Err(CredentialError::SignedOut));
        assert_eq!(sign_in("nope"), Err(CredentialError::NotJson));
        let sealed = json!({ "organizationUuid": "", "keychainOverflow": { "slot": "a" } });
        assert_eq!(sign_in(&sealed.to_string()), Err(CredentialError::Sealed));
    }

    #[test]
    fn swapping_keeps_what_belongs_to_the_config_folder() {
        let current = json!({
            "claudeAiOauth": { "accessToken": "old" },
            "chatHistoryOauth": { "accessToken": "old-chat" },
            "organizationUuid": "o-old",
            "mcpOAuth": { "server": { "accessToken": "m" } },
        })
        .to_string();
        let target = sign_in(
            &json!({
                "claudeAiOauth": { "accessToken": "new" },
                "organizationUuid": "o-new",
                "mcpOAuth": { "other": { "accessToken": "n" } },
            })
            .to_string(),
        )
        .unwrap();
        let swapped: Value =
            serde_json::from_str(&swap_sign_in(Some(&current), &target).unwrap()).unwrap();
        assert_eq!(
            swapped,
            json!({
                "claudeAiOauth": { "accessToken": "new" },
                "organizationUuid": "o-new",
                // The old account's other grants go, the folder's MCP
                // sign-ins stay, and the target's do not come along.
                "mcpOAuth": { "server": { "accessToken": "m" } },
            })
        );
        // Nothing yet is an empty credential; a broken one is not touched.
        assert!(swap_sign_in(None, &target).is_ok());
        assert_eq!(
            swap_sign_in(Some("garbage"), &target),
            Err(CredentialError::NotJson)
        );
    }

    #[test]
    fn the_identity_is_written_back_whole_beside_the_rest() {
        let config = r#"{"numStartups": 3, "oauthAccount": {"accountUuid": "a-1", "emailAddress": "me@example.com", "organizationUuid": "o-1", "organizationName": "Me"}}"#;
        let me = identity(config).unwrap();
        assert_eq!(me.id, "a-1/o-1");
        assert_eq!(me.email.as_deref(), Some("me@example.com"));
        assert_eq!(me.organization.as_deref(), Some("Me"));
        assert_eq!(identity(r#"{"numStartups": 3}"#), None);

        let other = json!({ "accountUuid": "b-2", "emailAddress": "you@example.com" });
        let written: Value = serde_json::from_str(&with_identity(config, &other).unwrap()).unwrap();
        assert_eq!(written["numStartups"], 3);
        assert_eq!(written["oauthAccount"], other);
        assert!(with_identity("[1]", &other).is_err());
        assert!(with_identity("", &other).is_ok());
    }

    #[test]
    fn keeping_an_account_twice_updates_it() {
        let mut accounts = Accounts::default();
        let me = identity(
            r#"{"oauthAccount": {"accountUuid": "a-1", "emailAddress": "me@example.com"}}"#,
        )
        .unwrap();
        assert!(accounts.keep(&me));
        accounts.rename("a-1", "  Work ");
        assert_eq!(accounts.get("a-1").unwrap().name(), "Work");
        let renamed = Identity {
            email: Some("new@example.com".to_owned()),
            ..me
        };
        assert!(!accounts.keep(&renamed));
        let kept = accounts.get("a-1").unwrap();
        assert_eq!(
            (kept.name(), kept.email.as_deref()),
            ("Work", Some("new@example.com"))
        );
        // A name the user gave shows as it is, the email masked.
        assert_eq!(kept.email_name(), None);
        accounts.rename("a-1", " ");
        let kept = accounts.get("a-1").unwrap();
        assert_eq!(kept.name(), "new@example.com");
        assert_eq!(kept.shown_name().email(), Some("new@example.com"));
        accounts.remove("a-1", None);
        assert!(accounts.accounts.is_empty());
    }

    #[test]
    fn the_account_signed_in_is_kept_on_its_own() {
        let mut accounts = Accounts::default();
        assert!(!accounts.should_keep(None), "signed out");
        assert!(accounts.should_keep(Some("a")));
        accounts.accounts.push(account("a", &[]));
        assert!(!accounts.should_keep(Some("a")), "kept already");
        assert!(accounts.should_keep(Some("b")));
    }

    #[test]
    fn an_account_removed_while_signed_in_waits_for_a_new_sign_in() {
        let mut accounts = Accounts {
            accounts: vec![account("a", &[]), account("b", &[])],
            ..Accounts::default()
        };
        accounts.remove("a", Some("a"));
        assert!(!accounts.should_keep(Some("a")), "still signed in to it");
        assert!(!accounts.should_keep(Some("a")), "every look after");
        // Signing out, then in again, keeps it.
        assert!(!accounts.should_keep(None));
        assert!(accounts.should_keep(Some("a")));

        accounts.accounts.push(account("a", &[]));
        accounts.remove("a", Some("a"));
        // So does signing in to another account first.
        assert!(!accounts.should_keep(Some("b")));
        assert!(accounts.should_keep(Some("a")));

        // An account removed while another is signed in comes back at once.
        accounts.remove("b", Some("a"));
        assert_eq!(accounts.declined, None);
        assert!(accounts.should_keep(Some("b")));
    }

    #[test]
    fn an_account_with_no_email_is_named_by_its_organization() {
        let mut accounts = Accounts::default();
        accounts.keep(&Identity {
            id: "a".to_owned(),
            email: None,
            organization: Some("Example Inc".to_owned()),
            oauth_account: json!({ "accountUuid": "a" }),
        });
        assert_eq!(accounts.get("a").unwrap().name(), "Example Inc");
    }

    #[test]
    fn the_burn_runs_between_readings_at_least_five_minutes_apart() {
        let mut accounts = Accounts {
            accounts: vec![account("a", &[])],
            ..Accounts::default()
        };
        let resets = "2026-12-01T15:00:00Z";
        let mut read = |checked: &str, used: f64, resets: &str| {
            accounts.record(
                "a",
                &UsageLimits {
                    checked_at: checked.to_owned(),
                    windows: vec![window("seven_day", used, Some(resets), None)],
                    ..UsageLimits::default()
                },
            );
            accounts.get("a").unwrap().limits.as_ref().unwrap().windows[0]
                .burn
                .clone()
                .unwrap()
        };
        // The first reading has no rate yet.
        assert_eq!(read("2026-12-01T12:00:00Z", 40., resets).per_hour, None);
        // Two minutes on is too soon to read one off.
        let soon = read("2026-12-01T12:02:00Z", 42., resets);
        assert_eq!(
            (soon.since.as_str(), soon.per_hour),
            ("2026-12-01T12:00:00Z", None)
        );
        // Ten minutes from the first: 5 points in 10 minutes.
        let rate = read("2026-12-01T12:10:00Z", 45., resets);
        assert_eq!(rate.per_hour, Some(30.));
        assert_eq!(rate.since, "2026-12-01T12:10:00Z");
        // Too soon again keeps the rate, though the reset reads a second
        // later.
        assert_eq!(
            read("2026-12-01T12:11:00Z", 46., "2026-12-01T15:00:01Z").per_hour,
            Some(30.)
        );
        // A window that reset starts over.
        assert_eq!(
            read("2026-12-01T15:01:00Z", 1., "2026-12-01T20:00:00Z").per_hour,
            None
        );
    }

    #[test]
    fn the_plan_is_read_from_the_sign_in_and_weighs_the_room() {
        let sign_in = |oauth: Value| {
            let Value::Object(map) = json!({ "claudeAiOauth": oauth }) else {
                unreachable!()
            };
            plan_of(&map)
        };
        // The tier says more than the subscription.
        assert_eq!(
            sign_in(
                json!({ "subscriptionType": "max", "rateLimitTier": "default_claude_max_20x" })
            ),
            Some("default_claude_max_20x".to_owned())
        );
        assert_eq!(
            sign_in(json!({ "subscriptionType": "pro", "rateLimitTier": "default" })),
            Some("pro".to_owned())
        );
        assert_eq!(sign_in(json!({ "accessToken": "x" })), None);
        assert_eq!(plan_size(Some("pro")), 1.);
        assert_eq!(plan_size(Some("max")), 5.);
        assert_eq!(plan_size(Some("default_claude_max_5x")), 5.);
        assert_eq!(plan_size(Some("default_claude_max_20x")), 20.);
        assert_eq!(plan_size(Some("ultra")), 10.);
        assert_eq!(plan_size(Some("team")), 1.);
        assert_eq!(plan_size(None), 1.);
        // Room is what the most used window leaves, times the plan.
        let now = at(NOW);
        let max = Account {
            plan: Some("max".to_owned()),
            ..account("a", &[(60., None), (20., None)])
        };
        assert_eq!(max.room(now), Some(2.));
        // A plan a sign-in does not name leaves the one noted.
        let mut accounts = Accounts {
            accounts: vec![max],
            ..Accounts::default()
        };
        assert!(!accounts.note_plan("a", None));
        assert!(accounts.note_plan("a", Some("ultra".to_owned())));
        assert_eq!(accounts.get("a").unwrap().plan.as_deref(), Some("ultra"));
    }

    #[test]
    fn recording_keeps_only_the_windows_for_every_model() {
        let mut accounts = Accounts {
            accounts: vec![account("a", &[])],
            ..Accounts::default()
        };
        let limits = UsageLimits {
            checked_at: "2026-12-01T11:59:00Z".to_owned(),
            windows: vec![
                window("seven_day_fable", 100., None, Some(&["fable"])),
                window("seven_day", 40., None, None),
            ],
            ..UsageLimits::default()
        };
        assert!(accounts.record("a", &limits));
        assert!(!accounts.record("a", &limits), "nothing changed");
        assert!(!accounts.record("b", &limits), "not kept");
        let kept = accounts.get("a").unwrap().limits.as_ref().unwrap();
        assert_eq!(kept.windows.len(), 1);
        assert_eq!(kept.windows[0].id, "seven_day");
    }

    #[test]
    fn an_older_reading_never_replaces_a_newer_one() {
        let mut accounts = Accounts {
            accounts: vec![account("a", &[])],
            ..Accounts::default()
        };
        let reading = |checked: &str, used: f64| UsageLimits {
            checked_at: checked.to_owned(),
            windows: vec![window("seven_day", used, None, None)],
            ..UsageLimits::default()
        };
        assert!(accounts.record("a", &reading("2026-12-01T12:00:00Z", 40.)));
        assert!(!accounts.record("a", &reading("2026-12-01T11:59:00Z", 10.)));
        let kept = accounts.get("a").unwrap().limits.as_ref().unwrap();
        assert_eq!(
            (kept.checked_at.as_str(), kept.windows[0].used_percent),
            ("2026-12-01T12:00:00Z", 40.)
        );
        assert!(accounts.record("a", &reading("2026-12-01T12:01:00Z", 41.)));
    }

    #[test]
    fn the_pick_is_the_least_used_account_with_room() {
        let now = at(NOW);
        let accounts = vec![
            account("active", &[(100., Some("2026-12-01T15:00:00Z"))]),
            account("busy", &[(70., None)]),
            account("light", &[(20., None)]),
            account("unknown", &[]),
            // Full, but its window reset an hour ago, so it is empty.
            account("reset", &[(100., Some("2026-12-01T11:00:00Z"))]),
        ];
        assert_eq!(
            pick(&accounts, Some("active"), now),
            Pick::Switch(&accounts[4])
        );
        assert_eq!(
            pick(&accounts[..4], Some("active"), now),
            Pick::Switch(&accounts[2])
        );
        // One tern has not seen comes after those known to have room.
        assert_eq!(
            pick(
                &[
                    accounts[0].clone(),
                    accounts[1].clone(),
                    accounts[3].clone()
                ],
                Some("active"),
                now
            ),
            Pick::Switch(&accounts[1])
        );
        assert_eq!(pick(&accounts[..1], Some("active"), now), Pick::NoOther);
        // Signed out: any kept account may be picked.
        assert_eq!(
            pick(&accounts[..1], None, now),
            Pick::AllLimited(Some(at("2026-12-01T15:00:00Z")))
        );
    }

    #[test]
    fn with_every_account_full_the_pick_says_when_the_soonest_has_room() {
        let now = at(NOW);
        let accounts = vec![
            account("active", &[(100., Some("2026-12-01T13:00:00Z"))]),
            // Has room when its later full window resets.
            account(
                "a",
                &[
                    (100., Some("2026-12-01T14:00:00Z")),
                    (100., Some("2026-12-01T16:00:00Z")),
                    (50., Some("2026-12-01T20:00:00Z")),
                ],
            ),
            account("b", &[(100., Some("2026-12-01T15:00:00Z"))]),
            // Full with no reset time: never the soonest.
            account("c", &[(100., None)]),
        ];
        assert_eq!(
            pick(&accounts, Some("active"), now),
            Pick::AllLimited(Some(at("2026-12-01T15:00:00Z")))
        );
        assert_eq!(
            pick(&accounts[3..], Some("active"), now),
            Pick::AllLimited(None)
        );
    }

    #[test]
    fn a_limit_is_a_full_window_for_every_model_not_yet_reset() {
        let now = at(NOW);
        let limits = |windows| UsageLimits {
            checked_at: NOW.to_owned(),
            windows,
            ..UsageLimits::default()
        };
        assert!(at_limit(
            &limits(vec![window(
                "seven_day",
                100.,
                Some("2026-12-02T00:00:00Z"),
                None
            )]),
            now
        ));
        assert!(at_limit(
            &limits(vec![window("five_hour", 100., None, None)]),
            now
        ));
        assert!(!at_limit(
            &limits(vec![window("seven_day", 99.5, None, None)]),
            now
        ));
        assert!(!at_limit(
            &limits(vec![window(
                "seven_day",
                100.,
                Some("2026-12-01T11:00:00Z"),
                None
            )]),
            now
        ));
        assert!(!at_limit(
            &limits(vec![window(
                "seven_day_fable",
                100.,
                None,
                Some(&["fable"])
            )]),
            now
        ));
    }

    #[test]
    fn switching_is_offered_only_for_a_server_on_this_mac() {
        let accounts = Accounts {
            accounts: vec![account("a", &[]), account("b", &[])],
            ..Accounts::default()
        };
        assert_eq!(offer(false, &accounts, Some("a")), Offer::Remote);
        assert_eq!(offer(true, &accounts, Some("a")), Offer::Switch);
        let one = Accounts {
            accounts: vec![account("a", &[])],
            ..Accounts::default()
        };
        assert_eq!(offer(true, &one, Some("a")), Offer::Add);
        assert_eq!(offer(true, &one, None), Offer::Switch);
        assert_eq!(offer(true, &Accounts::default(), None), Offer::Add);
    }

    #[test]
    fn switching_captures_the_account_signed_in_first() {
        let accounts = Accounts {
            accounts: vec![account("a", &[]), account("b", &[])],
            ..Accounts::default()
        };
        let signed_in = |id: &str| Identity {
            id: id.to_owned(),
            email: None,
            organization: None,
            oauth_account: json!({ "accountUuid": id }),
        };
        assert_eq!(
            plan(&accounts, Some(&signed_in("a")), "b"),
            Ok(Plan::CaptureThenWrite {
                capture: signed_in("a"),
                target: "b".to_owned()
            })
        );
        // One tern does not keep yet is captured too, so it is not lost.
        assert_eq!(
            plan(&accounts, Some(&signed_in("z")), "b"),
            Ok(Plan::CaptureThenWrite {
                capture: signed_in("z"),
                target: "b".to_owned()
            })
        );
        assert_eq!(
            plan(&accounts, None, "b"),
            Ok(Plan::Write {
                target: "b".to_owned()
            })
        );
        assert_eq!(
            plan(&accounts, Some(&signed_in("b")), "b"),
            Err(PlanError::AlreadyActive)
        );
        assert_eq!(plan(&accounts, None, "c"), Err(PlanError::Unknown));
    }

    fn thread(id: &str, limited_run: Option<&str>, claude: bool) -> ThreadShell {
        let mut shell = tern_core::Shell::default();
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| tern_protocol::rpc::decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                tern_protocol::rpc::ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .take(1)
            .for_each(|value| {
                shell.apply(serde_json::from_value(value).unwrap());
            });
        let mut row = shell.threads.remove(0);
        row.id = ThreadId(id.into());
        row.provider_instance_id = Some(if claude { "claudeAgent" } else { "codex" }.to_owned());
        row.latest_run_id = Some(RunId(limited_run.unwrap_or("run-ok").into()));
        match limited_run {
            Some(_) => {
                row.status = ShellThreadStatus::Failed;
                row.last_error_class = Some("usage_limit".to_owned());
            }
            None => {
                row.status = ShellThreadStatus::Idle;
                row.last_error_class = None;
            }
        }
        row
    }

    #[test]
    fn only_a_claude_run_newly_stopped_by_a_limit_counts() {
        let claude =
            |thread: &ThreadShell| thread.provider_instance_id.as_deref() == Some("claudeAgent");
        let mut runs = LimitedRuns::default();
        // Stopped before tern looked: remembered, not set off.
        let first = [thread("t1", Some("r1"), true), thread("t2", None, true)];
        assert!(runs.observe(&first, claude).is_empty());
        assert!(runs.still_limited(&ThreadId("t1".into()), &RunId("r1".into())));
        assert_eq!(runs.runs().collect::<Vec<_>>(), vec![&RunId("r1".into())]);
        // The same run again: nothing new.
        assert!(runs.observe(&first, claude).is_empty());
        // A new limit on t2, and one on a Codex thread that does not count.
        let second = [
            thread("t1", Some("r1"), true),
            thread("t2", Some("r2"), true),
            thread("t3", Some("r3"), false),
        ];
        assert_eq!(
            runs.observe(&second, claude),
            vec![(ThreadId("t2".into()), RunId("r2".into()))]
        );
        // Resumed: no longer limited.
        let third = [thread("t1", None, true), thread("t2", Some("r2"), true)];
        assert!(runs.observe(&third, claude).is_empty());
        assert!(!runs.still_limited(&ThreadId("t1".into()), &RunId("r1".into())));
        // Limited again by a later run.
        let fourth = [thread("t1", Some("r4"), true)];
        assert_eq!(
            runs.observe(&fourth, claude),
            vec![(ThreadId("t1".into()), RunId("r4".into()))]
        );
    }

    #[test]
    fn the_cooldown_and_fresh_limits_follow_the_last_switch() {
        let mut auto = AutoSwitch::default();
        let now = at(NOW);
        assert!(auto.due(now));
        assert!(auto.fresh("2026-12-01T11:00:00Z"));
        auto.switched(now);
        assert!(!auto.due(at("2026-12-01T12:00:30Z")));
        assert!(auto.due(at("2026-12-01T12:01:00Z")));
        assert!(!auto.fresh("2026-12-01T11:59:59Z"));
        assert!(!auto.fresh("not a time"));
        assert!(auto.fresh("2026-12-01T12:00:01Z"));
    }
}
