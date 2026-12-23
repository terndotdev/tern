//! Several Claude accounts on this Mac, each signed in with Claude Code's
//! own `claude auth login` in a Claude Code config folder of its own, and
//! switching Claude between them by the folder it runs with.
//!
//! The default account is whatever Claude Code is signed in to in the
//! Claude instance's own home (`~/.claude`, or the home the user set). Every
//! other account lives in a folder tern makes under `claude-profiles`, which
//! shares the user's own Claude Code content and sessions with the default
//! home ([`crate::claude_folders`]). tern never reads, keeps or writes a
//! Claude credential: Claude Code keeps each folder's sign-in where it
//! always does. The design is in `docs/accounts.md`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tern_protocol::ids::{RunId, ThreadId};
use tern_protocol::shell::{ShellThreadStatus, ThreadShell};
use tern_protocol::usage_limits::{UsageLimits, UsageWindow, WindowKind};

use crate::claude_sign_in;
use crate::usage_limits;

/// How long a turn stopped by a limit waits after a switch before it is
/// resumed, so the server has taken the new folder from its settings by the
/// time the turn starts again.
pub const RESUME_AFTER: Duration = Duration::from_secs(5);

/// How long after a switch tern waits before it switches again on its own,
/// so a limit the old account still reports cannot set off another.
pub const COOLDOWN: Duration = Duration::from_secs(60);

/// The account a Claude Code config folder is signed in to, as its
/// `.claude.json` names it under `oauthAccount`. It names the account, not a
/// credential.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    /// The account and its organization, as [`claude_sign_in::account`]
    /// names them.
    pub id: String,
    pub email: Option<String>,
    pub organization: Option<String>,
}

/// The account `.claude.json`'s text names, or `None` when signed out.
pub fn identity(config: &str) -> Option<Identity> {
    let id = claude_sign_in::account(config)?;
    let value: Value = serde_json::from_str(config).ok()?;
    let oauth_account = value.get("oauthAccount")?;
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
    })
}

/// Where an account's Claude Code sign-in is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Home {
    /// The Claude instance's own home, which tern never changes or moves.
    Default,
    /// A folder tern made, `claude-profiles/<folder>` in tern's folder.
    Profile { folder: String },
    /// No folder is signed in to it: it was kept before accounts had
    /// folders, or the default home signed in to another account. Signing
    /// in to it again gives it a folder and keeps its place.
    #[default]
    SignedOut,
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
    /// When it was read, if a later reading of the account left it out
    /// ([`still_holds`]); otherwise it is as new as [`KnownLimits::checked_at`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<String>,
}

/// Whether a window read at `read` still says how much is used at `now`,
/// when a reading left it out then: it has not reset since, as far as its
/// reset time or else its length says. Spend and unknown windows do not,
/// since a reading without them means they no longer apply.
fn still_holds(
    kind: WindowKind,
    resets_at: Option<Timestamp>,
    read: Timestamp,
    now: Timestamp,
) -> bool {
    let length = match kind {
        WindowKind::Session => jiff::SignedDuration::from_hours(5),
        WindowKind::Weekly => jiff::SignedDuration::from_hours(7 * 24),
        WindowKind::Monthly | WindowKind::Other => return false,
    };
    match resets_at {
        Some(resets_at) => resets_at > now,
        None => now.duration_since(read) < length,
    }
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
            checked_at: None,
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

impl KnownLimits {
    /// When `window`, one of these, was read.
    pub fn window_read(&self, window: &KnownWindow) -> Option<Timestamp> {
        let read = window.checked_at.as_ref().unwrap_or(&self.checked_at);
        read.parse().ok()
    }

    /// When its oldest window was read, so no time shown for them all
    /// claims a window is newer than it is.
    pub fn oldest_read(&self) -> &str {
        oldest(
            &self.checked_at,
            self.windows
                .iter()
                .filter_map(|window| window.checked_at.as_deref()),
        )
    }
}

/// The earliest of `checked_at` and `others` that reads as a time.
fn oldest<'a>(checked_at: &'a str, others: impl Iterator<Item = &'a str>) -> &'a str {
    std::iter::once(checked_at)
        .chain(others)
        .filter_map(|at| Some((at.parse::<Timestamp>().ok()?, at)))
        .min_by_key(|(at, _)| *at)
        .map_or(checked_at, |(_, at)| at)
}

/// The last successful reading for a saved account, including model windows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComparisonLimits {
    pub checked_at: String,
    pub windows: Vec<UsageWindow>,
    /// When each window a later reading left out was read, by its id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub older: BTreeMap<String, String>,
}

