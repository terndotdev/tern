//! Invariants for what a pass of `threads::pull_request_watch` does with a watch it evaluated or
//! could not read: one with changes always wakes, and one without is written only when something it
//! says moved; only failures in a row, a rate limit aside, give a watch up; a watch's life counts
//! its wakes and reads from when it is first seen until it ends, once; and an agent's merge or close
//! reads every watch of its thread.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use tern_server_projection_model::pull_requests::Key;

use super::{CASES, Draw};
use crate::threads::pull_request_sync::LinkedThread;
use crate::threads::pull_request_watch::{
    FailedRead, Failure, Lives, READ_FAILURE_LIMIT, ReadFailures, Settled, group_key, held_watch,
    life_key, settle_report, watched_groups, watches_equal,
};

/// A watch as `Watch::to_value` writes it, with every field.
fn whole_watch() -> Value {
    json!({
        "startedAt": "2026-12-06T12:00:00.000Z", "headSha": "a", "failedChecks": ["ci"],
        "passed": false, "passedChecks": ["lint"], "owedChecks": ["docs"],
        "awaitingApproval": ["deploy"], "approvalAnnounced": true,
        "remarksThrough": "2026-12-06T12:00:00.000Z", "remarkIds": ["c1"], "conflicting": false,
        "rebaseRequired": false, "mergeQueueRemovalId": null, "wakes": 1,
        "awaitingBaseline": "checks", "checksAwaitedSince": null, "checksPending": true,
        "until": "merged",
    })
}

#[test]
fn invariant_an_evaluated_watch_is_written_only_when_something_it_says_moved() {
    let saved = whole_watch();
    let fields: Vec<String> = saved.as_object().unwrap().keys().cloned().collect();
    // Another value of any field, or none, is another watch.
    for field in &fields {
        let mut other = saved.clone();
        other[field] = json!("moved");
        let mut without = saved.clone();
        without.as_object_mut().unwrap().remove(field);
        for next in [other, without] {
            assert!(!watches_equal(&saved, &next), "{field}");
            assert!(!watches_equal(&next, &saved), "{field}");
            assert_eq!(
                settle_report(false, false, next.clone(), &saved),
                Settled::Record(next),
                "{field}"
            );
        }
    }
    // Except that an absent list is an empty one and an absent announcement is none.
    let mut draw = Draw::new(0x5EED_4711);
    for _ in 0..CASES {
        let mut said = || {
            let mut watch = saved.clone();
            for (field, none) in [
                ("owedChecks", json!([])),
                ("awaitingApproval", json!([])),
                ("approvalAnnounced", json!(false)),
            ] {
                if draw.below(2) == 0 {
                    watch[field] = none;
                } else {
                    watch.as_object_mut().unwrap().remove(field);
                }
            }
            watch
        };
        let (left, right) = (said(), said());
        assert!(watches_equal(&left, &right), "{left} {right}");
        assert_eq!(
            settle_report(false, false, left, &right),
            Settled::Unchanged
        );
    }
    // Changes always wake, even when the watch says the same after them.
    for exhausted in [false, true] {
        let (next, ended_watch, reason) = held_watch(saved.clone(), exhausted);
        assert_eq!(
            settle_report(true, exhausted, saved.clone(), &saved),
            Settled::Hold {
                next,
                ended_watch,
                reason
            }
        );
    }
}

#[test]
fn invariant_only_failures_in_a_row_give_a_watch_up_and_a_rate_limit_is_none() {
    let failure = |tag, provider_reason| Failure {
        tag,
        reason: None,
        provider_reason,
        message: "",
    };
    let limited = failure("PullRequestOperationError", Some("rate-limited"));
    let transport = failure("PullRequestOperationError", Some("failed"));
    let counted = failure("PullRequestUnavailableError", None);
    let mut draw = Draw::new(0x5EED_4712);
    for _ in 0..CASES {
        let mut failures = ReadFailures::default();
        // The failures in a row of each group.
        let mut in_a_row: HashMap<&str, u32> = HashMap::new();
        for _ in 0..draw.below(60) {
            let group = *draw.pick(&["g1", "g2"]);
            match draw.below(24) {
                0 => {
                    failures.clear(group);
                    in_a_row.remove(group);
                }
                1 => {
                    assert_eq!(failures.failed(group, &transport), FailedRead::Keep);
                    in_a_row.remove(group);
                }
                2 => {
                    failures.retain(|key| key == group);
                    in_a_row.retain(|key, _| *key == group);
                }
                3..6 => assert_eq!(failures.failed(group, &limited), FailedRead::Wait),
                _ => {
                    let count = in_a_row.entry(group).or_insert(0);
                    *count += 1;
                    let expected = if *count >= READ_FAILURE_LIMIT {
                        FailedRead::GiveUp
                    } else {
                        FailedRead::Keep
                    };
                    assert_eq!(failures.failed(group, &counted), expected, "{in_a_row:?}");
                }
            }
        }
    }
}

