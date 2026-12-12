//! The limits tab's pools, as upstream's `collectLimitAccounts` and
//! `collectLimitPools` (`packages/shared/src/usageLimits.ts`): every account
//! of a provider pooled into one bar per window, each account a segment of
//! it, with how much of the pool is left, whether it is spent faster than
//! the window passes, and what each reset gives back.
//!
//! The app gives the accounts: the saved Claude accounts with their last
//! readings and the agent instances of the server, as Settings' comparison
//! lists them. Upstream's hubs (`usageLimitSources`) and Cursor's windows
//! are left out, as tern's server reads neither.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use jiff::Timestamp;
use tern_protocol::usage::{PROVIDER_CLAUDE, PROVIDER_CODEX};
use tern_protocol::usage_limits::{ExternalUsage, ResetCredits, UsageWindow, WindowKind};

use crate::providers;

/// One account's limits, as the pools take it.
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    /// Tells the account apart from the others given, such as its
    /// instance's id.
    pub key: String,
    /// The provider it is an account of, as the usage answer names it
    /// (`claude`, `codex`, `antigravity`), which the picker hides by.
    pub provider: String,
    /// Its name: the email, or the name the user gave it.
    pub name: String,
    pub email: Option<String>,
    /// Its plan as the provider names it, such as "Claude Max".
    pub plan: Option<String>,
    /// How much its plan holds against the provider's smallest plan, in
    /// the windows plans differ in, when tern knows it.
    pub capacity: Option<f64>,
    /// Where it is signed in, such as the server's name.
    pub signed_in: Vec<String>,
    /// The agent instance that redeems its reset credits, when it has one
    /// on the server.
    pub redeem: Option<String>,
    /// Whether its windows are the last ones kept rather than a fresh read.
    pub cached: bool,
    pub checked_at: Option<Timestamp>,
    /// Its windows, each label already in the user's language.
    pub windows: Vec<UsageWindow>,
    pub reset_credits: Option<ResetCredits>,
    /// The provider's own page of its usage, for a signed-in account.
    pub external_usage: Option<ExternalUsage>,
    /// Why the provider reads no limits, when it says.
    pub message: Option<String>,
}

impl Account {
    /// Its key across the accounts given: the provider and the email, so
    /// one account signed in twice is counted once.
    fn identity(&self) -> String {
        match self
            .email
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            Some(email) => format!("{}:{}", self.provider, email.to_lowercase()),
            None => format!("{}#{}", self.provider, self.key),
        }
    }

    /// The banked resets it can redeem now.
    pub fn credits(&self) -> u64 {
        self.reset_credits
            .as_ref()
            .map_or(0, |credits| credits.available_count)
    }

    fn sort_name(&self) -> String {
        self.name.to_lowercase()
    }
}

/// The accounts given, with one signed in more than once counted once, as
/// upstream's `collectLimitAccounts` merges them: the fresher reading wins,
/// the plan and the reset credits come from the freshest that has them, and
/// it is signed in everywhere either is.
pub fn merge(accounts: Vec<Account>) -> Vec<Account> {
    let mut merged: Vec<Account> = Vec::new();
    let mut at: BTreeMap<String, usize> = BTreeMap::new();
    for next in accounts {
        let identity = next.identity();
        let Some(&index) = at.get(&identity) else {
            at.insert(identity, merged.len());
            merged.push(next);
            continue;
        };
        let previous = &mut merged[index];
        let fresher = next.checked_at > previous.checked_at;
        for place in &next.signed_in {
            if !previous.signed_in.contains(place) {
                previous.signed_in.push(place.clone());
            }
        }
        if next.plan.is_some() && (fresher || previous.plan.is_none()) {
            previous.plan = next.plan.clone();
            previous.capacity = next.capacity;
        }
        if next.reset_credits.is_some() && (fresher || previous.reset_credits.is_none()) {
            previous.reset_credits = next.reset_credits.clone();
            previous.redeem = next.redeem.clone();
        }
        if previous.redeem.is_none() {
            previous.redeem = next.redeem.clone();
        }
        if fresher {
            previous.windows = next.windows;
            previous.checked_at = next.checked_at;
            previous.cached = next.cached;
        }
    }
    merged
}