impl ComparisonLimits {
    /// When its oldest window was read.
    pub fn oldest_read(&self) -> &str {
        oldest(&self.checked_at, self.older.values().map(String::as_str))
    }
}

/// A Claude account tern keeps: what the list shows, and where its sign-in
/// is. tern holds no credential of it.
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
    /// Where Claude Code keeps its sign-in. An account kept before accounts
    /// had folders has none, so it reads as signed out.
    #[serde(default)]
    pub home: Home,
    #[serde(default)]
    pub limits: Option<KnownLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison_limits: Option<ComparisonLimits>,
    /// The plan it is on, such as `default_claude_max_20x` or `max`, as the
    /// server reports it while the account is in use ([`Accounts::note_plan`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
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
    fn new(identity: &Identity, home: Home) -> Self {
        Self {
            id: identity.id.clone(),
            label: None,
            email: identity.email.clone(),
            organization: identity.organization.clone(),
            home,
            limits: None,
            comparison_limits: None,
            plan: None,
        }
    }

    /// Whether Claude Code is signed in to it in a folder, so Claude can be
    /// switched to it.
    pub fn signed_in(&self) -> bool {
        self.home != Home::SignedOut
    }

    /// The folder tern made for it, when it has one.
    pub fn folder(&self) -> Option<&str> {
        match &self.home {
            Home::Profile { folder } => Some(folder),
            Home::Default | Home::SignedOut => None,
        }
    }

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
#[serde(rename_all = "camelCase")]
pub struct Accounts {
    #[serde(default)]
    pub accounts: Vec<Account>,
    /// The home the user set for the Claude instance, which holds the
    /// default account, or `None` for Claude Code's own. tern keeps it while
    /// Claude runs in another account's folder, to go back to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_home: Option<String>,
    /// The home Claude ran with when tern last saw it, as the instance's
    /// `homePath`, `None` for its own. tern reads the folder in use from it
    /// until a server on this Mac sends its settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_in_use: Option<String>,
    /// The sign-ins tern kept before accounts had folders are gone. A list
    /// from then does not say so.
    #[serde(default)]
    pub old_sign_ins_removed: bool,
    /// The user has not been told yet why their accounts need signing in
    /// to again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tell_sign_in_again: bool,
}

/// What came of keeping the account a sign-in in a new folder named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    /// A new account, at the end of the list.
    New,
    /// An account the list kept as signed out, which keeps its name and
    /// place.
    SignedInAgain,
    /// An account already signed in elsewhere, so the new folder goes.
    AlreadyKept,
}

