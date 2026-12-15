//! Whether the margin that follows the burn ([`super::margin`]) runs into
//! the warning or the limit more often than the fixed 10 points it took
//! over from, with tern's readings of the limits up to 5 minutes old. Both
//! see the same use, the same readings and the same wait for the turns
//! running, and each trial ends at the first switch.
//!
//! `cargo test -p tern-providers simulation -- --nocapture` prints what
//! each scenario came to.

use jiff::{SignedDuration, Timestamp};
use tern_protocol::usage_limits::{UsageLimits, UsageWindow, WindowKind};

use super::{Rule, SESSION, WEEKLY, past};
use crate::claude_accounts::{Account, Accounts};

/// A small seeded generator, so every run sees the same trials.
struct Random(u64);

impl Random {
    /// From 0 to 1.
    fn next(&mut self) -> f64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.next()
    }

    /// One of `choices`, by its odds.
    fn pick(&mut self, choices: &[(f64, f64)]) -> f64 {
        let mut roll = self.next() * choices.iter().map(|(_, odds)| odds).sum::<f64>();
        for (value, odds) in choices {
            if roll < *odds {
                return *value;
            }
            roll -= odds;
        }
        choices[choices.len() - 1].0
    }
}

/// How one kind of window is used and read.
struct Scenario {
    name: &'static str,
    rule: &'static Rule,
    /// Minutes between tern's looks at the limits.
    tick: usize,
    /// Rates of use, in points per hour, with their odds.
    rates: &'static [(f64, f64)],
    /// How long a run of one rate lasts, in minutes.
    spell: (f64, f64),
    /// The share of the window gone when the trial starts, and the use
    /// then.
    begin: f64,
    start: (f64, f64),
}

/// What came of the trials under one way of placing the threshold.
#[derive(Debug, Default)]
struct Tally {
    switched: u32,
    warned: u32,
    limited: u32,
    /// The use at the switches, summed, for the room each kept.
    used_at_switch: f64,
}

/// The threshold before the margin followed the burn: each step of the
/// CLI's rule 10 points lower, under a ceiling of 80% for the 5-hour window
/// and 55% for the week.
fn fixed_threshold(rule: &Rule, passed: f64) -> f64 {
    let ceiling = if rule.kind == "session" { 80. } else { 55. };
    rule.tiers
        .iter()
        .filter(|tier| passed <= tier.passed)
        .map(|tier| tier.used - 10.)
        .fold(ceiling, f64::min)
}

/// Whether the CLI warns at `used` with `passed` of the window gone: a step
/// of its rule, or the lowest use the window was seen to warn at.
fn warns(rule: &Rule, used: f64, passed: f64) -> bool {
    used >= rule.warns_from
        || rule
            .tiers
            .iter()
            .any(|tier| passed <= tier.passed && used >= tier.used)
}

pub(super) fn limits(rule: &Rule, used: f64, checked: Timestamp, resets: Timestamp) -> UsageLimits {
    UsageLimits {
        checked_at: checked.to_string(),
        windows: vec![UsageWindow {
            id: rule.kind.to_owned(),
            kind: if rule.kind == "session" {
                WindowKind::Session
            } else {
                WindowKind::Weekly
            },
            label: rule.kind.to_owned(),
            model_ids: None,
            provider_ids: None,
            used_percent: used,
            resets_at: Some(resets.to_string()),
            window_duration_mins: None,
        }],
        ..UsageLimits::default()
    }
}