/// A provider's own usage page and the accounts it is for, as upstream's
/// `collectExternalUsageLinks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub label: String,
    pub url: String,
    /// The accounts' names, each once.
    pub accounts: Vec<String>,
    /// Why the provider reads no limits here, when it says.
    pub message: Option<String>,
}

/// The usage pages the accounts point to, one per page, in the order first
/// named.
pub fn links(accounts: &[Account]) -> Vec<Link> {
    let mut links: Vec<Link> = Vec::new();
    for account in accounts {
        let Some(external) = &account.external_usage else {
            continue;
        };
        let at = match links.iter().position(|link| link.url == external.url) {
            Some(at) => at,
            None => {
                links.push(Link {
                    label: external.label.clone(),
                    url: external.url.clone(),
                    accounts: Vec::new(),
                    message: None,
                });
                links.len() - 1
            }
        };
        let link = &mut links[at];
        if !link.accounts.contains(&account.name) {
            link.accounts.push(account.name.clone());
        }
        if account.message.is_some() {
            link.message = account.message.clone();
        }
    }
    links
}

/// ChatGPT's usage page, which the page names with ChatGPT's own words.
pub const CHATGPT_USAGE_URL: &str = "https://chatgpt.com/#settings/Usage";

/// A reset credit being redeemed from the page, or what redeeming it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetStatus {
    /// The agent instance that redeems it.
    pub instance: String,
    /// What the server answered, or none while it has not.
    pub outcome: Option<String>,
}

/// Whether the account is spent faster, as fast, or slower than its window
/// passes, upstream's `LimitPace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    Ahead,
    On,
    Under,
}

/// An account's part of a pool's window.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    /// Its account, by place in [`Pool::accounts`].
    pub account: usize,
    /// The window as the pool counts it: a session the account cannot use
    /// because its week is spent counts as used up until the week resets.
    pub window: UsageWindow,
    /// How much of the account's window its next reset gives back.
    pub refill_percent: f64,
}

/// When a member's window resets and how much of the pool it gives back.
#[derive(Debug, Clone, PartialEq)]
pub struct Reset {
    /// The member, by place in [`PoolWindow::members`].
    pub member: usize,
    pub at: Timestamp,
    pub restores_percent: u32,
}

/// One window of a provider, every account's together.
#[derive(Debug, Clone, PartialEq)]
pub struct PoolWindow {
    pub id: String,
    pub kind: WindowKind,
    pub label: String,
    pub members: Vec<Member>,
    /// A segment per account of the pool, in its order: the member, or none
    /// for an account without this window.
    pub columns: Vec<Option<usize>>,
    pub remaining_percent: u32,
    pub used_percent: u32,
    pub pace: Option<Pace>,
    pub pace_remaining_percent: Option<u32>,
    /// Every member's next reset, soonest first.
    pub resets: Vec<Reset>,
}

impl PoolWindow {
    /// The next reset that gives some of the pool back.
    pub fn next_refill(&self, now: Timestamp) -> Option<&Reset> {
        self.resets
            .iter()
            .find(|reset| reset.at > now && reset.restores_percent > 0)
    }

    /// The reset of the member in `column`, if it has one.
    pub fn reset_of(&self, member: usize) -> Option<&Reset> {
        self.resets.iter().find(|reset| reset.member == member)
    }
}

/// A provider's accounts and its windows, pooled.
#[derive(Debug, Clone, PartialEq)]
pub struct Pool {
    pub provider: String,
    /// Its accounts, the one whose shortest window resets first first.
    pub accounts: Vec<Account>,
    pub windows: Vec<PoolWindow>,
}

fn kind_order(kind: WindowKind) -> u8 {
    match kind {
        WindowKind::Session => 0,
        WindowKind::Weekly => 1,
        WindowKind::Monthly => 2,
        WindowKind::Other => 3,
    }
}

