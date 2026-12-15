//! Where the Claude Code CLI warns about a usage limit, and the thresholds
//! below it where tern's "smart" switching moves on to another account
//! first. While the CLI warns it sends no prompt suggestions, and moving on
//! ahead of it keeps the account in use out of the warning.
//!
//! tern cannot see the warning itself: upstream's Claude adapter keeps only
//! each window's use and reset time from the CLI's `rate_limit_event`, and
//! drops `status` and `surpassedThreshold`. So tern works the warning out
//! from those, by the CLI's own rule, and starts early enough for what the
//! account burns before the switch takes hold: the margin under each step
//! follows how fast the window's use rises and how old tern's reading of it
//! is ([`margin`]). The rule and every number tern takes from it are here,
//! the one place to change when the CLI does. The reasons are in
//! `docs/accounts.md`.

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

/// How the CLI warns about one kind of window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rule {
    /// The window's kind, as tern keeps it.
    pub kind: &'static str,
    /// How long the window lasts.
    pub length: SignedDuration,
    /// The CLI's steps, as it has them.
    pub tiers: &'static [Tier],
    /// The lowest use the window was seen to warn at, at any time, for the
    /// thresholds Anthropic's server sets on its own, which tern cannot
    /// see.
    pub warns_from: f64,
}

/// The 5-hour window: the CLI warns at 90% with at most 72% of it gone, and
/// it was seen to warn from 90% at any time.
pub const SESSION: Rule = Rule {
    kind: "session",
    length: SignedDuration::from_hours(5),
    tiers: &[Tier {
        used: 90.,
        passed: 0.72,
    }],
    warns_from: 90.,
};

/// The weekly window: the CLI warns at 75% with at most 60% of the week
/// gone, at 50% with 35%, or at 25% with 15%. It was seen warning from 61%
/// used.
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
    warns_from: 61.,
};

/// How far ahead the margin looks: going on to another account waits up to
/// 10 minutes for the Claude turns running to end
/// (`claude_switch::WAIT_FOR_TURNS`), and the next reading of the limits
/// comes within about 5 minutes (upstream keeps a probe that long).
pub const LOOKAHEAD: SignedDuration = SignedDuration::from_mins(15);

/// How much faster than tern read it a window's use may rise before the
/// switch takes hold, and still stay under the warning.
pub const SAFETY: f64 = 1.5;

/// The fewest points under a step tern moves on at, for a burst no reading
/// has shown yet.
pub const MIN_MARGIN: f64 = 5.;

/// The most points under a step tern moves on at, so a window burning fast
/// still keeps most of its room.
pub const MAX_MARGIN: f64 = 20.;

/// The margin when tern knows nothing of how fast a window burns: the fixed
/// margin it used before it read the burn.
pub const FALLBACK_MARGIN: f64 = 10.;

/// The oldest a reading counts as: limits older than this belong to an
/// account not in use, which does not burn, so its age says nothing more.
pub const MAX_AGE: SignedDuration = SignedDuration::from_mins(30);

/// The least of a window counted as gone when reading its average burn, so
/// a few points used in its first minutes do not read as a runaway rate.
const MIN_ELAPSED: SignedDuration = SignedDuration::from_mins(15);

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

    /// tern's threshold with `passed` of the window gone, if known, and
    /// `margin` points of room: each step of the CLI's that still applies,
    /// and the lowest use it was seen to warn at, `margin` lower.
    pub fn threshold(&self, passed: Option<f64>, margin: f64) -> f64 {
        self.tiers
            .iter()
            .filter(|tier| passed.is_some_and(|passed| passed <= tier.passed))
            .map(|tier| tier.used)
            .fold(self.warns_from, f64::min)
            - margin
    }

    /// How fast `window` burns at `now`, in points per hour: the faster of
    /// its rate between the last readings and its average since it began.
    /// `None` when neither is known.
    fn burn(&self, window: &KnownWindow, now: Timestamp) -> Option<f64> {
        let used = window.used_at(now);
        let resets = window.resets_at().filter(|resets| *resets > now);
        let recent = resets
            .and(window.burn.as_ref())
            .and_then(|burn| burn.per_hour);
        let average = resets.map(|resets| {
            let elapsed = self.length - resets.duration_since(now);
            used / (elapsed.max(MIN_ELAPSED).as_secs_f64() / 3600.)
        });
        match (recent, average) {
            (Some(recent), Some(average)) => Some(recent.max(average)),
            (one, other) => one.or(other),
        }
    }

    fn of(window: &KnownWindow) -> Option<&'static Rule> {
        [&SESSION, &WEEKLY]
            .into_iter()
            .find(|rule| rule.kind == window.kind)
    }
}

/// How many points under the warning tern moves on from `window` at `now`,
/// with its limits read at `checked`: what it burns in the age of that
/// reading and the [`LOOKAHEAD`], times [`SAFETY`], from [`MIN_MARGIN`] to
/// [`MAX_MARGIN`]. With its burn unknown, [`FALLBACK_MARGIN`].
pub fn margin(
    rule: &Rule,
    window: &KnownWindow,
    checked: Option<Timestamp>,
    now: Timestamp,
) -> f64 {
    let Some(per_hour) = rule.burn(window, now) else {
        return FALLBACK_MARGIN;
    };
    let age = checked.map_or(MAX_AGE, |checked| {
        now.duration_since(checked)
            .clamp(SignedDuration::ZERO, MAX_AGE)
    });
    (per_hour * (age + LOOKAHEAD).as_secs_f64() / 3600. * SAFETY).clamp(MIN_MARGIN, MAX_MARGIN)
}

