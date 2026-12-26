//! Invariants for `threads::pull_request_watch`: a watch the last read did not see reads
//! everything, a read of comments always reads the detail, a quiet group waits out its reread,
//! what no fingerprint covers and comments after comments wait for a slow sweep, and a due check
//! deadline reads the detail; a landed read keeps when remarks were last read, how completely and
//! which ones, so remarks it did not read stay owed; a failed detail read waits out a rate limit, keeps a watch through transport
//! failures and gives up only at the limit, naming the host's instruction only when the host is
//! unusable; cached tails are reused only while nothing they cover changed and a page comment read
//! twice is kept once; a merge or close counts as the agent's while it runs and, when it ended,
//! until the read at its end; a synced watch reads at once only when no watch of it lived; and a
//! pass's wakes go out once per thread, in order; a pass reads only the visible watched links it
//! names and groups each watch once by project and pull request; and a watch whose remarks ran
//! out ends keeping what the pass saw. What a pass does with a watch it evaluated or could not read
//! is in `pull_request_passes`.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use tern_server_projection_model::pull_requests::Key;

use super::{CASES, Draw};
use crate::threads::pull_request_cadence::{SLOW_SWEEPS, sweeps_passed};
use crate::threads::pull_request_sync::LinkedThread;
use crate::threads::pull_request_watch::{
    AgentEnds, DetailFailure, FINGERPRINT_REREAD_MS, Failure, Fingerprint, Landed, LastRead,
    QUIET_REREAD_MS, READ_FAILURE_LIMIT, ReadPlan, ReadWatch, Tail, Tails, by_thread,
    detail_failure, ends_without_read, fresh_tails, give_up, gives_up, group_fingerprint,
    group_key, group_targets, held_watch, keep_page_comment, life_key, plan_read, reusable_tails,
    sort_remarks, tail_complete, unread_watches, watch_key, watched_link,
};

/// 2026-12-06T12:00:00.000Z.
const NOW: f64 = 1_796_558_400_000.0;
const NO_CHECKS_MS: f64 = 15.0 * 60_000.0;
const WATCHES: &[&str] = &["t1 a", "t1 b", "t2 a"];
const TEXTS: &[Option<&str>] = &[None, Some("x"), Some("y")];

fn watches<'a>(draw: &mut Draw, since: &'a [String]) -> Vec<ReadWatch<'a>> {
    let keys: Vec<&str> = WATCHES
        .iter()
        .copied()
        .filter(|_| draw.below(3) != 0)
        .collect();
    keys.into_iter()
        .map(|key| ReadWatch {
            key: key.to_owned(),
            checks_pending: *draw.pick(&[None, Some(true), Some(false)]),
            checks_awaited_since: match draw.below(3) {
                0 => Some(draw.pick(since).as_str()),
                _ => None,
            },
        })
        .collect()
}

fn awaited_since() -> Vec<String> {
    [0.0, 10.0, 15.0, 20.0]
        .iter()
        .map(|minutes| tern_server_wire::time::iso((NOW - minutes * 60_000.0) as i64))
        .chain(["not a time".to_owned()])
        .collect()
}

fn last_read(draw: &mut Draw) -> LastRead {
    LastRead {
        at: NOW - draw.below(40) as f64 * 60_000.0,
        detail_at: NOW - draw.below(10) as f64 * 30_000.0,
        fingerprint: draw.pick(&["", "a", "b"]).to_string(),
        in_flight: draw.below(2) == 0,
        remarks_complete: draw.below(3) != 0,
        remarks_waiting: draw.below(3) == 0,
        watches: WATCHES
            .iter()
            .filter(|_| draw.below(4) != 0)
            .map(|key| (*key).to_owned())
            .collect(),
        status: draw.pick(TEXTS).map(str::to_owned),
        remarks: draw.pick(TEXTS).map(str::to_owned),
    }
}

fn fingerprint(draw: &mut Draw) -> Option<Fingerprint> {
    (draw.below(3) != 0).then(|| Fingerprint {
        status: draw.pick(TEXTS).map(str::to_owned),
        remarks: draw.pick(TEXTS).map(str::to_owned),
        covers_detail: draw.below(2) == 0,
    })
}