/// The accounts that report windows, pooled by provider in the page's order
/// of providers, as upstream's `collectLimitPools`.
pub fn pools(accounts: &[Account], now: Timestamp) -> Vec<Pool> {
    let mut by_provider: BTreeMap<&str, Vec<&Account>> = BTreeMap::new();
    for account in accounts.iter().filter(|a| !a.windows.is_empty()) {
        by_provider
            .entry(&account.provider)
            .or_default()
            .push(account);
    }
    let order = providers::ordered(by_provider.keys().copied());
    order
        .into_iter()
        .filter_map(|provider| {
            let members = by_provider.remove(provider.as_str())?;
            let first_kind = members
                .iter()
                .flat_map(|account| &account.windows)
                .min_by_key(|window| kind_order(window.kind))?;
            let first_key = pool_key(&provider, first_kind);
            let order_reset = |account: &Account| {
                account
                    .windows
                    .iter()
                    .find(|window| pool_key(&provider, window) == first_key)
                    .and_then(|window| reset_at(&member(account, 0, window, now).window))
            };
            let mut sorted: Vec<Account> = members.into_iter().cloned().collect();
            sorted.sort_by(|left, right| {
                // An account without a reset time goes after those with one.
                match (order_reset(left), order_reset(right)) {
                    (Some(l), Some(r)) => l.cmp(&r),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => Ordering::Equal,
                }
                .then_with(|| left.sort_name().cmp(&right.sort_name()))
                .then_with(|| left.key.cmp(&right.key))
            });
            let windows = pool_windows(&provider, &sorted, now);
            Some(Pool {
                provider,
                accounts: sorted,
                windows,
            })
        })
        .collect()
}

/// Codex numbers its windows by slot, so they pool by kind; another
/// provider's ids each name an allowance of their own.
fn pool_key(provider: &str, window: &UsageWindow) -> String {
    if provider == PROVIDER_CODEX {
        format!("{:?}", window.kind)
    } else {
        format!("{:?}:{}", window.kind, window.id)
    }
}

/// How much Codex's plans hold against Plus, in the session and the week,
/// by the plan the server names.
pub fn codex_capacity(plan: &str) -> Option<f64> {
    match plan {
        "ChatGPT Plus Subscription" => Some(1.),
        "ChatGPT Pro 100 Subscription" => Some(5.),
        "ChatGPT Pro 200 Subscription" => Some(20.),
        _ => None,
    }
}

/// How much `account`'s plan weighs in a window of `kind`: Codex's plans
/// differ in the session and the week, Claude's only in the session, as
/// its plans are published.
fn weight_of(account: &Account, kind: WindowKind) -> Option<f64> {
    let differs = match account.provider.as_str() {
        PROVIDER_CODEX => matches!(kind, WindowKind::Session | WindowKind::Weekly),
        PROVIDER_CLAUDE => kind == WindowKind::Session,
        _ => false,
    };
    account.capacity.filter(|_| differs)
}

/// `reported` as the pool counts it, upstream's `poolMember`: while the
/// account's week is spent, its session cannot be used either, so it counts
/// as used up, and it comes back when the week resets, or when the session
/// does if that is later.
fn member(account: &Account, index: usize, reported: &UsageWindow, now: Timestamp) -> Member {
    let spent_week = (reported.kind == WindowKind::Session)
        .then(|| {
            account.windows.iter().find(|window| {
                window.used_percent >= 100.
                    && match account.provider.as_str() {
                        PROVIDER_CLAUDE => window.id == "seven_day",
                        PROVIDER_CODEX => window.kind == WindowKind::Weekly,
                        _ => false,
                    }
            })
        })
        .flatten();
    let Some(week) = spent_week else {
        return Member {
            account: index,
            window: reported.clone(),
            refill_percent: reported.used_percent,
        };
    };
    let cutoff = account.checked_at.map_or(now, |checked| checked.max(now));
    let mut resets_at = None;
    let mut refill_percent = 0.;
    // A clock that is stale or missing cannot say when the session can be
    // used again.
    if let (Some(week_reset), Some(session_reset)) = (reset_at(week), reset_at(reported))
        && week_reset > cutoff
        && session_reset > cutoff
    {
        if session_reset <= week_reset {
            resets_at = week.resets_at.clone();
            refill_percent = 100.;
        } else if reported.used_percent >= 100. {
            resets_at = reported.resets_at.clone();
            refill_percent = 100.;
        } else {
            resets_at = week.resets_at.clone();
            refill_percent = 100. - reported.used_percent.clamp(0., 100.);
        }
    }
    Member {
        account: index,
        // Being held back is not spending, so it has no pace.
        window: UsageWindow {
            used_percent: 100.,
            resets_at,
            window_duration_mins: None,
            ..reported.clone()
        },
        refill_percent,
    }
}

