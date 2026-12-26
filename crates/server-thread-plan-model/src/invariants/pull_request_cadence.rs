//! Invariants for `threads::pull_request_cadence`: a change is heard of within a sweep or two while
//! few pull requests are watched, and never later than the slow sweeps; all fingerprints together
//! stay within a fixed share of the quota, and take a smaller one as it runs out; a rate limit
//! pauses its host alone, and not for good; a group whose read failed waits as long as before
//! sweeps came more often; and no answer to whether something changed leaves out a fingerprint
//! that is due.

use std::collections::HashSet;

use serde_json::{Value, json};

use super::{CASES, Draw};
use crate::threads::pull_request_cadence::{
    Ask, Cadence, Quota, SLOW_SWEEPS, SWEEP, Waiting, sweeps_passed,
};
use crate::threads::pull_request_watch::{LastRead, ReadWatch};

/// 2026-12-06T12:00:00.000Z.
const NOW: f64 = 1_796_558_400_000.0;
const NO_CHECKS_MS: f64 = 15.0 * 60_000.0;
const SWEEP_MS: f64 = SWEEP.as_millis() as f64;
const HOST: &str = "github.com";
const PLENTY: Option<Quota> = Some(Quota {
    limit: 5_000,
    remaining: 4_900,
});

/// A read that landed at `at` and left nothing to wait for but, with `running`, checks.
fn read(at: f64, running: bool) -> LastRead {
    LastRead {
        at,
        detail_at: at,
        fingerprint: "s".into(),
        in_flight: running,
        remarks_complete: true,
        remarks_waiting: false,
        watches: HashSet::from(["t a".to_owned()]),
        status: None,
        remarks: None,
    }
}

fn waiting<'a>(key: &'a str, last: Option<&'a LastRead>) -> Waiting<'a> {
    Waiting {
        key,
        host: HOST,
        watches: vec![ReadWatch {
            key: "t a".to_owned(),
            checks_pending: Some(last.is_some_and(|last| last.in_flight)),
            checks_awaited_since: None,
        }],
        last,
        fingerprint: "s",
        merged: false,
        at_once: false,
    }
}

fn changes(known: Option<&str>) -> Ask {
    Ask::Changes {
        known: known.map(str::to_owned),
    }
}

/// How many fingerprints an hour of sweeps reads for `running` groups with checks running and
/// `quiet` ones with none, and the longest any group went without one, in milliseconds.
fn an_hour(running: usize, quiet: usize, quota: Option<Quota>) -> (usize, f64) {
    let keys: Vec<String> = (0..running + quiet).map(|n| format!("g{n}")).collect();
    let mut cadence = Cadence::default();
    let mut last: Vec<LastRead> = (0..keys.len()).map(|n| read(NOW, n < running)).collect();
    for key in &keys {
        cadence.answered(key, HOST, quota, NOW);
    }
    let (mut reads, mut longest) = (0, 0.0_f64);
    for sweep in 1..=120 {
        let now = NOW + f64::from(sweep) * SWEEP_MS;
        cadence.begin_sweep(
            keys.iter()
                .zip(&last)
                .map(|(key, last)| waiting(key, Some(last))),
        );
        for (key, last) in keys.iter().zip(&mut last) {
            match cadence.ask(&waiting(key, Some(last)), now, NO_CHECKS_MS) {
                Ask::Fingerprint => {
                    longest = longest.max(now - last.at);
                    last.at = now;
                    cadence.answered(key, HOST, quota, now);
                    reads += 1;
                }
                Ask::Changes { known: None } => {
                    // Its first tag, read together with a fingerprint.
                    assert!(cadence.told(key, &json!({ "changed": true, "etag": "1" })));
                    cadence.answered(key, HOST, quota, now);
                    last.at = now;
                }
                Ask::Changes { known: Some(_) } => {
                    assert!(!cadence.told(key, &json!({ "changed": false })));
                }
                Ask::Nothing => {}
                Ask::Paused => panic!("no rate limit was reached"),
            }
        }
    }
    (reads, longest)
}

#[test]
fn invariant_fingerprints_keep_to_a_share_of_the_quota_and_never_fall_behind_the_slow_sweeps() {
    let slow = SLOW_SWEEPS as f64 * SWEEP_MS;
    for running in 0..=40 {
        for quiet in [0, 1, 7] {
            let (reads, longest) = an_hour(running, quiet, PLENTY);
            // 480 an hour for groups with checks running, or as many as every two minutes takes.
            let most = (120 * running).min(480).max(30 * running) + 30 * quiet;
            assert!(reads <= most, "{running} {quiet}: {reads} of {most}");
            assert!(longest <= slow, "{running} {quiet}: {longest}");
        }
    }
    // Few enough groups with checks running are read every sweep.
    assert_eq!(an_hour(4, 0, PLENTY), (480, SWEEP_MS));
    assert_eq!(an_hour(4, 0, None), (480, SWEEP_MS));
}