#[test]
fn invariant_a_life_counts_from_when_its_watch_is_first_seen_until_it_ends_once() {
    let key = |number| Key {
        host: "github.com".into(),
        repository: "o/r".into(),
        number,
    };
    let started = "2026-12-06T12:00:00.000Z";
    let mut draw = Draw::new(0x5EED_4713);
    for _ in 0..CASES {
        let mut lives = Lives::default();
        // Per watch, its wakes and reads.
        let mut living: HashMap<u64, (u32, u32)> = HashMap::new();
        for _ in 0..draw.below(20) {
            let number = 1 + draw.below(3) as u64;
            match draw.below(5) {
                0 => {
                    let life = lives.end("t1", &key(number), started);
                    let (wakes, reads) = living.remove(&number).unwrap_or_default();
                    assert_eq!((life.wakes, life.reads), (wakes, reads));
                    assert_eq!(life.pull_request, key(number).text());
                    assert_eq!(life.thread_id, "t1");
                }
                1 => {
                    let present: HashSet<String> =
                        HashSet::from([life_key("t1", &key(number), started)]);
                    let mut stopped: Vec<String> = lives
                        .stopped(&present)
                        .into_iter()
                        .map(|life| life.pull_request)
                        .collect();
                    stopped.sort();
                    let mut expected: Vec<String> = living
                        .keys()
                        .filter(|living| **living != number)
                        .map(|number| key(*number).text())
                        .collect();
                    expected.sort();
                    assert_eq!(stopped, expected);
                    living.retain(|living, _| *living == number);
                }
                2 => {
                    lives.of("t1", &key(number), started).wakes += 1;
                    living.entry(number).or_default().0 += 1;
                }
                3 => {
                    lives.of("t1", &key(number), started).reads += 1;
                    living.entry(number).or_default().1 += 1;
                }
                _ => {
                    lives.of("t1", &key(number), started);
                    living.entry(number).or_default();
                }
            }
            for number in 1..4 {
                assert_eq!(
                    lives.lived(&life_key("t1", &key(number), started)),
                    living.contains_key(&number)
                );
            }
        }
    }
    let life = Lives::default().end("t1", &key(1), started);
    let start = tern_server_wire::time::parse_millis(started).unwrap() as f64;
    assert_eq!(life.minutes(start + 90_000.0), 2.0);
    // A clock set back does not make a life negative.
    assert_eq!(life.minutes(start - 600_000.0), 0.0);
}

#[test]
fn invariant_an_agents_close_reads_every_watch_of_its_thread_in_its_group() {
    let mut draw = Draw::new(0x5EED_4714);
    for _ in 0..CASES {
        let links: Vec<Value> = (0..draw.below(5))
            .map(|_| {
                let mut link = json!({
                    "host": "github.com",
                    "repository": "o/r",
                    "number": 1 + draw.below(3),
                    "source": *draw.pick(&["manual", "stack-dismissed"]),
                });
                if draw.below(3) != 0 {
                    link["watch"] = json!({ "startedAt": "s1" });
                }
                link
            })
            .collect();
        let expected: Vec<(String, String)> = links
            .iter()
            .filter(|link| link["source"] == "manual" && link["watch"].is_object())
            .map(|link| {
                let pull_request = Key::of(link).unwrap().text();
                (group_key("p1", &pull_request), pull_request)
            })
            .collect();
        let thread = LinkedThread {
            id: "t1".into(),
            project_id: "p1".into(),
            subagent: false,
            settled: false,
            pull_requests: links,
        };
        assert_eq!(watched_groups(&[thread]), expected);
    }
}