/// Neumaier's compensated sum, so the order of the values cannot change
/// the rounded result.
fn compensated_sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let (mut sum, mut correction) = (0., 0.);
    for value in values {
        let next = sum + value;
        correction += if f64::abs(sum) >= f64::abs(value) {
            sum - next + value
        } else {
            value - next + sum
        };
        sum = next;
    }
    sum + correction
}

fn pool_windows(provider: &str, accounts: &[Account], now: Timestamp) -> Vec<PoolWindow> {
    let mut by_key: Vec<(String, Vec<Member>)> = Vec::new();
    for (index, account) in accounts.iter().enumerate() {
        for reported in &account.windows {
            let member = member(account, index, reported, now);
            let pooled = pool_key(provider, &member.window);
            // An account with two windows under one key keeps the second
            // apart, by its own id.
            let taken = by_key
                .iter()
                .any(|(key, members)| *key == pooled && members.iter().any(|m| m.account == index));
            let key = if taken {
                format!("{:?}:{}", member.window.kind, member.window.id)
            } else {
                pooled
            };
            match by_key.iter_mut().find(|(k, _)| *k == key) {
                Some((_, members)) => members.push(member),
                None => by_key.push((key, vec![member])),
            }
        }
    }
    let mut pools: Vec<PoolWindow> = by_key
        .into_iter()
        .map(|(key, members)| {
            let first = &members[0].window;
            let id = if provider == PROVIDER_CODEX {
                key
            } else {
                first.id.clone()
            };
            // One plan tern does not know makes the plans incomparable, so
            // each account then counts once.
            let capacities: Option<Vec<f64>> = members
                .iter()
                .map(|m| weight_of(&accounts[m.account], first.kind))
                .collect();
            let weights = capacities.unwrap_or_else(|| vec![1.; members.len()]);
            let total_weight: f64 = weights.iter().sum();
            let mut weighted: Vec<f64> = members
                .iter()
                .zip(&weights)
                .map(|(m, w)| m.window.used_percent * w)
                .collect();
            weighted.sort_by(f64::total_cmp);
            let used = compensated_sum(weighted) / total_weight;
            // Pace is judged only on windows with a clock; the others add
            // spending without time passing.
            let timed: Vec<(f64, f64, f64)> = members
                .iter()
                .zip(&weights)
                .filter_map(|(m, w)| {
                    Some((m.window.used_percent, elapsed_share(&m.window, now)?, *w))
                })
                .collect();
            let timed_weight: f64 = timed.iter().map(|t| t.2).sum();
            let (pace, pace_remaining) = if timed.is_empty() {
                (None, None)
            } else {
                let used = timed.iter().map(|t| t.0 * t.2).sum::<f64>() / timed_weight;
                let elapsed = timed.iter().map(|t| t.1 * t.2).sum::<f64>() / timed_weight;
                (
                    Some(pace_of_shares(used, elapsed)),
                    Some(((1. - elapsed) * 100.).round() as u32),
                )
            };
            let mut resets: Vec<Reset> = members
                .iter()
                .zip(&weights)
                .enumerate()
                .filter_map(|(index, (m, w))| {
                    Some(Reset {
                        member: index,
                        at: reset_at(&m.window)?,
                        restores_percent: (m.refill_percent * w / total_weight).round() as u32,
                    })
                })
                .collect();
            resets.sort_by_key(|reset| reset.at);
            let columns = (0..accounts.len())
                .map(|account| members.iter().position(|m| m.account == account))
                .collect();
            PoolWindow {
                id,
                kind: first.kind,
                label: first.label.clone(),
                columns,
                used_percent: used.round().clamp(0., 100.) as u32,
                remaining_percent: (100. - used).round().clamp(0., 100.) as u32,
                pace,
                pace_remaining_percent: pace_remaining,
                resets,
                members,
            }
        })
        .collect();
    pools.sort_by_key(|pool| kind_order(pool.kind));
    pools
}

