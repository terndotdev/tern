//! Checking the limits of the Claude accounts tern keeps but the CLI is not
//! signed in to, when the user presses refresh on Claude Code's card.
//!
//! The account in use comes from the server's probe, as before. Each other
//! account is read with the access token tern kept for it, from Anthropic's
//! OAuth usage endpoint, the one the CLI's `/usage` reads. tern never
//! refreshes a token here: refreshing rotates the refresh token on
//! Anthropic's side before tern can save the new one, so a crash or a failed
//! write in between would lose the account. An account whose token has
//! expired says so and is checked again once the CLI signs in to it, which
//! refreshes the token itself. The design is in `docs/accounts.md`
//! ("Checking the other accounts").

use std::collections::{HashMap, HashSet};

use jiff::{SignedDuration, Timestamp};
use serde_json::{Map, Value};
use tern_protocol::usage_limits::{UsageLimits, UsageWindow, WindowKind};

use crate::claude_accounts::{Account, Accounts};

/// Anthropic's OAuth usage endpoint, the one the CLI's `/usage` reads. A
/// token tern keeps goes nowhere else.
pub const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

/// The beta header the OAuth endpoints ask for, as the CLI sends it.
pub const OAUTH_BETA: &str = "oauth-2025-04-20";

/// How long before a token's expiry tern stops using it, so a token does not
/// expire on the way.
pub const EXPIRY_MARGIN: SignedDuration = SignedDuration::from_secs(60);

/// How long one check may take before it counts as offline.
pub const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Why an account's limits could not be checked. None of them carries the
/// server's words or the token, so nothing secret reaches the screen or a
/// log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckFailure {
    /// The token tern kept has expired. Signing the CLI in to the account
    /// refreshes it, so the next check after a switch to it works.
    Expired,
    /// Anthropic refused the token: the account was signed out, so it
    /// needs signing in again.
    SignedOut,
    /// tern keeps no sign-in for the account, or one with no token.
    Missing,
    /// tern's store refused to give the sign-in.
    Unreadable,
    /// Anthropic could not be reached.
    Offline,
    /// Anthropic asked tern to slow down.
    RateLimited,
    /// Anthropic answered with something tern cannot read.
    Unavailable,
}

/// The accounts a refresh checks: every account tern keeps, in the user's
/// order, but the one the CLI is signed in to. The CLI rotates that one's
/// tokens, so tern's copy may be stale, and the server reads it anyway.
pub fn targets(accounts: &Accounts, signed_in: Option<&str>) -> Vec<String> {
    accounts
        .accounts
        .iter()
        .filter(|account| Some(account.id.as_str()) != signed_in)
        .map(|account| account.id.clone())
        .collect()
}

/// The access token of `sign_in`, the account's part of the CLI's
/// credential as tern kept it, if it is still good at `now`.
pub fn token(sign_in: &Map<String, Value>, now: Timestamp) -> Result<&str, CheckFailure> {
    let oauth = sign_in.get("claudeAiOauth").ok_or(CheckFailure::Missing)?;
    let token = oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or(CheckFailure::Missing)?;
    // The CLI keeps the expiry in milliseconds since the epoch.
    if let Some(expires) = oauth.get("expiresAt").and_then(Value::as_i64) {
        let expired = Timestamp::from_millisecond(expires)
            .map_or(true, |expires| expires <= now + EXPIRY_MARGIN);
        if expired {
            return Err(CheckFailure::Expired);
        }
    }
    Ok(token)
}

/// What an HTTP status other than success says.
pub fn failure_of_status(status: u16) -> CheckFailure {
    match status {
        401 | 403 => CheckFailure::SignedOut,
        429 => CheckFailure::RateLimited,
        _ => CheckFailure::Unavailable,
    }
}

/// The limits the usage endpoint's `body` holds, read at `checked_at`, as
/// the server's probe reports them: `five_hour` and `seven_day` as the
/// session and weekly windows, with use from 0 to 100, and the windows for
/// some models after them. `None` when it holds no window tern can read.
pub fn limits(body: &str, checked_at: Timestamp) -> Option<UsageLimits> {
    let Ok(Value::Object(body)) = serde_json::from_str::<Value>(body) else {
        return None;
    };
    let mut windows = Vec::new();
    for (id, kind, label, mins) in [
        ("five_hour", WindowKind::Session, "Session", 5 * 60),
        ("seven_day", WindowKind::Weekly, "Weekly", 7 * 24 * 60),
    ] {
        let Some(window) = body.get(id) else {
            continue;
        };
        let Some(used) = window.get("utilization").and_then(Value::as_f64) else {
            continue;
        };
        windows.push(UsageWindow {
            id: id.to_owned(),
            kind,
            label: label.to_owned(),
            model_ids: None,
            used_percent: clamp(used),
            resets_at: reset(window.get("resets_at")),
            window_duration_mins: Some(mins),
        });
    }
    // The weekly windows for some models: `model_scoped`, as upstream reads
    // the CLI's, and `limits`, as newer answers carry them.
    let scoped = body
        .get("model_scoped")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            Some((
                entry.get("display_name")?.as_str()?,
                entry.get("utilization")?.as_f64()?,
                entry.get("resets_at"),
            ))
        })
        .chain(
            body.get("limits")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|entry| entry.get("kind").and_then(Value::as_str) == Some("weekly_scoped"))
                .filter_map(|entry| {
                    Some((
                        entry.pointer("/scope/model/display_name")?.as_str()?,
                        entry.get("percent")?.as_f64()?,
                        entry.get("resets_at"),
                    ))
                }),
        );
    for (name, used, resets_at) in scoped {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let id = format!("seven_day_{}", scope_token(name));
        if windows.iter().any(|window: &UsageWindow| window.id == id) {
            continue;
        }
        windows.push(UsageWindow {
            id,
            kind: WindowKind::Weekly,
            label: format!("Weekly · {name}"),
            model_ids: None,
            used_percent: clamp(used),
            resets_at: reset(resets_at),
            window_duration_mins: Some(7 * 24 * 60),
        });
    }
    (!windows.is_empty()).then(|| UsageLimits {
        checked_at: checked_at.to_string(),
        windows,
        ..UsageLimits::default()
    })
}