/// Runs `trials` of `scenario` and tallies them with the fixed margin and
/// the one that follows the burn.
fn run(scenario: &Scenario, trials: u32, seed: u64) -> (Tally, Tally) {
    let rule = scenario.rule;
    let minutes = (rule.length.as_secs() / 60) as usize;
    let start: Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
    let resets = start + rule.length;
    let at = |minute: usize| start + SignedDuration::from_mins(minute as i64);
    let passed = |minute: usize| minute as f64 / minutes as f64;
    let mut random = Random(seed);
    let (mut fixed, mut smart) = (Tally::default(), Tally::default());
    for _ in 0..trials {
        // The use, minute by minute, flat until the trial starts.
        let first = (scenario.begin * minutes as f64) as usize;
        let mut used = vec![random.between(scenario.start.0, scenario.start.1); first + 1];
        while used.len() <= minutes {
            let rate = random.pick(scenario.rates) / 60.;
            let spell = random.between(scenario.spell.0, scenario.spell.1) as usize;
            for _ in 0..spell.max(1) {
                let last = used[used.len() - 1];
                used.push((last + rate).min(100.));
            }
        }
        // tern reads the limits every 1 to 5 minutes, in whole points.
        let mut readings = vec![first];
        while let Some(&last) = readings.last().filter(|&&last| last < minutes) {
            readings.push(last + random.between(1., 5.).round() as usize);
        }
        // Moving on waits up to 10 minutes for the turns running, and the
        // CLI keeps the credential it read for 30 seconds more.
        let wait = random.between(0., 10.).round() as usize + 1;
        for (smart_margin, tally) in [(false, &mut fixed), (true, &mut smart)] {
            let mut accounts = Accounts {
                accounts: vec![Account {
                    id: "a".to_owned(),
                    label: None,
                    email: None,
                    organization: None,
                    home: crate::claude_accounts::Home::Default,
                    limits: None,
                    comparison_limits: None,
                    plan: None,
                }],
                ..Accounts::default()
            };
            let mut next = 0;
            let mut seen = 0.;
            let mut switched = None;
            for now in (first..minutes).step_by(scenario.tick) {
                // The latest reading by now; tern looks less often than it
                // reads the week, and only the latest counts at a look.
                let mut latest = None;
                while next < readings.len() && readings[next] <= now {
                    latest = Some(readings[next]);
                    next += 1;
                }
                if let Some(read) = latest {
                    seen = used[read].floor();
                    if smart_margin {
                        accounts.record("a", &limits(rule, seen, at(read), resets));
                    }
                }
                let over = if smart_margin {
                    past(&accounts.accounts[0], at(now)).is_some()
                } else {
                    seen >= fixed_threshold(rule, passed(now))
                };
                if over {
                    switched = Some(now);
                    break;
                }
            }
            // Until the switch holds, or to the end of the window.
            let until = switched.map_or(minutes, |now| (now + wait).min(minutes));
            if let Some(now) = switched {
                tally.switched += 1;
                tally.used_at_switch += used[now];
            }
            tally.warned += u32::from((first..=until).any(|m| warns(rule, used[m], passed(m))));
            tally.limited += u32::from(used[first..=until].iter().any(|&used| used >= 100.));
        }
    }
    (fixed, smart)
}

const SCENARIOS: [Scenario; 3] = [
    Scenario {
        name: "5-hour window",
        rule: &SESSION,
        tick: 1,
        rates: &[(0., 0.25), (8., 0.3), (20., 0.25), (40., 0.15), (80., 0.05)],
        spell: (5., 40.),
        begin: 0.,
        start: (0., 40.),
    },
    Scenario {
        name: "weekly window",
        rule: &WEEKLY,
        tick: 10,
        rates: &[(0., 0.25), (1., 0.3), (2.5, 0.25), (5., 0.15), (10., 0.05)],
        spell: (20., 240.),
        begin: 0.,
        start: (0., 10.),
    },
    // Past every step of the CLI's rule but the 75% one, where only the use
    // the week was seen to warn at, 61%, holds.
    Scenario {
        name: "weekly window from its middle",
        rule: &WEEKLY,
        tick: 10,
        rates: &[(0., 0.25), (2., 0.3), (5., 0.25), (10., 0.15), (20., 0.05)],
        spell: (20., 240.),
        begin: 0.5,
        start: (20., 45.),
    },
];

#[test]
fn following_the_burn_hits_the_warning_and_the_limit_no_more_than_ten_points() {
    for (index, scenario) in SCENARIOS.iter().enumerate() {
        let trials = 1000;
        let (fixed, smart) = run(scenario, trials, 0x5eed_0572 + index as u64);
        let mean = |tally: &Tally| tally.used_at_switch / f64::from(tally.switched.max(1));
        eprintln!(
            "{}: {trials} trials, fixed 10 points {fixed:?} (mean use at the switch {:.1}%), following the burn {smart:?} ({:.1}%)",
            scenario.name,
            mean(&fixed),
            mean(&smart),
        );
        assert!(
            smart.limited <= fixed.limited,
            "{}: {} limits against {}",
            scenario.name,
            smart.limited,
            fixed.limited
        );
        assert!(
            smart.warned <= fixed.warned,
            "{}: {} warnings against {}",
            scenario.name,
            smart.warned,
            fixed.warned
        );
    }
}