#[test]
fn invariant_a_watch_the_last_read_did_not_see_reads_everything_and_fresh_tails() {
    let since = awaited_since();
    let mut draw = Draw::new(0x5EED_2311);
    for _ in 0..CASES {
        let watches = watches(&mut draw, &since);
        let last = (draw.below(4) != 0).then(|| last_read(&mut draw));
        let fingerprint = fingerprint(&mut draw);
        let unseen = last.as_ref().is_none_or(|last| {
            watches
                .iter()
                .any(|watch| !last.watches.contains(&watch.key))
        });
        let plan = plan_read(
            &watches,
            last.as_ref(),
            fingerprint.as_ref(),
            "a",
            NOW,
            NO_CHECKS_MS,
        );
        let case = format!("{watches:?} {last:?} {fingerprint:?}");
        if unseen {
            assert_eq!(
                plan,
                ReadPlan {
                    detail: true,
                    activity: true
                },
                "{case}"
            );
            assert!(
                fresh_tails(&watches, last.as_ref(), fingerprint.as_ref()),
                "{case}"
            );
        }
        // Comments are never read without the detail they belong to.
        assert!(!plan.activity || plan.detail, "{case}");
        // Changed host remarks need every tail again.
        if let (Some(last), Some(fingerprint)) = (&last, &fingerprint)
            && last.remarks != fingerprint.remarks
        {
            assert!(
                fresh_tails(&watches, Some(last), Some(fingerprint)),
                "{case}"
            );
        }
        if !unseen
            && fingerprint
                .as_ref()
                .is_none_or(|fingerprint| last.as_ref().unwrap().remarks == fingerprint.remarks)
        {
            assert!(
                !fresh_tails(&watches, last.as_ref(), fingerprint.as_ref()),
                "{case}"
            );
        }
    }
}

#[test]
fn invariant_a_quiet_group_waits_out_its_reread_and_a_due_check_reads_the_detail() {
    let since = awaited_since();
    let mut draw = Draw::new(0x5EED_2312);
    for _ in 0..CASES {
        let watches = watches(&mut draw, &since);
        let mut last = last_read(&mut draw);
        last.watches = WATCHES.iter().map(|key| (*key).to_owned()).collect();
        let fingerprint = fingerprint(&mut draw);
        let group_fingerprint = *draw.pick(&["", "a", "b"]);
        let plan = plan_read(
            &watches,
            Some(&last),
            fingerprint.as_ref(),
            group_fingerprint,
            NOW,
            NO_CHECKS_MS,
        );
        let case = format!("{watches:?} {last:?} {fingerprint:?} {group_fingerprint}");
        let checks_due = watches.iter().any(|watch| {
            watch.checks_pending.is_none()
                || watch.checks_awaited_since.is_some_and(|since| {
                    tern_server_wire::time::parse_millis(since)
                        .is_some_and(|at| NOW - at as f64 >= NO_CHECKS_MS)
                })
        });
        if checks_due {
            assert!(plan.detail, "{case}");
        }
        let (reread, changed, since) = match &fingerprint {
            None => (
                QUIET_REREAD_MS,
                last.in_flight || last.fingerprint != group_fingerprint,
                last.detail_at,
            ),
            Some(fingerprint) => (
                FINGERPRINT_REREAD_MS,
                last.remarks != fingerprint.remarks,
                last.at,
            ),
        };
        let activity = sweeps_passed(SLOW_SWEEPS, since, NOW)
            && (changed || !last.remarks_complete || NOW - last.at >= reread);
        assert_eq!(plan.activity, activity, "{case}");
        let quiet = match &fingerprint {
            None => !activity,
            Some(fingerprint) => {
                !activity
                    && last.status == fingerprint.status
                    && !(last.in_flight
                        && !fingerprint.covers_detail
                        && sweeps_passed(SLOW_SWEEPS, last.detail_at, NOW))
            }
        };
        assert_eq!(plan.detail, !quiet || checks_due, "{case}");
    }
}