impl Accounts {
    pub fn get(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|account| account.id == id)
    }

    /// The account `id` as the switch log names it.
    pub fn name_of(&self, id: &str) -> String {
        self.get(id)
            .map_or_else(|| id.to_owned(), |account| account.name().to_owned())
    }

    /// The accounts Claude can be switched to, those signed in to a folder,
    /// in the user's order.
    pub fn switchable(&self) -> Vec<Account> {
        self.accounts
            .iter()
            .filter(|account| account.signed_in())
            .cloned()
            .collect()
    }

    /// Whether the user is to be told now why their accounts need signing in
    /// to again, once: after the old sign-ins went, when any account other
    /// than the default one has no folder yet. Call it once the default
    /// account is known, since until then it reads as signed out too.
    pub fn take_sign_in_again(&mut self) -> bool {
        std::mem::take(&mut self.tell_sign_in_again)
            && self.accounts.iter().any(|account| !account.signed_in())
    }

    /// Takes in the account the default home is signed in to now,
    /// `identity`, or `None` when it is signed out. That account is the
    /// default one: kept if it is new, or signed in again if the list kept
    /// it as signed out. An account the default home held before is signed
    /// out now. Returns whether anything changed.
    pub fn default_signed_in(&mut self, identity: Option<&Identity>) -> bool {
        let mut changed = false;
        for account in &mut self.accounts {
            if account.home == Home::Default
                && identity.is_none_or(|identity| identity.id != account.id)
            {
                account.home = Home::SignedOut;
                changed = true;
            }
        }
        let Some(identity) = identity else {
            return changed;
        };
        match self.accounts.iter_mut().find(|a| a.id == identity.id) {
            // Signed in to its own folder too, where it stays.
            Some(account) if matches!(account.home, Home::Profile { .. }) => {}
            Some(account) => {
                let before = account.clone();
                account.home = Home::Default;
                account.email.clone_from(&identity.email);
                account.organization.clone_from(&identity.organization);
                changed |= *account != before;
            }
            None => {
                self.accounts.push(Account::new(identity, Home::Default));
                changed = true;
            }
        }
        changed
    }

    /// Keeps `identity`, which a sign-in in tern's folder `folder` named.
    pub fn add_in_folder(&mut self, identity: &Identity, folder: &str) -> Added {
        let home = Home::Profile {
            folder: folder.to_owned(),
        };
        match self.accounts.iter_mut().find(|a| a.id == identity.id) {
            Some(account) if account.signed_in() => Added::AlreadyKept,
            Some(account) => {
                account.home = home;
                account.email.clone_from(&identity.email);
                account.organization.clone_from(&identity.organization);
                Added::SignedInAgain
            }
            None => {
                self.accounts.push(Account::new(identity, home));
                Added::New
            }
        }
    }

    /// Notes `plan` as account `id`'s, as the server reports it for the
    /// account in use. A plan tern kept that says more, such as Max 20x
    /// where the server says Max, stays. Returns whether it changed.
    pub fn note_plan(&mut self, id: &str, plan: Option<&str>) -> bool {
        let Some(plan) = plan.map(str::trim).filter(|plan| !plan.is_empty()) else {
            return false;
        };
        let Some(account) = self.accounts.iter_mut().find(|a| a.id == id) else {
            return false;
        };
        let says_more = account.plan.as_deref().is_some_and(|kept| {
            kept.to_ascii_lowercase()
                .contains(&plan.to_ascii_lowercase())
        });
        if says_more {
            return false;
        }
        account.plan = Some(plan.to_owned());
        true
    }

    /// Names the account `label`, or takes its name away when it is blank.
    pub fn rename(&mut self, id: &str, label: &str) {
        if let Some(account) = self.accounts.iter_mut().find(|a| a.id == id) {
            let label = label.trim();
            account.label = (!label.is_empty()).then(|| label.to_owned());
        }
    }

    /// Forgets account `id`.
    pub fn remove(&mut self, id: &str) {
        self.accounts.retain(|account| account.id != id);
    }

    /// Marks account `id` signed out, as when its folder no longer names it.
    pub fn signed_out(&mut self, id: &str) {
        if let Some(account) = self.accounts.iter_mut().find(|a| a.id == id) {
            account.home = Home::SignedOut;
        }
    }

    /// Notes `limits` as account `id`'s. Only the windows for every model
    /// count, since a window for some models stops only those. A reading
    /// older than the one kept is left out, and so is one with none of those
    /// windows, which measured nothing. A window the reading leaves out
    /// stays as it was read before while it still holds, with the time it
    /// was read. Returns whether anything changed.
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
        let mut windows: Vec<KnownWindow> = usage_limits::ordered(&limits.windows)
            .into_iter()
            .filter(|window| usage_limits::scope(window).is_none())
            .map(|window| {
                let mut window = KnownWindow::of(window);
                window.burn = checked.map(|checked| {
                    let same = before.and_then(|(limits, _)| {
                        let same = limits.windows.iter().find(|w| w.id == window.id)?;
                        Some((same, limits.window_read(same)?))
                    });
                    Burn::after(&window, checked, same)
                });
                window
            })
            .collect();
        if windows.is_empty() {
            return false;
        }
        if let (Some(checked), Some((before, _))) = (checked, before) {
            let left_out: Vec<KnownWindow> = before
                .windows
                .iter()
                .filter(|kept| windows.iter().all(|window| window.id != kept.id))
                .filter_map(|kept| {
                    let read = before.window_read(kept)?;
                    let kind = kept.window().kind;
                    still_holds(kind, kept.resets_at(), read, checked).then(|| KnownWindow {
                        checked_at: Some(read.to_string()),
                        ..kept.clone()
                    })
                })
                .collect();
            windows.extend(left_out);
            windows.sort_by_key(|window| usage_limits::kind_rank(window.window().kind));
        }
        let known = KnownLimits {
            checked_at: limits.checked_at.clone(),
            windows,
        };
        if account.limits.as_ref() == Some(&known) {
            return false;
        }
        account.limits = Some(known);
        true
    }

    /// Notes `fresh` as account `id`'s, and `comparison` for the comparison
    /// view. Returns the account to save when that changed it.
    pub fn record_reading(
        &mut self,
        id: &str,
        fresh: &[UsageLimits],
        comparison: Option<&UsageLimits>,
    ) -> Option<Account> {
        let mut changed = false;
        for limits in fresh {
            changed |= self.record(id, limits);
        }
        if let Some(comparison) = comparison {
            changed |= self.record_comparison(id, comparison);
        }
        changed.then(|| self.get(id).cloned()).flatten()
    }

    /// Keeps the readings of `current` that came in while a step worked on
    /// this copy of the list, which takes its place.
    pub fn keep_readings(&mut self, current: &Accounts) {
        for account in &mut self.accounts {
            if let Some(prior) = current.get(&account.id) {
                account.merge_limits(prior);
                account.merge_comparison(prior);
            }
        }
    }

    /// Saves a reading attributed to this account for the comparison view,
    /// with the windows it leaves out kept as [`Self::record`] keeps them.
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
        let mut windows = limits.windows.clone();
        let mut older = BTreeMap::new();
        for (kept, read) in account.comparison_limits.iter().flat_map(|saved| {
            let read = |window: &UsageWindow| {
                let own = saved.older.get(&window.id);
                own.unwrap_or(&saved.checked_at).parse::<Timestamp>().ok()
            };
            saved
                .windows
                .iter()
                .filter_map(move |window| Some((window, read(window)?)))
        }) {
            let resets_at = kept.resets_at.as_deref().and_then(|at| at.parse().ok());
            if limits.windows.iter().all(|window| window.id != kept.id)
                && still_holds(kept.kind, resets_at, read, checked_at)
            {
                windows.push(kept.clone());
                older.insert(kept.id.clone(), read.to_string());
            }
        }
        let known = ComparisonLimits {
            checked_at: limits.checked_at.clone(),
            windows,
            older,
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
        .any(|account| account.signed_in() && Some(account.id.as_str()) != active)
    {
        Offer::Switch
    } else {
        Offer::Add
    }
}