#[test]
fn invariant_fingerprints_come_no_more_often_as_the_quota_runs_out() {
    for running in [0, 1, 4, 5, 20] {
        let mut before = usize::MAX;
        for remaining in (0..=5_000).rev().step_by(250) {
            let quota = Some(Quota {
                limit: 5_000,
                remaining,
            });
            let (reads, longest) = an_hour(running, 1, quota);
            assert!(reads <= before, "{running} {remaining}: {reads} > {before}");
            // Scarce quota slows the fingerprints down and never stops them.
            assert!(longest <= 10.0 * SWEEP_MS, "{running} {remaining}");
            before = reads;
        }
    }
    // A host without a limit, or that says it has none, does not divide by it.
    let none = Some(Quota {
        limit: 0,
        remaining: 0,
    });
    assert!(an_hour(1, 0, none).0 > 0);
    assert_eq!(Quota::read(&json!({ "status": "s" })), None);
    assert_eq!(Quota::read(&Value::Null), None);
    assert_eq!(
        Quota::read(&json!({ "quota": { "limit": 5_000, "remaining": 7 } })),
        Some(Quota {
            limit: 5_000,
            remaining: 7
        })
    );
}

#[test]
fn invariant_a_change_the_host_tells_of_is_read_at_once_and_once_more() {
    let last = read(NOW, false);
    let group = waiting("g", Some(&last));
    let mut cadence = Cadence::default();
    cadence.answered("g", HOST, PLENTY, NOW);
    let sweep = |n: usize| NOW + n as f64 * SWEEP_MS;
    // The first tag has no copy to compare with, so the fingerprint is read with it.
    assert_eq!(cadence.ask(&group, sweep(1), NO_CHECKS_MS), changes(None));
    assert!(cadence.told("g", &json!({ "changed": true, "etag": "W/\"1\"" })));
    cadence.answered("g", HOST, PLENTY, sweep(1));
    let tagged = changes(Some("W/\"1\""));
    assert_eq!(cadence.ask(&group, sweep(2), NO_CHECKS_MS), tagged);
    assert!(!cadence.told("g", &json!({ "changed": false })));
    assert_eq!(cadence.ask(&group, sweep(3), NO_CHECKS_MS), tagged);
    assert!(cadence.told("g", &json!({ "changed": true, "etag": "W/\"2\"" })));
    // A rate limit in between answers nothing, so both fingerprints are still owed after it.
    cadence.limited(HOST, None, sweep(3));
    assert_eq!(cadence.ask(&group, sweep(4), NO_CHECKS_MS), Ask::Paused);
    for n in [7, 8] {
        assert_eq!(
            cadence.ask(&group, sweep(n), NO_CHECKS_MS),
            Ask::Fingerprint
        );
        cadence.answered("g", HOST, None, sweep(n));
    }
    let tagged = changes(Some("W/\"2\""));
    assert_eq!(cadence.ask(&group, sweep(9), NO_CHECKS_MS), tagged);
}

#[test]
fn invariant_a_host_that_does_not_tell_of_changes_is_read_like_one_with_checks_running() {
    for answer in [Value::Null, json!({ "changed": true })] {
        let last = read(NOW, false);
        let group = waiting("g", Some(&last));
        let mut cadence = Cadence::default();
        cadence.answered("g", HOST, PLENTY, NOW);
        assert!(!cadence.told("g", &answer));
        cadence.begin_sweep([group.clone()]);
        let next = NOW + SWEEP_MS;
        assert_eq!(cadence.ask(&group, next, NO_CHECKS_MS), Ask::Fingerprint);
        // It is not asked again, also once there are too many to read every sweep.
        let keys: Vec<String> = (0..20).map(|n| format!("g{n}")).collect();
        for key in &keys {
            cadence.answered(key, HOST, PLENTY, NOW);
            assert!(!cadence.told(key, &answer));
        }
        cadence.begin_sweep(keys.iter().map(|key| waiting(key, Some(&last))));
        let group = waiting(&keys[0], Some(&last));
        assert_eq!(cadence.ask(&group, next, NO_CHECKS_MS), Ask::Nothing);
    }
}

