//! Checking the limits of the Claude accounts tern keeps but Claude does not
//! run with, when the user presses refresh on Claude Code's card.
//!
//! The account in use comes from the server's probe, as before. Each other
//! account is read with Claude Code too, which the server runs in that
//! account's folder (`server.checkClaudeAccount`), so Claude Code itself
//! asks with its own sign-in and renews it. The design is in
//! `docs/accounts.md` ("Checking the other accounts").

use std::collections::{HashMap, HashSet};

use tern_protocol::usage_limits::{CheckedClaudeAccount, ClaudeCheckFailure, UsageLimits};

use crate::claude_accounts::{Account, Accounts};
use crate::usage_limits;

/// Why an account's limits could not be checked. None of them carries
/// Claude Code's or the server's words, so nothing private reaches the
/// screen or a log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckFailure {
    /// Claude Code is signed out in the account's folder, or to another
    /// account, so it needs signing in again.
    SignedOut,
    /// Claude Code could not reach Anthropic.
    Offline,
    /// Anthropic asked Claude Code to slow down.
    RateLimited,
    /// Claude Code answered without limits, or did not answer.
    Unavailable,
    /// A turn runs on the account, which the check waits out.
    TurnRunning,
}

impl From<ClaudeCheckFailure> for CheckFailure {
    fn from(failure: ClaudeCheckFailure) -> Self {
        match failure {
            ClaudeCheckFailure::SignedOut => Self::SignedOut,
            ClaudeCheckFailure::Offline => Self::Offline,
            ClaudeCheckFailure::RateLimited => Self::RateLimited,
            ClaudeCheckFailure::TurnRunning => Self::TurnRunning,
            ClaudeCheckFailure::Unavailable => Self::Unavailable,
        }
    }
}

/// What the server's `answer` about `account` says, or why its limits were
/// not read. Limits of another account are not this one's.
pub fn checked_limits(
    account: &Account,
    answer: CheckedClaudeAccount,
) -> Result<UsageLimits, CheckFailure> {
    if let Some(failure) = answer.failure {
        return Err(failure.into());
    }
    let other = |email: &String| {
        (account.email.as_ref()).is_some_and(|kept| !kept.eq_ignore_ascii_case(email))
    };
    if answer.email.as_ref().is_some_and(other) {
        return Err(CheckFailure::SignedOut);
    }
    answer.limits.ok_or(CheckFailure::Unavailable)
}

/// The accounts a refresh checks: every account signed in to a folder, in
/// the user's order, but the one Claude runs with, `in_use`, which the
/// server reads anyway.
pub fn targets(accounts: &Accounts, in_use: Option<&str>) -> Vec<String> {
    accounts
        .accounts
        .iter()
        .filter(|account| account.signed_in() && Some(account.id.as_str()) != in_use)
        .map(|account| account.id.clone())
        .collect()
}

/// A check that failed, with the reading it leaves showing.
#[derive(Debug, Clone, PartialEq)]
struct Failed {
    failure: CheckFailure,
    /// When the reading the account had then was taken, if it had one.
    reading_at: Option<String>,
}

/// What came of taking in one account's check.
#[derive(Debug, Default, PartialEq)]
pub struct Taken {
    /// The account with its new reading, to save.
    pub save: Option<Account>,
    /// What the switch log says of a check that failed.
    pub log: Option<String>,
}

/// The checks a refresh runs: one per account per press, never two at once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Checks {
    /// The accounts being checked now.
    running: HashSet<String>,
    failed: HashMap<String, Failed>,
}

impl Checks {
    /// Starts checking the accounts other than `in_use`. `None` while a
    /// check runs, so a second press does nothing twice. A new check takes
    /// back what the last one said went wrong.
    pub fn start(&mut self, accounts: &Accounts, in_use: Option<&str>) -> Option<Vec<String>> {
        if !self.running.is_empty() {
            return None;
        }
        let targets = targets(accounts, in_use);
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

    /// Takes in account `id`'s check with `in_use` the account Claude runs
    /// with: records its limits in `accounts`, or notes why it failed, which
    /// leaves its last reading showing as old.
    pub fn take(
        &mut self,
        accounts: &mut Accounts,
        in_use: Option<&str>,
        id: &str,
        result: Result<UsageLimits, CheckFailure>,
    ) -> Taken {
        match result {
            Ok(limits) => {
                // `record` leaves out a reading older than the one kept.
                let mut changed = accounts.record(id, &limits);
                changed |= accounts.record_comparison(id, &limits);
                // One with windows for some models only says nothing new of
                // what the row shows.
                let measured = limits
                    .windows
                    .iter()
                    .any(|window| usage_limits::scope(window).is_none());
                let failure = (!measured).then_some(CheckFailure::Unavailable);
                self.finished(id, accounts.get(id), failure);
                Taken {
                    save: changed.then(|| accounts.get(id).cloned()).flatten(),
                    log: None,
                }
            }
            // It became the one in use, which the server reads.
            Err(_) if in_use == Some(id) => {
                self.finished(id, accounts.get(id), None);
                Taken::default()
            }
            Err(failure) => {
                self.finished(id, accounts.get(id), Some(failure));
                Taken {
                    save: None,
                    log: Some(format!(
                        "checking the limits of {} failed: {failure:?}",
                        accounts.name_of(id)
                    )),
                }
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
    use super::*;
    use crate::claude_accounts::{Home, KnownLimits};

    fn account(id: &str, checked_at: Option<&str>) -> Account {
        Account {
            id: id.to_owned(),
            label: None,
            email: None,
            organization: None,
            home: Home::Default,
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
        // No folder is signed in to it, so nothing can be read.
        let mut signed_out = kept.clone();
        signed_out.accounts[2].home = Home::SignedOut;
        assert_eq!(targets(&signed_out, Some("b")), ["a"]);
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
        checks.finished("a", kept.get("a"), Some(CheckFailure::RateLimited));
        assert!(!checks.running());
        assert_eq!(
            checks.failure(kept.get("a").unwrap()),
            Some(CheckFailure::RateLimited)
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
}