/// Why a step with the accounts failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountError {
    /// The account list could not be saved. Reload it before retrying.
    SaveInterrupted,
    /// No folder is signed in to the account: sign in to it again.
    NeedsSignIn,
    AlreadyActive,
    Unknown,
    /// The account a new folder signed in to is already kept, so the
    /// folder was removed.
    AlreadyKept,
    /// The account Claude runs with now cannot be removed.
    InUse,
    /// A turn that began before a switch still runs on the account.
    StillRunning,
    /// The default account lives in the Claude instance's own home, which
    /// tern does not remove; signing out of it is Claude Code's.
    DefaultHome,
    /// No server on this Mac takes the switch.
    NoServer,
    /// `claude auth logout` did not sign the folder out, in its words, so
    /// the folder stays.
    LogoutFailed(String),
    /// A file or folder refused, as it explains it.
    Failed(String),
}

impl From<std::io::Error> for AccountError {
    fn from(error: std::io::Error) -> Self {
        AccountError::Failed(error.to_string())
    }
}

/// Where switching to `target`, with `active` in use, runs Claude: the home
/// the account is signed in to.
pub fn switch_home(
    accounts: &Accounts,
    active: Option<&str>,
    target: &str,
) -> Result<Home, AccountError> {
    let account = accounts.get(target).ok_or(AccountError::Unknown)?;
    if active == Some(target) {
        return Err(AccountError::AlreadyActive);
    }
    match &account.home {
        Home::SignedOut => Err(AccountError::NeedsSignIn),
        home => Ok(home.clone()),
    }
}