fn clamp(used: f64) -> f64 {
    if used.is_finite() {
        used.clamp(0., 100.)
    } else {
        0.
    }
}

/// A reset time as tern keeps one, from the endpoint's text.
fn reset(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    Some(text.parse::<Timestamp>().ok()?.to_string())
}

/// A model's name as a window id takes it, as upstream's `scopeToken`.
fn scope_token(name: &str) -> String {
    let mut token = String::new();
    for part in name
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
    {
        if !token.is_empty() {
            token.push('_');
        }
        token.push_str(part);
    }
    token
}

/// A check that failed, with the reading it leaves showing.
#[derive(Debug, Clone, PartialEq)]
struct Failed {
    failure: CheckFailure,
    /// When the reading the account had then was taken, if it had one.
    reading_at: Option<String>,
}

/// The checks a refresh runs: one per account per press, never two at once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Checks {
    /// The accounts being checked now.
    running: HashSet<String>,
    failed: HashMap<String, Failed>,
}

impl Checks {
    /// Starts checking the accounts other than `signed_in`. `None` while a
    /// check runs, so a second press does nothing twice. A new check takes
    /// back what the last one said went wrong.
    pub fn start(&mut self, accounts: &Accounts, signed_in: Option<&str>) -> Option<Vec<String>> {
        if !self.running.is_empty() {
            return None;
        }
        let targets = targets(accounts, signed_in);
        for id in &targets {
            self.failed.remove(id);
        }
        self.running.extend(targets.iter().cloned());
        Some(targets)
    }

    /// Notes that account `id`'s check ended, which failed with `failure`
    /// while `account` held the reading it had then.
    pub fn finished(&mut self, id: &str, account: Option<&Account>, failure: Option<CheckFailure>) {
        self.running.remove(id);
        match failure {
            Some(failure) => {
                self.failed.insert(
                    id.to_owned(),
                    Failed {
                        failure,
                        reading_at: reading_at(account),
                    },
                );
            }
            None => {
                self.failed.remove(id);
            }
        }
    }

    /// Whether any account is being checked.
    pub fn running(&self) -> bool {
        !self.running.is_empty()
    }

    /// Whether `id` is being checked.
    pub fn checking(&self, id: &str) -> bool {
        self.running.contains(id)
    }

    /// Why `account`'s last check failed, while the reading it shows is
    /// still the one it had then. A newer reading, from the server once the
    /// CLI is on it or from a later check, takes the failure away.
    pub fn failure(&self, account: &Account) -> Option<CheckFailure> {
        let failed = self.failed.get(&account.id)?;
        (failed.reading_at == reading_at(Some(account))).then_some(failed.failure)
    }

    /// Forgets account `id`, which the user removed.
    pub fn forget(&mut self, id: &str) {
        self.running.remove(id);
        self.failed.remove(id);
    }
}

