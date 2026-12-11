//! Where the Claude Code CLI warns about a usage limit, and the thresholds
//! a little below it where tern moves on to another account first. While
//! the CLI warns it sends no prompt suggestions, and moving on ahead of it
//! keeps the account in use out of the warning.
//!
//! tern cannot see the warning itself: upstream's Claude adapter keeps only
//! each window's use and reset time from the CLI's `rate_limit_event`, and
//! drops `status` and `surpassedThreshold`. So tern works the warning out
//! from those, by the CLI's own rule, and starts a little earlier. The rule
//! and every number tern takes from it are here, the one place to change
//! when the CLI does. The reasons are in `docs/accounts.md`.

use std::fmt;

use jiff::{SignedDuration, Timestamp};

use crate::claude_accounts::{Account, KnownWindow};

/// The Claude Code version the rule below was read from (`Ri` in its
/// binary).
pub const CLI_VERSION: &str = "2.1.332";

/// A step of the CLI's rule: a window warns once its use reaches `used`
/// percent while no more than `passed` of it has gone by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tier {
    pub used: f64,
    pub passed: f64,
}

/// How the CLI warns about one kind of window, and tern's ceiling for it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rule {
    /// The window's kind, as tern keeps it.
    pub kind: &'static str,
    /// How long the window lasts.
    pub length: SignedDuration,
    /// The CLI's steps, as it has them.
    pub tiers: &'static [Tier],
    /// tern's threshold at any time, for the thresholds Anthropic's server
    /// sets on its own, which tern cannot see.
    pub ceiling: f64,
}

/// The 5-hour window: the CLI warns at 90% with at most 72% of it gone.
/// The ceiling is 10 points under where it was seen to warn (90%).
pub const SESSION: Rule = Rule {
    kind: "session",
    length: SignedDuration::from_hours(5),
    tiers: &[Tier {
        used: 90.,
        passed: 0.72,
    }],
    ceiling: 80.,
};

/// The weekly window: the CLI warns at 75% with at most 60% of the week
/// gone, at 50% with 35%, or at 25% with 15%. It was seen warning from 61%
/// used, so the ceiling is below that.
pub const WEEKLY: Rule = Rule {
    kind: "weekly",
    length: SignedDuration::from_hours(7 * 24),
    tiers: &[
        Tier {
            used: 75.,
            passed: 0.60,
        },
        Tier {
            used: 50.,
            passed: 0.35,
        },
        Tier {
            used: 25.,
            passed: 0.15,
        },
    ],
    ceiling: 55.,
};

/// How many points below each step of the CLI's rule tern moves on. The
/// limits tern holds can be a few minutes old, and this leaves room for
/// what a turn uses in that time.
pub const MARGIN: f64 = 10.;

/// How many points a weekly window's use may run ahead of the share of the
/// week gone before its account goes after the others: the smallest lead
/// at which a step of the CLI's rule warns (25% used at 15% gone).
pub const AHEAD_OF_PACE: f64 = 10.;

/// How soon a 5-hour window resets for its room to count as about to be
/// lost: the last 28% of it, 84 minutes, where the CLI's own rule for it no
/// longer warns.
pub const SOON: SignedDuration = SignedDuration::from_mins(84);

impl Rule {
    /// The share of a window resetting at `resets` that has gone by at
    /// `now`, from 0 to 1.
    fn passed(&self, resets: Timestamp, now: Timestamp) -> f64 {
        let left = resets.duration_since(now).as_secs_f64();
        (1. - left / self.length.as_secs_f64()).clamp(0., 1.)
    }

    /// tern's threshold with `passed` of the window gone, if known: each
    /// step of the CLI's that still applies, [`MARGIN`] lower, and the
    /// ceiling.
    pub fn threshold(&self, passed: Option<f64>) -> f64 {
        let Some(passed) = passed else {
            return self.ceiling;
        };
        self.tiers
            .iter()
            .filter(|tier| passed <= tier.passed)
            .map(|tier| tier.used - MARGIN)
            .fold(self.ceiling, f64::min)
    }

    fn of(window: &KnownWindow) -> Option<&'static Rule> {
        [&SESSION, &WEEKLY]
            .into_iter()
            .find(|rule| rule.kind == window.kind)
    }
}

/// A window at or past tern's threshold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Past {
    pub kind: &'static str,
    pub used: f64,
    pub threshold: f64,
}

impl fmt::Display for Past {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "its {} window is {:.0}% used, past the threshold of {:.0}%",
            self.kind, self.used, self.threshold
        )
    }
}

/// The first of `account`'s windows at or past tern's threshold at `now`,
/// if any. A window that has reset counts as empty, and an account whose
/// limits tern has not seen is below its thresholds.
pub fn past(account: &Account, now: Timestamp) -> Option<Past> {
    let limits = account.limits.as_ref()?;
    limits.windows.iter().find_map(|window| {
        let rule = Rule::of(window)?;
        let used = window.used_at(now);
        let passed = window
            .resets_at()
            .filter(|resets| *resets > now)
            .map(|resets| rule.passed(resets, now));
        let threshold = rule.threshold(passed);
        (used >= threshold).then_some(Past {
            kind: rule.kind,
            used,
            threshold,
        })
    })
}