/// Whether account `id` can be removed with `active` in use: not the one in
/// use, and not the default one, whose home is Claude Code's own.
pub fn removable(accounts: &Accounts, active: Option<&str>, id: &str) -> Result<(), AccountError> {
    let account = accounts.get(id).ok_or(AccountError::Unknown)?;
    if active == Some(id) {
        return Err(AccountError::InUse);
    }
    if account.home == Home::Default {
        return Err(AccountError::DefaultHome);
    }
    Ok(())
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

    /// Whether a switch, or an account's limit resetting, resumes a stopped
    /// run of `thread`. Not a workflow step's: the limit paused its
    /// workflow, and it goes on when a person resumes that.
    pub fn resumed_after_switch(thread: &ThreadShell) -> bool {
        thread.lineage.workflow_step != Some(true)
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
            home: Home::Default,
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
                        checked_at: None,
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

    fn me(id: &str) -> Identity {
        identity(&json!({ "oauthAccount": { "accountUuid": id, "emailAddress": format!("{id}@example.com") } }).to_string()).unwrap()
    }

    fn homes(accounts: &Accounts) -> Vec<(&str, &Home)> {
        accounts
            .accounts
            .iter()
            .map(|account| (account.id.as_str(), &account.home))
            .collect()
    }

    fn profile(folder: &str) -> Home {
        Home::Profile {
            folder: folder.to_owned(),
        }
    }

    #[test]
    fn the_identity_names_the_account_not_a_credential() {
        let config = r#"{"numStartups": 3, "oauthAccount": {"accountUuid": "a-1", "emailAddress": "me@example.com", "organizationUuid": "o-1", "organizationName": "Me"}}"#;
        let me = identity(config).unwrap();
        assert_eq!(me.id, "a-1/o-1");
        assert_eq!(me.email.as_deref(), Some("me@example.com"));
        assert_eq!(me.organization.as_deref(), Some("Me"));
        assert_eq!(identity(r#"{"numStartups": 3}"#), None);
    }

    #[test]
    fn the_default_account_follows_the_default_home() {
        let mut accounts = Accounts::default();
        assert!(!accounts.default_signed_in(None));
        // The first look keeps the account the default home holds.
        assert!(accounts.default_signed_in(Some(&me("a"))));
        assert!(!accounts.default_signed_in(Some(&me("a"))), "nothing new");
        assert_eq!(homes(&accounts), [("a", &Home::Default)]);
        accounts.rename("a", "Work");
        // Signing in there to another account changes the default account:
        // the one it held before stays, with its name, needing a sign-in.
        assert!(accounts.default_signed_in(Some(&me("b"))));
        assert_eq!(
            homes(&accounts),
            [("a", &Home::SignedOut), ("b", &Home::Default)]
        );
        assert_eq!(accounts.get("a").unwrap().name(), "Work");
        // Signing in there to it again brings it back in its place.
        assert!(accounts.default_signed_in(Some(&me("a"))));
        assert_eq!(
            homes(&accounts),
            [("a", &Home::Default), ("b", &Home::SignedOut)]
        );
        // Signing out of the default home leaves no default account.
        assert!(accounts.default_signed_in(None));
        assert_eq!(
            homes(&accounts),
            [("a", &Home::SignedOut), ("b", &Home::SignedOut)]
        );
        // An account with a folder of its own keeps it, even when the
        // default home signs in to it too.
        accounts.add_in_folder(&me("b"), "p1");
        assert!(!accounts.default_signed_in(Some(&me("b"))));
        assert_eq!(accounts.get("b").unwrap().home, profile("p1"));
    }

    #[test]
    fn a_new_folder_adds_an_account_or_signs_one_in_again() {
        let mut accounts = Accounts::default();
        accounts.default_signed_in(Some(&me("a")));
        assert_eq!(accounts.add_in_folder(&me("b"), "p1"), Added::New);
        // Kept already, in the default home or a folder: the new folder goes.
        assert_eq!(accounts.add_in_folder(&me("a"), "p2"), Added::AlreadyKept);
        assert_eq!(accounts.add_in_folder(&me("b"), "p3"), Added::AlreadyKept);
        assert_eq!(
            homes(&accounts),
            [("a", &Home::Default), ("b", &profile("p1"))]
        );
        // An account kept as signed out keeps its name and place.
        accounts.rename("b", "Studio");
        accounts.signed_out("b");
        accounts.add_in_folder(&me("c"), "p4");
        let again = Identity {
            email: Some("new@example.com".to_owned()),
            ..me("b")
        };
        assert_eq!(accounts.add_in_folder(&again, "p5"), Added::SignedInAgain);
        let b = accounts.get("b").unwrap();
        assert_eq!(
            (b.name(), b.email.as_deref(), &b.home),
            ("Studio", Some("new@example.com"), &profile("p5"))
        );
        assert_eq!(accounts.accounts[1].id, "b");
    }

    #[test]
    fn only_accounts_signed_in_to_a_folder_can_be_switched_to() {
        let mut accounts = Accounts::default();
        accounts.default_signed_in(Some(&me("a")));
        accounts.add_in_folder(&me("b"), "p1");
        accounts.add_in_folder(&me("c"), "p2");
        accounts.signed_out("c");
        let ids: Vec<String> = accounts.switchable().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(switch_home(&accounts, Some("a"), "b"), Ok(profile("p1")));
        assert_eq!(switch_home(&accounts, Some("b"), "a"), Ok(Home::Default));
        assert_eq!(
            switch_home(&accounts, Some("a"), "a"),
            Err(AccountError::AlreadyActive)
        );
        assert_eq!(
            switch_home(&accounts, Some("a"), "c"),
            Err(AccountError::NeedsSignIn)
        );
        assert_eq!(
            switch_home(&accounts, Some("a"), "nobody"),
            Err(AccountError::Unknown)
        );
        // Only another account signed in somewhere is offered.
        assert_eq!(offer(true, &accounts, Some("a")), Offer::Switch);
        accounts.signed_out("b");
        assert_eq!(offer(true, &accounts, Some("a")), Offer::Add);
    }

    #[test]
    fn neither_the_account_in_use_nor_the_default_one_is_removed() {
        let mut accounts = Accounts::default();
        accounts.default_signed_in(Some(&me("a")));
        accounts.add_in_folder(&me("b"), "p1");
        accounts.add_in_folder(&me("c"), "p2");
        accounts.signed_out("c");
        assert_eq!(
            removable(&accounts, Some("b"), "a"),
            Err(AccountError::DefaultHome)
        );
        assert_eq!(
            removable(&accounts, Some("b"), "b"),
            Err(AccountError::InUse)
        );
        assert_eq!(removable(&accounts, Some("a"), "b"), Ok(()));
        assert_eq!(removable(&accounts, Some("a"), "c"), Ok(()));
        accounts.remove("b");
        assert_eq!(homes(&accounts).len(), 2);
    }

    #[test]
    fn a_list_kept_before_folders_reads_as_signed_out() {
        let old = json!({ "accounts": [
            { "id": "a", "email": "a@example.com", "oauthAccount": { "accountUuid": "a" } },
        ], "declined": "x" });
        let accounts: Accounts = serde_json::from_value(old).unwrap();
        assert_eq!(homes(&accounts), [("a", &Home::SignedOut)]);
        // Written again, it has no credential's or old field's trace.
        let written = serde_json::to_value(&accounts).unwrap();
        assert_eq!(
            written["accounts"][0]["home"],
            json!({ "kind": "signedOut" })
        );
        assert!(written["accounts"][0].get("oauthAccount").is_none());
        assert!(written.get("declined").is_none());
    }

    #[test]
    fn renaming_shows_the_name_and_masks_the_email() {
        let mut accounts = Accounts::default();
        accounts.default_signed_in(Some(&me("a")));
        accounts.rename("a", "  Work ");
        let kept = accounts.get("a").unwrap();
        assert_eq!(kept.name(), "Work");
        assert_eq!(kept.email_name(), None);
        accounts.rename("a", " ");
        let kept = accounts.get("a").unwrap();
        assert_eq!(kept.name(), "a@example.com");
        assert_eq!(kept.shown_name().email(), Some("a@example.com"));
    }

    #[test]
    fn an_account_with_no_email_is_named_by_its_organization() {
        let mut accounts = Accounts::default();
        accounts.default_signed_in(Some(&Identity {
            id: "a".to_owned(),
            email: None,
            organization: Some("Example Inc".to_owned()),
        }));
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
    fn the_plan_comes_from_the_server_and_weighs_the_room() {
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
        let mut accounts = Accounts {
            accounts: vec![max],
            ..Accounts::default()
        };
        assert!(!accounts.note_plan("a", None));
        assert!(!accounts.note_plan("a", Some(" ")));
        assert!(accounts.note_plan("a", Some("ultra")));
        assert_eq!(accounts.get("a").unwrap().plan.as_deref(), Some("ultra"));
        // A tier kept from before says more than the server's "max".
        accounts.accounts[0].plan = Some("default_claude_max_20x".to_owned());
        assert!(!accounts.note_plan("a", Some("max")));
        assert!(accounts.note_plan("a", Some("pro")));
        assert_eq!(accounts.get("a").unwrap().plan.as_deref(), Some("pro"));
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
    fn a_window_a_reading_leaves_out_keeps_its_own_time_while_it_holds() {
        let mut accounts = Accounts {
            accounts: vec![account("a", &[])],
            ..Accounts::default()
        };
        let of = |kind, id: &str, used, resets| UsageWindow {
            kind,
            ..window(id, used, resets, None)
        };
        let session = |used, resets| of(WindowKind::Session, "five_hour", used, resets);
        let weekly = |used, resets| of(WindowKind::Weekly, "seven_day", used, resets);
        let reading = |checked: &str, windows: Vec<UsageWindow>| UsageLimits {
            checked_at: checked.to_owned(),
            windows,
            ..UsageLimits::default()
        };
        let mut read = |checked: &str, windows: Vec<UsageWindow>| {
            let limits = reading(checked, windows);
            let changed = accounts.record("a", &limits);
            assert_eq!(accounts.record_comparison("a", &limits), changed);
            let account = accounts.get("a").unwrap();
            let known = account.limits.clone().unwrap();
            let compared = account.comparison_limits.as_ref().unwrap();
            assert_eq!(known.oldest_read(), compared.oldest_read());
            assert_eq!(known.windows.len(), compared.windows.len());
            let windows: Vec<_> = known
                .windows
                .iter()
                .map(|w| (w.id.clone(), w.used_percent, w.checked_at.clone()))
                .collect();
            (changed, known.oldest_read().to_owned(), windows)
        };
        let first = "2026-12-01T10:00:00Z";
        let spend = of(WindowKind::Monthly, "monthly_spend", 5., None);
        read(
            first,
            vec![
                session(10., Some("2026-12-01T13:00:00Z")),
                weekly(40., None),
                spend,
            ],
        );

        // Nothing was measured, so nothing looks newer.
        let (changed, oldest, windows) = read("2026-12-01T10:30:00Z", Vec::new());
        assert!(!changed && oldest == first && windows.len() == 3);

        // The weekly one stays as it was read; spend turned off goes.
        let second = "2026-12-01T11:00:00Z";
        let (_, oldest, windows) = read(second, vec![session(20., Some("2026-12-01T13:00:00Z"))]);
        assert_eq!(oldest, first);
        assert_eq!(
            windows,
            [
                ("five_hour".to_owned(), 20., None),
                ("seven_day".to_owned(), 40., Some(first.to_owned())),
            ]
        );

        // Left out twice, it keeps its first time. The session reset since.
        let (_, _, windows) = read("2026-12-01T14:00:00Z", vec![weekly(41., None)]);
        assert_eq!(windows, [("seven_day".to_owned(), 41., None)]);
        read("2026-12-01T14:10:00Z", vec![session(1., None)]);
        let (_, oldest, windows) = read("2026-12-01T14:20:00Z", vec![session(2., None)]);
        assert_eq!(oldest, "2026-12-01T14:00:00Z");
        assert_eq!(windows[1].1, 41.);

        // With no reset time, it holds for as long as the window lasts.
        let (_, _, windows) = read("2026-12-08T14:30:00Z", vec![session(3., None)]);
        assert_eq!(windows, [("five_hour".to_owned(), 3., None)]);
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
    fn a_switch_leaves_a_workflow_steps_run_to_its_workflow() {
        let mut step = thread("t1", Some("r1"), true);
        assert!(LimitedRuns::resumed_after_switch(&step));
        step.lineage.workflow_step = Some(true);
        assert!(!LimitedRuns::resumed_after_switch(&step));
        // Its notice still offers a switch by hand.
        assert_eq!(LimitedRuns::stopped_run(&step), Some(&RunId("r1".into())));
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