/// How much of `window` is left, a whole percent.
pub fn remaining_percent(window: &UsageWindow) -> u32 {
    (100. - window.used_percent.clamp(0., 100.)).round() as u32
}

pub fn reset_at(window: &UsageWindow) -> Option<Timestamp> {
    window.resets_at.as_deref()?.parse().ok()
}

/// How much of `window`'s time has passed, from 0 to 1, when it has a
/// length and a reset time.
pub fn elapsed_share(window: &UsageWindow, now: Timestamp) -> Option<f64> {
    let resets = reset_at(window)?;
    let length = window.window_duration_mins? as f64 * 60_000.;
    if length <= 0. {
        return None;
    }
    let left = resets.as_millisecond() as f64 - now.as_millisecond() as f64;
    Some(((length - left) / length).clamp(0., 1.))
}

/// Where even spending would leave `window` now, as a percent left: the
/// bars show what is left, so even pace follows the time left.
pub fn pace_remaining_percent(window: &UsageWindow, now: Timestamp) -> Option<u32> {
    elapsed_share(window, now).map(|elapsed| ((1. - elapsed) * 100.).round() as u32)
}

fn pace_of_shares(used_percent: f64, elapsed: f64) -> Pace {
    let gap = used_percent - elapsed * 100.;
    if gap > 5. {
        Pace::Ahead
    } else if gap < -5. {
        Pace::Under
    } else {
        Pace::On
    }
}

/// How long until `window` resets, upstream's `resetCountdown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Countdown {
    Now,
    /// In under a minute.
    Momentarily,
    In {
        millis: i64,
    },
}

pub fn countdown(window: &UsageWindow, now: Timestamp) -> Option<Countdown> {
    let left = reset_at(window)?.as_millisecond() - now.as_millisecond();
    Some(if left <= 0 {
        Countdown::Now
    } else if left < 60_000 {
        Countdown::Momentarily
    } else {
        Countdown::In { millis: left }
    })
}

/// A banked reset the user can redeem, upstream's `ResetCreditChoice`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The credit to redeem: none for the next one banked.
    pub credit_id: Option<String>,
    /// What it resets, when the provider has several kinds.
    pub label: Option<String>,
    pub description: Option<String>,
    pub available: u64,
    pub expires_at: Option<Timestamp>,
}

/// The resets `credits` offers, one per kind when the provider has several.
pub fn choices(credits: &ResetCredits) -> Vec<Choice> {
    let expires = |at: Option<&String>| at.and_then(|at| at.parse().ok());
    match &credits.options {
        Some(options) if !options.is_empty() => options
            .iter()
            .map(|option| Choice {
                credit_id: Some(option.credit_id.clone()),
                label: Some(option.label.clone()),
                description: Some(option.description.clone()),
                available: option.available_count,
                expires_at: expires(option.expires_at.as_ref()),
            })
            .collect(),
        _ => vec![Choice {
            credit_id: None,
            label: None,
            description: None,
            available: credits.available_count,
            expires_at: expires(credits.next_expires_at.as_ref()),
        }],
    }
}

#[cfg(test)]
mod tests;