/// A window at or past tern's threshold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Past {
    pub kind: &'static str,
    pub used: f64,
    pub threshold: f64,
    /// The points under the warning the threshold leaves ([`margin`]).
    pub margin: f64,
}

impl fmt::Display for Past {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "its {} window is {:.0}% used, past the threshold of {:.0}% ({:.0} points under the warning)",
            self.kind, self.used, self.threshold, self.margin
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
        let margin = margin(rule, window, limits.window_read(window), now);
        let threshold = rule.threshold(passed, margin);
        (used >= threshold).then_some(Past {
            kind: rule.kind,
            used,
            threshold,
            margin,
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
mod simulation;
#[cfg(test)]
mod switch_simulation;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude_accounts::{Burn, KnownLimits};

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
            checked_at: None,
        };
        Account {
            id: "a".to_owned(),
            label: None,
            email: None,
            organization: None,
            home: crate::claude_accounts::Home::Default,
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

    /// `account` with each window's burn set to `per_hour`, read `age`
    /// before [`NOW`].
    fn burning(mut account: Account, per_hour: f64, age: SignedDuration) -> Account {
        let limits = account.limits.as_mut().unwrap();
        limits.checked_at = (at(NOW) - age).to_string();
        for window in &mut limits.windows {
            window.burn = Some(Burn {
                since: limits.checked_at.clone(),
                since_used: window.used_percent,
                per_hour: Some(per_hour),
            });
        }
        account
    }

    fn mins(mins: i64) -> SignedDuration {
        SignedDuration::from_mins(mins)
    }

    #[test]
    fn the_margin_covers_what_the_window_burns_before_the_switch_holds() {
        let now = at(NOW);
        // Late in the 5-hour window, so its average burn is low.
        let session = |per_hour, age| {
            let account = burning(account(Some((50., mins(30))), None), per_hour, age);
            let limits = account.limits.unwrap();
            margin(
                &SESSION,
                &limits.windows[0],
                limits.checked_at.parse().ok(),
                now,
            )
        };
        // 20 points an hour, read 5 minutes ago: 20 minutes of it, half
        // again.
        assert!((session(20., mins(5)) - 10.).abs() < 1e-9);
        // An older reading leaves more room.
        assert!((session(20., mins(15)) - 15.).abs() < 1e-9);
        // A slow burn keeps the least margin, a runaway one the most.
        assert_eq!(session(1., mins(0)), MIN_MARGIN);
        assert_eq!(session(200., mins(0)), MAX_MARGIN);
        // A reading older than an account in use gets counts as that old.
        assert_eq!(session(16., hours(5)), session(16., MAX_AGE));
        // With no reset time and no burn read, the old fixed margin.
        let unknown = KnownWindow {
            resets_at: None,
            ..account(Some((50., mins(30))), None).limits.unwrap().windows[0].clone()
        };
        assert_eq!(margin(&SESSION, &unknown, Some(now), now), FALLBACK_MARGIN);
    }

    #[test]
    fn the_average_burn_counts_when_the_last_readings_were_idle() {
        let now = at(NOW);
        // 60% two hours into the 5-hour window: 30 points an hour on
        // average, though the last readings saw none.
        let account = burning(account(Some((60., hours(3))), None), 0., mins(0));
        let limits = account.limits.unwrap();
        let margin = margin(&SESSION, &limits.windows[0], Some(now), now);
        assert!((margin - 30. * 0.25 * SAFETY).abs() < 1e-9);
    }

    #[test]
    fn the_thresholds_are_the_clis_steps_the_margin_lower() {
        let now = at(NOW);
        // A slow burn: the least margin.
        let threshold = |session: Option<(f64, SignedDuration)>, weekly| {
            let account = burning(account(session, weekly), 0.1, mins(0));
            past(&account, now).map(|past| (past.kind, past.threshold))
        };
        // The 5-hour window at any time: 90%, lower by what its average
        // burn takes, 84% over the 4 and a half hours gone.
        assert_eq!(threshold(Some((82., mins(30))), None), None);
        let late = burning(account(Some((84., mins(30))), None), 0.1, mins(0));
        let over = past(&late, now).unwrap();
        assert_eq!(over.kind, "session");
        assert!((over.threshold - (90. - 84. / 4.5 * 0.25 * SAFETY)).abs() < 1e-9);
        // The week, by the share of it gone, the least margin lower.
        let week = |left_hours: i64, used: f64| threshold(None, Some((used, hours(left_hours))));
        // A day in (14% gone): the 25% step.
        assert_eq!(week(168 - 24, 19.), None);
        assert_eq!(week(168 - 24, 20.), Some(("weekly", 20.)));
        // Two days in (29% gone): the 50% step.
        assert_eq!(week(168 - 48, 44.), None);
        assert_eq!(week(168 - 48, 45.), Some(("weekly", 45.)));
        // Four days in (57% gone): the 75% step is above where the week was
        // seen to warn, 61%, which holds.
        assert_eq!(week(168 - 96, 55.), None);
        assert_eq!(week(168 - 96, 56.), Some(("weekly", 56.)));
        // A fast burn moves on sooner.
        let fast = burning(account(Some((75., mins(30))), None), 60., mins(5));
        let over = past(&fast, now).unwrap();
        assert_eq!((over.threshold, over.margin), (70., MAX_MARGIN));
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