fn reading_at(account: Option<&Account>) -> Option<String> {
    Some(account?.limits.as_ref()?.checked_at.clone())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::claude_accounts::KnownLimits;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn account(id: &str, checked_at: Option<&str>) -> Account {
        Account {
            id: id.to_owned(),
            label: None,
            email: None,
            organization: None,
            oauth_account: json!({ "accountUuid": id }),
            limits: checked_at.map(|checked_at| KnownLimits {
                checked_at: checked_at.to_owned(),
                windows: Vec::new(),
            }),
            comparison_limits: None,
            plan: None,
        }
    }

    fn accounts(ids: &[&str]) -> Accounts {
        Accounts {
            accounts: ids.iter().map(|id| account(id, None)).collect(),
            ..Accounts::default()
        }
    }

    #[test]
    fn a_refresh_checks_every_account_but_the_one_in_use() {
        let kept = accounts(&["a", "b", "c"]);
        assert_eq!(targets(&kept, Some("b")), ["a", "c"]);
        // Signed out: every account is one the CLI is not on.
        assert_eq!(targets(&kept, None), ["a", "b", "c"]);
        // Signed in to one tern does not keep: still every kept account.
        assert_eq!(targets(&kept, Some("z")), ["a", "b", "c"]);
    }

    #[test]
    fn a_press_while_checking_does_nothing_twice() {
        let kept = accounts(&["a", "b"]);
        let mut checks = Checks::default();
        assert_eq!(checks.start(&kept, Some("a")), Some(vec!["b".to_owned()]));
        assert!(checks.running() && checks.checking("b") && !checks.checking("a"));
        assert_eq!(checks.start(&kept, Some("a")), None);
        checks.finished("b", kept.get("b"), None);
        assert!(!checks.running());
        assert_eq!(checks.start(&kept, Some("a")), Some(vec!["b".to_owned()]));
    }

    #[test]
    fn a_failure_shows_until_a_newer_reading_comes() {
        let mut kept = accounts(&["a"]);
        kept.accounts[0] = account("a", Some("2026-12-01T10:00:00Z"));
        let mut checks = Checks::default();
        checks.start(&kept, None);
        checks.finished("a", kept.get("a"), Some(CheckFailure::Expired));
        assert!(!checks.running());
        assert_eq!(
            checks.failure(kept.get("a").unwrap()),
            Some(CheckFailure::Expired)
        );
        // A newer reading, as the server's once the CLI is on it.
        let newer = account("a", Some("2026-12-01T12:00:00Z"));
        assert_eq!(checks.failure(&newer), None);
        // A new press takes the old failure back while it checks.
        checks.start(&kept, None);
        assert_eq!(checks.failure(kept.get("a").unwrap()), None);
        checks.finished("a", kept.get("a"), Some(CheckFailure::Offline));
        checks.forget("a");
        assert_eq!(checks.failure(kept.get("a").unwrap()), None);
    }

    #[test]
    fn only_a_token_still_good_is_used() {
        let now = at("2026-12-01T12:00:00Z");
        let sign_in = |oauth: Value| {
            let Value::Object(map) = json!({ "claudeAiOauth": oauth }) else {
                unreachable!()
            };
            map
        };
        let later = now.as_millisecond() + 3_600_000;
        let good = sign_in(json!({ "accessToken": "t", "expiresAt": later }));
        assert_eq!(token(&good, now), Ok("t"));
        // Within a minute of expiring counts as expired.
        let soon =
            sign_in(json!({ "accessToken": "t", "expiresAt": now.as_millisecond() + 30_000 }));
        assert_eq!(token(&soon, now), Err(CheckFailure::Expired));
        let gone = sign_in(json!({ "accessToken": "t", "expiresAt": now.as_millisecond() - 1 }));
        assert_eq!(token(&gone, now), Err(CheckFailure::Expired));
        // No expiry kept: tried, and Anthropic says.
        assert_eq!(token(&sign_in(json!({ "accessToken": "t" })), now), Ok("t"));
        assert_eq!(
            token(&sign_in(json!({ "accessToken": " " })), now),
            Err(CheckFailure::Missing)
        );
        assert_eq!(token(&Map::new(), now), Err(CheckFailure::Missing));
    }

    #[test]
    fn statuses_say_what_went_wrong() {
        assert_eq!(failure_of_status(401), CheckFailure::SignedOut);
        assert_eq!(failure_of_status(403), CheckFailure::SignedOut);
        assert_eq!(failure_of_status(429), CheckFailure::RateLimited);
        assert_eq!(failure_of_status(500), CheckFailure::Unavailable);
    }

    #[test]
    fn the_answer_becomes_the_windows_the_probe_reports() {
        let now = at("2026-12-01T12:00:00Z");
        let body = json!({
            "five_hour": { "utilization": 48.0, "resets_at": "2026-12-01T14:00:00.000+00:00" },
            "seven_day": { "utilization": 120.0, "resets_at": null },
            "seven_day_opus": null,
            "model_scoped": [{ "display_name": "Fable", "utilization": 30.0, "resets_at": null }],
            "limits": [
                { "kind": "weekly_scoped", "percent": 31.0, "scope": { "model": { "display_name": "Fable" } } },
                { "kind": "weekly_scoped", "percent": 5.0, "scope": { "model": { "display_name": "Opus 5" } } },
                { "kind": "other", "percent": 99.0 }
            ]
        })
        .to_string();
        let limits = limits(&body, now).unwrap();
        assert_eq!(limits.checked_at, "2026-12-01T12:00:00Z");
        let shown: Vec<(&str, f64, Option<&str>)> = limits
            .windows
            .iter()
            .map(|w| (w.id.as_str(), w.used_percent, w.resets_at.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [
                ("five_hour", 48., Some("2026-12-01T14:00:00Z")),
                ("seven_day", 100., None),
                ("seven_day_fable", 30., None),
                ("seven_day_opus_5", 5., None),
            ]
        );
        assert_eq!(limits.windows[2].label, "Weekly · Fable");
        assert_eq!(super::limits("{}", now), None);
        assert_eq!(super::limits("not json", now), None);
    }
}