#[test]
fn invariant_a_landed_read_keeps_when_and_which_remarks_were_last_read() {
    let mut draw = Draw::new(0x5EED_2313);
    for _ in 0..CASES {
        let last = (draw.below(3) != 0).then(|| last_read(&mut draw));
        let fingerprint = fingerprint(&mut draw);
        let plan = ReadPlan {
            detail: true,
            activity: draw.below(2) == 0,
        };
        let checks: Vec<Value> = (0..draw.below(3))
            .map(|_| json!({ "status": draw.pick(&["pending", "completed"]) }))
            .collect();
        let detail = json!({
            "mergeability": draw.pick(&["unknown", "mergeable", "conflicting"]),
            "checks": checks,
        });
        let tails_fetched_at = (draw.below(2) == 0).then_some(NOW - 5_000.0);
        let remarks_read = draw.below(2) == 0;
        let watches: HashSet<String> = HashSet::from(["t1 a".to_owned()]);
        let read = LastRead::after(
            last.as_ref(),
            Landed {
                plan,
                now: NOW,
                tails_fetched_at,
                fingerprint: fingerprint.as_ref(),
                group_fingerprint: "g",
                watches: watches.clone(),
                detail: &detail,
                remarks_read,
            },
        );
        let case = format!("{last:?} {plan:?} {detail} {tails_fetched_at:?} {remarks_read}");
        match &last {
            Some(last) if !plan.activity => {
                assert_eq!(read.at, last.at, "{case}");
                assert_eq!(read.remarks_complete, last.remarks_complete, "{case}");
            }
            _ => {
                assert_eq!(read.at, tails_fetched_at.unwrap_or(NOW), "{case}");
                assert_eq!(
                    read.remarks_complete,
                    plan.activity && remarks_read,
                    "{case}"
                );
            }
        }
        let in_flight = detail["mergeability"] == "unknown"
            || detail["checks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|check| check["status"] == "pending");
        assert_eq!(read.in_flight, in_flight, "{case}");
        assert_eq!(read.detail_at, NOW, "{case}");
        assert_eq!(read.fingerprint, "g");
        assert_eq!(read.watches, watches);
        let (status, says) = fingerprint
            .clone()
            .map_or((None, None), |f| (f.status, f.remarks));
        assert_eq!(read.status, status, "{case}");
        // Remarks the fingerprint names and no activity read answered are still owed.
        let remarks = match &last {
            Some(last) if !plan.activity => last.remarks.clone(),
            _ => says.clone(),
        };
        assert_eq!(read.remarks, remarks, "{case}");
        let waiting = fingerprint.is_some() && remarks != says;
        assert_eq!(read.remarks_waiting, waiting, "{case}");
        if let Some(fingerprint) = &fingerprint {
            let mut later = read.clone();
            later.unchanged(fingerprint, "h");
            assert_eq!(later.fingerprint, "h");
            assert_eq!(later.remarks_waiting, waiting, "{case}");
            let plan = plan_read(
                &[],
                Some(&later),
                Some(fingerprint),
                "h",
                read.at + QUIET_REREAD_MS,
                NO_CHECKS_MS,
            );
            assert!(plan.activity || !waiting, "{case}");
        }
    }
}

#[test]
fn invariant_a_failed_detail_read_gives_up_only_at_the_limit_and_names_only_an_unusable_host() {
    const TAGS: &[&str] = &[
        "",
        "PullRequestOperationError",
        "PullRequestUnavailableError",
    ];
    const REASONS: &[Option<&str>] = &[
        None,
        Some("not-found"),
        Some("provider-unsupported"),
        Some("unauthenticated"),
    ];
    const PROVIDER_REASONS: &[Option<&str>] = &[None, Some("rate-limited"), Some("failed")];
    for tag in TAGS {
        for reason in REASONS {
            for provider_reason in PROVIDER_REASONS {
                let failure = Failure {
                    tag,
                    reason: *reason,
                    provider_reason: *provider_reason,
                    message: "Install the app on the host.",
                };
                let case = format!("{failure:?}");
                let operation = *tag == "PullRequestOperationError";
                let expected = if operation && *provider_reason == Some("rate-limited") {
                    DetailFailure::Wait
                } else if (operation && *provider_reason == Some("failed")) || tag.is_empty() {
                    DetailFailure::Keep
                } else {
                    DetailFailure::Count
                };
                assert_eq!(detail_failure(&failure), expected, "{case}");
                assert_eq!(
                    failure.rate_limited(),
                    expected == DetailFailure::Wait,
                    "{case}"
                );
                let (text, notification) = give_up("tern", 7, "https://x/7", &failure);
                let unusable = *tag == "PullRequestUnavailableError"
                    && *reason != Some("provider-unsupported");
                assert_eq!(text.contains(failure.message), unusable, "{case}");
                assert_eq!(
                    text.contains(&format!("{READ_FAILURE_LIMIT} times in a row")),
                    !unusable,
                    "{case}"
                );
                assert!(text.contains("#7 (https://x/7)"), "{case}");
                assert_eq!(notification["outcome"], "failed");
                assert_eq!(notification["source"]["kind"], "monitor");
                assert!(
                    notification["summary"]
                        .as_str()
                        .unwrap()
                        .starts_with("#7: stopped watching, ")
                );
            }
        }
    }
    for failures in 0..2 * READ_FAILURE_LIMIT {
        assert_eq!(gives_up(failures), failures >= READ_FAILURE_LIMIT);
    }
}

fn thread_value(draw: &mut Draw, id: &str) -> Value {
    json!({
        "id": id,
        "commentCount": draw.below(4),
        "nextCommentsCursor": if draw.below(3) == 0 { Value::Null } else { json!("c") },
        "comments": (0..draw.below(3)).map(|_| json!({})).collect::<Vec<_>>(),
        "path": "src/lib.rs",
    })
}

#[test]
fn invariant_cached_tails_are_reused_only_while_nothing_they_cover_changed() {
    let mut draw = Draw::new(0x5EED_2314);
    for _ in 0..CASES {
        let ids: Vec<&str> = ["r1", "r2", "r3"]
            .into_iter()
            .filter(|_| draw.below(3) != 0)
            .collect();
        let threads: Vec<Value> = ids
            .into_iter()
            .map(|id| thread_value(&mut draw, id))
            .collect();
        let paginated: Vec<&Value> = threads
            .iter()
            .filter(|thread| !thread["nextCommentsCursor"].is_null())
            .collect();
        let mut tails: HashMap<String, Tail> = HashMap::new();
        for thread in &paginated {
            if draw.below(5) != 0 {
                let count = thread["commentCount"].as_u64().unwrap();
                let count = if draw.below(4) == 0 { count + 1 } else { count };
                tails.insert(
                    thread["id"].as_str().unwrap().to_owned(),
                    Tail {
                        count,
                        comments: Vec::new(),
                    },
                );
            }
        }
        if draw.below(5) == 0 {
            tails.insert(
                "gone".into(),
                Tail {
                    count: 0,
                    comments: Vec::new(),
                },
            );
        }
        let cached = (draw.below(4) != 0).then(|| Tails {
            fetched_at: NOW - draw.below(40) as f64 * 60_000.0,
            visible_through: *draw.pick(&[1.0, 2.0]),
            tails,
        });
        let reread_ms = *draw.pick(&[QUIET_REREAD_MS, FINGERPRINT_REREAD_MS]);
        let visible_through = *draw.pick(&[1.0, 2.0]);
        let reused = reusable_tails(cached.as_ref(), NOW, reread_ms, visible_through, &paginated);
        let case = format!("{cached:?} {threads:?} {reread_ms} {visible_through}");
        let Some(cached) = cached else {
            assert!(reused.is_none(), "{case}");
            continue;
        };
        let unchanged = NOW - cached.fetched_at < reread_ms
            && cached.visible_through == visible_through
            && cached.tails.len() == paginated.len()
            && paginated.iter().all(|thread| {
                cached
                    .tails
                    .get(thread["id"].as_str().unwrap())
                    .map(|tail| tail.count)
                    == thread["commentCount"].as_u64()
            });
        match reused {
            Some((at, tails)) => {
                assert!(unchanged, "{case}");
                assert_eq!(at, cached.fetched_at);
                assert_eq!(tails, cached.tails);
            }
            None => assert!(!unchanged, "{case}"),
        }
    }
}

#[test]
fn invariant_a_page_comment_read_twice_is_kept_once_in_its_place() {
    let mut draw = Draw::new(0x5EED_2315);
    for _ in 0..CASES {
        let thread = json!({ "path": draw.pick(&["a.rs", "b.rs"]) });
        let mut read: Vec<(String, Value)> = Vec::new();
        let mut order: Vec<String> = Vec::new();
        let mut latest: HashMap<String, u64> = HashMap::new();
        for version in 0..draw.below(12) as u64 {
            let id = format!("c{}", draw.below(4));
            let comment = json!({ "id": id, "body": version, "kind": "comment" });
            keep_page_comment(&mut read, &thread, &comment);
            if !order.contains(&id) {
                order.push(id.clone());
            }
            latest.insert(id, version);
        }
        let ids: Vec<String> = read.iter().map(|(id, _)| id.clone()).collect();
        assert_eq!(ids, order);
        for (id, comment) in &read {
            assert_eq!(comment["id"], json!(id));
            assert_eq!(comment["body"], json!(latest[id]));
            assert_eq!(comment["kind"], "review-comment");
            assert_eq!(comment["path"], thread["path"]);
            assert!(comment["reviewState"].is_null());
        }
    }
}

#[test]
fn invariant_a_tail_is_complete_only_when_it_accounts_for_every_comment() {
    let mut draw = Draw::new(0x5EED_2316);
    for _ in 0..CASES {
        let thread = thread_value(&mut draw, "r1");
        let (read, hidden) = (draw.below(3), draw.below(3) as u64);
        let shown = thread["comments"].as_array().unwrap().len() as u64;
        let count = thread["commentCount"].as_u64().unwrap();
        assert_eq!(
            tail_complete(&thread, read, hidden),
            shown + read as u64 + hidden >= count,
            "{thread} {read} {hidden}"
        );
    }
    let mut remarks: Vec<Value> = ["b", "a", "c", "a"]
        .iter()
        .enumerate()
        .map(|(at, created)| json!({ "createdAt": created, "at": at }))
        .collect();
    sort_remarks(&mut remarks);
    let order: Vec<(String, u64)> = remarks
        .iter()
        .map(|remark| {
            (
                remark["createdAt"].as_str().unwrap().to_owned(),
                remark["at"].as_u64().unwrap(),
            )
        })
        .collect();
    // Oldest first; remarks written at once keep the host's order.
    assert_eq!(
        order,
        [("a", 1), ("a", 3), ("b", 0), ("c", 2)].map(|(at, index)| (at.to_owned(), index))
    );
}

#[derive(Debug, Clone)]
enum AgentEvent {
    Command {
        thread: &'static str,
        item: &'static str,
        named: Option<Vec<u64>>,
        active: bool,
    },
    Done(&'static str, &'static str),
    RunEnded(&'static str),
}

#[test]
fn invariant_a_merge_or_close_is_the_agents_while_it_runs_and_until_the_read_at_its_end() {
    const THREADS: &[&str] = &["t1", "t2"];
    const ITEMS: &[&str] = &["i1", "i2", "i3"];
    let mut draw = Draw::new(0x5EED_2317);
    for _ in 0..CASES {
        let mut ends = AgentEnds::default();
        // What counts: per thread, per item, the numbers named.
        let mut counting: HashMap<&str, HashMap<&str, Option<Vec<u64>>>> = HashMap::new();
        let mut finished: HashSet<&str> = HashSet::new();
        let mut events: Vec<AgentEvent> = Vec::new();
        for _ in 0..draw.below(16) {
            let thread = *draw.pick(THREADS);
            let item = *draw.pick(ITEMS);
            let event = match draw.below(4) {
                0 => AgentEvent::Done(thread, item),
                1 => AgentEvent::RunEnded(thread),
                _ => AgentEvent::Command {
                    thread,
                    item,
                    named: (draw.below(3) != 0).then(|| {
                        (0..draw.below(3))
                            .map(|_| 1 + draw.below(3) as u64)
                            .collect()
                    }),
                    active: draw.below(2) == 0,
                },
            };
            events.push(event.clone());
            match event {
                AgentEvent::Command {
                    thread,
                    item,
                    named,
                    active,
                } => {
                    let ended = ends.command(
                        thread,
                        item,
                        named.clone().map(|numbers| numbers.into_iter().collect()),
                        active,
                    );
                    let expected = !finished.contains(item) && !active;
                    assert_eq!(ended, expected, "{events:?}");
                    if !finished.contains(item) {
                        counting.entry(thread).or_default().insert(item, named);
                        if !active {
                            finished.insert(item);
                        }
                    }
                }
                AgentEvent::Done(thread, item) => {
                    ends.done(thread, item);
                    if let Some(items) = counting.get_mut(thread) {
                        items.remove(item);
                    }
                }
                AgentEvent::RunEnded(thread) => {
                    ends.run_ended(thread);
                    if let Some(items) = counting.get_mut(thread) {
                        items.retain(|item, _| finished.contains(item));
                    }
                }
            }
            for thread in THREADS {
                for number in 1..4 {
                    let expected = counting.get(thread).is_some_and(|items| {
                        items.values().any(|named| {
                            named
                                .as_ref()
                                .is_none_or(|numbers| numbers.contains(&number))
                        })
                    });
                    assert_eq!(
                        ends.ended_by_agent(thread, number),
                        expected,
                        "{thread} #{number} after {events:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn invariant_a_synced_watch_reads_at_once_only_when_no_watch_of_it_lived() {
    let mut draw = Draw::new(0x5EED_2318);
    for _ in 0..CASES {
        let links: Vec<Value> = (0..draw.below(6))
            .map(|_| {
                let mut link = json!({
                    "host": "github.com",
                    "repository": "o/r",
                    "number": 1 + draw.below(3),
                    "source": draw.pick(&["manual", "stack-dismissed"]),
                });
                if draw.below(4) != 0 {
                    link["watch"] = json!({ "startedAt": draw.pick(&["s1", "s2"]) });
                }
                link
            })
            .collect();
        let payload = json!({ "pullRequests": links });
        let lived: HashSet<String> = (1..4)
            .flat_map(|number| ["s1", "s2"].map(|started| (number, started)))
            .filter(|_| draw.below(3) == 0)
            .map(|(number, started)| {
                let key = Key {
                    host: "github.com".into(),
                    repository: "o/r".into(),
                    number,
                };
                life_key("t1", &key, started)
            })
            .collect();
        let unread = unread_watches("t1", &payload, |life| lived.contains(life));
        let mut expected: Vec<String> = Vec::new();
        for link in &links {
            let Some(started) = link["watch"]["startedAt"].as_str() else {
                continue;
            };
            let key = Key::of(link).unwrap();
            if link["source"] != "stack-dismissed"
                && !lived.contains(&life_key("t1", &key, started))
                && !expected.contains(&key.text())
            {
                expected.push(key.text());
            }
        }
        assert_eq!(unread, expected, "{payload} {lived:?}");
    }
}

#[test]
fn invariant_a_passes_wakes_go_out_once_per_thread_in_order() {
    let mut draw = Draw::new(0x5EED_2319);
    for _ in 0..CASES {
        let items: Vec<(String, usize)> = (0..draw.below(10))
            .map(|at| (draw.pick(&["t1", "t2", "t3"]).to_string(), at))
            .collect();
        let threads = by_thread(items.clone(), |(thread, _)| thread);
        let mut seen: Vec<&String> = Vec::new();
        for (thread, _) in &items {
            if !seen.contains(&thread) {
                seen.push(thread);
            }
        }
        assert_eq!(threads.len(), seen.len(), "{items:?}");
        for (group, thread) in threads.iter().zip(seen) {
            let expected: Vec<&(String, usize)> =
                items.iter().filter(|(of, _)| of == thread).collect();
            assert_eq!(group.iter().collect::<Vec<_>>(), expected, "{items:?}");
        }
    }
}

#[test]
fn invariant_settled_and_subagent_threads_end_their_watches_without_a_read() {
    for settled in [false, true] {
        for subagent in [false, true] {
            let thread = LinkedThread {
                id: "t1".into(),
                project_id: "p1".into(),
                subagent,
                settled,
                pull_requests: Vec::new(),
            };
            let expected = if settled {
                Some("settled")
            } else if subagent {
                Some("subagent")
            } else {
                None
            };
            assert_eq!(ends_without_read(&thread), expected);
        }
    }
    // A group's fingerprint does not depend on its links' order or repeats.
    let links = [
        json!({ "snapshot": { "state": "open", "isDraft": false } }),
        json!({ "snapshot": null }),
        json!({ "snapshot": { "state": "open", "isDraft": false } }),
    ];
    let reversed: Vec<&Value> = links.iter().rev().collect();
    assert_eq!(group_fingerprint(&links), group_fingerprint(reversed));
    assert_eq!(
        group_fingerprint(&links),
        format!("\nopen{}false", " ".repeat(6))
    );
    assert_ne!(watch_key("t1", "a"), watch_key("t2", "a"));
}

#[test]
fn invariant_a_pass_reads_only_the_visible_watched_links_it_names() {
    let mut draw = Draw::new(0x5EED_231A);
    for _ in 0..CASES {
        let mut link = json!({
            "host": "github.com",
            "repository": *draw.pick(&["o/r", "o/s"]),
            "number": 1 + draw.below(3),
            "source": *draw.pick(&["manual", "stack-dismissed"]),
        });
        match draw.below(4) {
            0 => {}
            1 => link["watch"] = Value::Null,
            2 => link["watch"] = json!("started"),
            _ => link["watch"] = json!({ "startedAt": "s1" }),
        }
        if draw.below(8) == 0 {
            link["number"] = json!("one");
        }
        let changed = *draw.pick(&[None, Some("github.com/o/r#1"), Some("github.com/o/s#2")]);
        let key = Key::of(&link);
        let expected = link["source"] != "stack-dismissed"
            && link["watch"].is_object()
            && key
                .as_ref()
                .is_some_and(|key| changed.is_none_or(|changed| key.text() == changed));
        match watched_link(&link, changed) {
            Some((read, watch)) => {
                assert!(expected, "{link} {changed:?}");
                assert_eq!(Some(&read), key.as_ref());
                assert_eq!(watch, &link["watch"]);
            }
            None => assert!(!expected, "{link} {changed:?}"),
        }
    }
}

#[test]
fn invariant_a_pass_groups_each_watch_once_by_project_and_pull_request() {
    let mut draw = Draw::new(0x5EED_231B);
    for _ in 0..CASES {
        let targets: Vec<(LinkedThread, String, usize)> = (0..draw.below(10))
            .map(|at| {
                let thread = LinkedThread {
                    id: draw.pick(&["t1", "t2"]).to_string(),
                    project_id: draw.pick(&["p1", "p2"]).to_string(),
                    subagent: draw.below(5) == 0,
                    settled: draw.below(5) == 0,
                    pull_requests: Vec::new(),
                };
                (thread, draw.pick(&["a#1", "a#2"]).to_string(), at)
            })
            .collect();
        let grouped = group_targets(targets.clone(), |(thread, pull_request, _)| {
            (thread, pull_request.clone())
        });
        // Each watch is either read in its group or ends without a read, once.
        let mut seen: Vec<usize> = grouped
            .groups
            .iter()
            .flat_map(|(_, members)| members.iter().map(|(_, _, at)| *at))
            .chain(grouped.ending.iter().map(|((_, _, at), _)| *at))
            .collect();
        seen.sort_unstable();
        assert_eq!(seen, (0..targets.len()).collect::<Vec<_>>());
        for ((thread, _, _), reason) in &grouped.ending {
            assert_eq!(ends_without_read(thread), Some(*reason));
        }
        let mut keys = HashSet::new();
        let mut order = Vec::new();
        for (key, members) in &grouped.groups {
            assert!(keys.insert(key.clone()), "{key} twice");
            assert!(!members.is_empty());
            for (thread, pull_request, _) in members {
                assert_eq!(ends_without_read(thread), None);
                assert_eq!(*key, group_key(&thread.project_id, pull_request));
            }
            // Members keep the pass's order.
            assert!(members.windows(2).all(|pair| pair[0].2 < pair[1].2));
            order.push(members[0].2);
        }
        // Groups come in the order each first appears.
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
    }
}

#[test]
fn invariant_a_watch_whose_remarks_ran_out_ends_keeping_what_the_pass_saw() {
    let next = json!({ "startedAt": "s1", "wakes": 2 });
    assert_eq!(
        held_watch(next.clone(), true),
        (None, Some(next.clone()), Some("comment-limit"))
    );
    assert_eq!(held_watch(next.clone(), false), (Some(next), None, None));
}