/// Whether `account`'s weekly use runs more than [`AHEAD_OF_PACE`] points
/// ahead of the share of its week gone at `now`.
pub fn ahead_of_pace(account: &Account, now: Timestamp) -> bool {
    windows(account, &WEEKLY).any(|window| {
        window
            .resets_at()
            .filter(|resets| *resets > now)
            .is_some_and(|resets| {
                window.used_at(now) - WEEKLY.passed(resets, now) * 100. > AHEAD_OF_PACE
            })
    })
}

/// Whether `account`'s 5-hour window resets within [`SOON`] of `now`, so
/// the room it has left is about to be lost.
pub fn resets_soon(account: &Account, now: Timestamp) -> bool {
    windows(account, &SESSION).any(|window| {
        window
            .resets_at()
            .is_some_and(|resets| resets > now && resets.duration_since(now) <= SOON)
    })
}

fn windows<'a>(account: &'a Account, rule: &'a Rule) -> impl Iterator<Item = &'a KnownWindow> {
    account
        .limits
        .iter()
        .flat_map(|limits| &limits.windows)
        .filter(move |window| window.kind == rule.kind)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::claude_accounts::KnownLimits;

    const NOW: &str = "2026-12-01T12:00:00Z";

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    /// An account with a 5-hour window resetting after `session_left` and a
    /// weekly one after `week_left`, each `(used, left)`.
    fn account(
        session: Option<(f64, SignedDuration)>,
        weekly: Option<(f64, SignedDuration)>,
    ) -> Account {
        let now = at(NOW);
        let window = |kind: &str, (used, left): (f64, SignedDuration)| KnownWindow {
            id: kind.to_owned(),
            kind: kind.to_owned(),
            label: kind.to_owned(),
            used_percent: used,
            resets_at: Some((now + left).to_string()),
            burn: None,
        };
        Account {
            id: "a".to_owned(),
            label: None,
            email: None,
            organization: None,
            oauth_account: json!({}),
            comparison_limits: None,
            limits: Some(KnownLimits {
                checked_at: NOW.to_owned(),
                windows: session
                    .map(|s| window("session", s))
                    .into_iter()
                    .chain(weekly.map(|w| window("weekly", w)))
                    .collect(),
            }),
            plan: None,
        }
    }

    fn hours(hours: i64) -> SignedDuration {
        SignedDuration::from_hours(hours)
    }

    #[test]
    fn the_session_threshold_is_eighty_percent_at_any_time() {
        let now = at(NOW);
        // Early and late in the window.
        for left in [hours(4), SignedDuration::from_mins(30)] {
            assert_eq!(past(&account(Some((79., left)), None), now), None);
            let over = past(&account(Some((80., left)), None), now).unwrap();
            assert_eq!((over.kind, over.threshold), ("session", 80.));
        }
    }

    #[test]
    fn the_weekly_threshold_follows_the_clis_steps_ten_points_early() {
        let now = at(NOW);
        let threshold = |left_hours: i64, used: f64| {
            past(&account(None, Some((used, hours(left_hours)))), now).map(|p| p.threshold)
        };
        // A day in (14% of the week gone): the 25% step, 10 points lower.
        assert_eq!(threshold(168 - 24, 14.), None);
        assert_eq!(threshold(168 - 24, 15.), Some(15.));
        // Two days in (29% gone): the 50% step.
        assert_eq!(threshold(168 - 48, 39.), None);
        assert_eq!(threshold(168 - 48, 40.), Some(40.));
        // Four days in (57% gone): the 75% step would be 65%, so the
        // ceiling under the warnings Anthropic's server sends holds.
        assert_eq!(threshold(168 - 96, 54.), None);
        assert_eq!(threshold(168 - 96, 55.), Some(55.));
        // Six days in, past every step: the ceiling still holds.
        assert_eq!(threshold(24, 55.), Some(55.));
    }

    #[test]
    fn a_window_that_reset_or_unknown_limits_are_below_the_thresholds() {
        let now = at(NOW);
        let reset = account(Some((95., hours(-1))), Some((90., hours(-1))));
        assert_eq!(past(&reset, now), None);
        let unknown = Account {
            limits: None,
            ..account(None, None)
        };
        assert_eq!(past(&unknown, now), None);
    }

    #[test]
    fn pace_and_a_soon_reset_read_the_windows_clock() {
        let now = at(NOW);
        // Half the week gone: 61% is more than 10 points ahead, 59% is not.
        assert!(ahead_of_pace(&account(None, Some((61., hours(84)))), now));
        assert!(!ahead_of_pace(&account(None, Some((59., hours(84)))), now));
        // 84 minutes or less to the 5-hour reset counts as soon.
        let soon = |mins| {
            resets_soon(
                &account(Some((50., SignedDuration::from_mins(mins))), None),
                now,
            )
        };
        assert!(soon(84));
        assert!(!soon(85));
    }
}