#[test]
fn invariant_a_rate_limit_pauses_its_host_alone_and_not_for_good() {
    let mut draw = Draw::new(0x5EED_1530);
    for _ in 0..CASES {
        let last = read(NOW, draw.below(2) == 0);
        let group = Waiting {
            at_once: draw.below(2) == 0,
            ..waiting("g", (draw.below(3) != 0).then_some(&last))
        };
        let mut cadence = Cadence::default();
        let retry_at = *draw.pick(&[
            None,
            Some(NOW - 1_000.0),
            Some(NOW + 45_000.0),
            Some(NOW + 3_600_000.0),
        ]);
        cadence.limited(HOST, retry_at, NOW);
        let until = retry_at.map_or(NOW + 120_000.0, |at| at.min(NOW + 600_000.0));
        let after = NOW + draw.below(30) as f64 * SWEEP_MS;
        let ask = cadence.ask(&group, after, NO_CHECKS_MS);
        assert_eq!(ask == Ask::Paused, until > after, "{retry_at:?} {after}");
        // A clock set back an hour does not stretch the pause by it.
        let ask = cadence.ask(&group, NOW - 3_600_000.0, NO_CHECKS_MS);
        assert_ne!(ask, Ask::Paused, "{retry_at:?}");
        let other = Waiting {
            host: "git.example.com",
            ..group
        };
        assert_ne!(cadence.ask(&other, NOW, NO_CHECKS_MS), Ask::Paused);
    }
    // One on the other question leaves the fingerprints as they were.
    let last = read(NOW, false);
    let group = waiting("g", Some(&last));
    let mut cadence = Cadence::default();
    cadence.answered("g", HOST, PLENTY, NOW);
    cadence.changes_limited(HOST, Some(NOW + 3_600_000.0), NOW);
    for n in 1..SLOW_SWEEPS {
        let now = NOW + n as f64 * SWEEP_MS;
        assert_eq!(cadence.ask(&group, now, NO_CHECKS_MS), Ask::Nothing);
    }
    let slow = NOW + SLOW_SWEEPS as f64 * SWEEP_MS;
    assert_eq!(cadence.ask(&group, slow, NO_CHECKS_MS), Ask::Fingerprint);
}

#[test]
fn invariant_a_group_whose_read_failed_waits_for_a_slow_sweep_and_an_unread_one_does_not_wait() {
    let mut cadence = Cadence::default();
    let failed = waiting("g", None);
    assert_eq!(cadence.ask(&failed, NOW, NO_CHECKS_MS), Ask::Fingerprint);
    cadence.answered("g", HOST, PLENTY, NOW);
    for n in 1..SLOW_SWEEPS {
        let now = NOW + n as f64 * SWEEP_MS;
        assert_eq!(cadence.ask(&failed, now, NO_CHECKS_MS), Ask::Nothing);
        // Unless something waits for this very read.
        let at_once = Waiting {
            at_once: true,
            ..failed.clone()
        };
        assert_eq!(cadence.ask(&at_once, now, NO_CHECKS_MS), Ask::Fingerprint);
    }
    let slow = NOW + SLOW_SWEEPS as f64 * SWEEP_MS;
    assert_eq!(cadence.ask(&failed, slow, NO_CHECKS_MS), Ask::Fingerprint);
    // A group no thread watches anymore is forgotten, so watching it again reads at once.
    cadence.begin_sweep([]);
    assert_eq!(cadence.ask(&failed, NOW, NO_CHECKS_MS), Ask::Fingerprint);
}

#[test]
fn invariant_what_the_server_already_knows_moved_is_read_at_the_next_sweep() {
    let next = NOW + SWEEP_MS;
    let quiet = read(NOW, false);
    let mut cadence = Cadence::default();
    cadence.answered("g", HOST, PLENTY, NOW);
    let group = waiting("g", Some(&quiet));
    assert_eq!(cadence.ask(&group, next, NO_CHECKS_MS), changes(None));
    let watch = |key: &str, checks_pending, checks_awaited_since| ReadWatch {
        key: key.to_owned(),
        checks_pending,
        checks_awaited_since,
    };
    let long_ago = tern_server_wire::time::iso((NOW - NO_CHECKS_MS) as i64);
    for moved in [
        // The sync saw it merge, or saw anything else of it change.
        Waiting {
            merged: true,
            ..group.clone()
        },
        Waiting {
            fingerprint: "other",
            ..group.clone()
        },
        // A second watch, a push that cleared the answer, and the no-checks deadline.
        Waiting {
            watches: vec![watch("t b", Some(false), None)],
            ..group.clone()
        },
        Waiting {
            watches: vec![watch("t a", None, None)],
            ..group.clone()
        },
        Waiting {
            watches: vec![watch("t a", Some(true), Some(&long_ago))],
            ..group.clone()
        },
    ] {
        let ask = cadence.ask(&moved, next, NO_CHECKS_MS);
        assert_eq!(ask, Ask::Fingerprint, "{moved:?}");
    }
    // Comments that came right after others wait for the slow sweep and no longer.
    let waits = LastRead {
        remarks_waiting: true,
        ..quiet
    };
    let group = waiting("g", Some(&waits));
    assert_eq!(cadence.ask(&group, next, NO_CHECKS_MS), changes(None));
    let slow = NOW + SLOW_SWEEPS as f64 * SWEEP_MS;
    cadence.answered("g", HOST, PLENTY, slow - SWEEP_MS);
    assert_eq!(cadence.ask(&group, slow, NO_CHECKS_MS), Ask::Fingerprint);
}

#[test]
fn invariant_a_sweep_counts_when_it_is_a_little_early_and_a_clock_set_back_holds_nothing() {
    for sweeps in 1..=10 {
        let whole = sweeps as f64 * SWEEP_MS;
        assert!(sweeps_passed(sweeps, NOW, NOW + whole));
        assert!(sweeps_passed(sweeps, NOW, NOW + whole - 20.0));
        assert!(!sweeps_passed(sweeps, NOW, NOW + whole - SWEEP_MS));
        assert!(sweeps_passed(sweeps, NOW, NOW - 3_600_000.0));
    }
}
