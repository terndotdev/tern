//! Invariants for `turns::boundary` and `turns::switch`: the boundary is the latest fresh run
//! that started and no scheduled task sent, and the scheduled check is asked only of a run that
//! would move it; a provider thread predates only a boundary that is set; a message goes back to
//! the newest conversation that passed, else the active one; a switch targets the newest of the
//! thread's own roots past the boundary, takes the target's last delivered run newest first and
//! asks of an attempt only when a run did not complete, and covers exactly the runs that reached a
//! provider after that and up to the latest; the strategy follows the target's native thread; a
//! switch needs a different instance; an instance that cannot take the handoff is named; and a
//! source point carries only references that were read and set.

use serde_json::{Map, Value, json};
use tern_server_wire::time::{iso, parse_millis};

use super::{CASES, Draw};
use crate::turns::boundary::{
    boundary_ordinal, is_fresh, latest_conversation, may_continue, may_move_boundary, predates,
    scheduled_prompt,
};
use crate::turns::switch::{
    covered, is_handoff_source, ordinal_of, source_point, switch, switches, target, target_last,
    unsupported, unsupported_error,
};

type Record = Map<String, Value>;

const THREAD: &str = "t1";
const PROVIDER_THREADS: &[&str] = &["pt1", "pt2", "pt3"];
/// 2026-12-02T08:00:00.000Z.
const NOW: i64 = 1_796_198_400_000;

fn record(value: Value) -> Record {
    match value {
        Value::Object(record) => record,
        _ => Map::new(),
    }
}

/// A thread's runs in ordinal order, with every status a run takes and the fields a switch reads.
fn runs(draw: &mut Draw) -> Vec<Record> {
    let mut ordinal = 0;
    (0..draw.below(10))
        .map(|index| {
            ordinal += 1 + draw.below(2) as i64;
            let status = *draw.pick(&[
                "completed",
                "completed",
                "failed",
                "interrupted",
                "cancelled",
                "queued",
                "running",
            ]);
            let mut run = record(json!({
                "id": format!("r{index}"),
                "ordinal": ordinal,
                "status": status,
            }));
            if draw.below(2) == 0 {
                run.insert("startedAt".into(), json!(iso(NOW + ordinal)));
            } else if draw.below(3) == 0 {
                run.insert("startedAt".into(), Value::Null);
            }
            match draw.below(5) {
                0 => {}
                1 => {
                    run.insert("providerThreadId".into(), Value::Null);
                }
                _ => {
                    run.insert(
                        "providerThreadId".into(),
                        json!(*draw.pick(PROVIDER_THREADS)),
                    );
                }
            }
            if draw.below(3) != 0 {
                run.insert("activeAttemptId".into(), json!(format!("a{index}")));
            }
            if draw.below(3) == 0 {
                run.insert("freshContext".into(), json!(draw.below(4) != 0));
            }
            if draw.below(6) == 0 {
                run.insert("restartContinuationOfRunId".into(), json!("r0"));
            }
            if draw.below(3) == 0 {
                run.insert("checkpointId".into(), json!(format!("c{index}")));
            }
            run
        })
        .collect()
}

/// The root provider threads an instance could have: some the thread's own, some not, some
/// started before a boundary.
fn roots(draw: &mut Draw) -> Vec<Record> {
    (0..draw.below(5))
        .map(|_| {
            let mut root = record(json!({ "id": *draw.pick(PROVIDER_THREADS) }));
            if draw.below(5) != 0 {
                root.insert(
                    "appThreadId".into(),
                    json!(*draw.pick(&[THREAD, THREAD, "t2"])),
                );
            }
            if draw.below(4) != 0 {
                root.insert("firstRunOrdinal".into(), json!(draw.below(8) as i64));
            }
            if draw.below(4) != 0 {
                root.insert("lastRunOrdinal".into(), json!(draw.below(4) as i64));
            }
            match draw.below(4) {
                0 => {}
                1 => {
                    root.insert("updatedAt".into(), json!("yesterday"));
                }
                _ => {
                    root.insert(
                        "updatedAt".into(),
                        json!(iso(NOW + draw.below(3) as i64 * 1_000)),
                    );
                }
            }
            match draw.below(3) {
                0 => {}
                1 => {
                    root.insert("nativeThreadRef".into(), Value::Null);
                }
                _ => {
                    root.insert("nativeThreadRef".into(), json!({ "id": "native" }));
                }
            }
            root
        })
        .collect()
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn last_run(root: &Record) -> i64 {
    root.get("lastRunOrdinal")
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

fn updated(root: &Record) -> i64 {
    text(root, "updatedAt").and_then(parse_millis).unwrap_or(0)
}

#[test]
fn invariant_the_boundary_is_the_latest_started_fresh_run_no_schedule_sent() {
    let mut draw = Draw::new(0x5EED_1601);
    for _ in 0..CASES {
        let fresh: Vec<Record> = runs(&mut draw)
            .into_iter()
            .filter(|_| draw.below(3) != 0)
            .collect();
        let scheduled: Vec<bool> = fresh.iter().map(|_| draw.below(3) == 0).collect();
        let scheduled_of = |run: &Record| {
            let index = fresh
                .iter()
                .position(|candidate| candidate == run)
                .unwrap_or_default();
            scheduled[index]
        };
        let mut asked = Vec::new();
        let boundary = boundary_ordinal::<()>(&fresh, |run| {
            asked.push(ordinal_of(run));
            Ok(scheduled_of(run))
        });
        let expected = fresh
            .iter()
            .filter(|run| may_move_boundary(run) && !scheduled_of(run))
            .map(ordinal_of)
            .max()
            .unwrap_or(0);
        assert_eq!(boundary, Ok(expected), "{fresh:?} {scheduled:?}");
        for at in &asked {
            let run = fresh.iter().find(|run| ordinal_of(run) == *at);
            assert!(run.is_some_and(may_move_boundary), "{fresh:?}");
            assert!(*at > 0, "{fresh:?}");
        }
        // The scheduled check is asked once per run at most, and never of one that could not
        // move the boundary further than it already stood.
        assert!(asked.windows(2).all(|pair| pair[0] < pair[1]), "{asked:?}");
        // A failed scheduled check stops the reading, and is never taken as an answer.
        if !asked.is_empty() {
            assert_eq!(boundary_ordinal(&fresh, |_| Err("read")), Err("read"));
        }
    }
}

#[test]
fn invariant_a_queued_or_unstarted_fresh_run_never_moves_the_boundary() {
    let mut draw = Draw::new(0x5EED_1602);
    for _ in 0..CASES {
        let mut run = runs(&mut draw)
            .into_iter()
            .next()
            .unwrap_or_else(|| record(json!({ "id": "r0", "ordinal": 1 })));
        let status = *draw.pick(&["queued", "cancelled"]);
        run.insert("status".into(), json!(status));
        if status == "cancelled" {
            run.remove("startedAt");
            run.remove("restartContinuationOfRunId");
        }
        assert!(!may_move_boundary(&run), "{run:?}");
        assert_eq!(
            boundary_ordinal::<()>(std::slice::from_ref(&run), |_| Ok(false)),
            Ok(0)
        );
        // A restart continuation cancelled before its own start continues a run that started.
        if status == "cancelled" {
            run.insert("restartContinuationOfRunId".into(), json!("r0"));
            assert!(may_move_boundary(&run), "{run:?}");
        }
    }
}

#[test]
fn invariant_only_a_set_boundary_puts_a_provider_thread_before_it() {
    let mut draw = Draw::new(0x5EED_1603);
    for _ in 0..CASES {
        for root in roots(&mut draw) {
            let boundary = draw.below(8) as i64;
            let first = root.get("firstRunOrdinal").and_then(Value::as_i64);
            let before = predates(&root, boundary);
            assert!(!predates(&root, 0), "{root:?}");
            assert_eq!(
                before,
                boundary > 0 && first.is_none_or(|first| first < boundary),
                "{root:?} {boundary}"
            );
            if may_continue(&root, THREAD, boundary) {
                assert!(!before, "{root:?} {boundary}");
                assert_eq!(text(&root, "appThreadId"), Some(THREAD), "{root:?}");
                assert!(root.get("lastRunOrdinal").is_some(), "{root:?}");
            }
        }
    }
}

#[test]
fn invariant_a_message_goes_back_to_the_newest_conversation_else_the_active_one() {
    let mut draw = Draw::new(0x5EED_1604);
    for _ in 0..CASES {
        let candidates = roots(&mut draw);
        let active = record(json!({ "id": "active" }));
        let chosen = latest_conversation(candidates.clone(), active.clone());
        match candidates.iter().map(last_run).max() {
            None => assert_eq!(chosen, active),
            Some(newest) => {
                // The first read of the newest, as a stable sort leaves it.
                let first = candidates.iter().find(|root| last_run(root) == newest);
                assert_eq!(Some(&chosen), first, "{candidates:?}");
            }
        }
    }
}

#[test]
fn invariant_a_fresh_run_counts_as_scheduled_only_with_a_scheduled_prompt() {
    let mut draw = Draw::new(0x5EED_1605);
    for _ in 0..CASES {
        for run in runs(&mut draw) {
            assert_eq!(
                is_fresh(&run),
                run.get("freshContext") == Some(&json!(true))
            );
        }
        let prompt = match draw.below(3) {
            0 => None,
            1 => Some(record(json!({ "type": "user_message" }))),
            _ => Some(record(json!({ "scheduledTaskId": draw.below(2) }))),
        };
        assert_eq!(
            scheduled_prompt(prompt.as_ref()),
            prompt
                .as_ref()
                .is_some_and(|prompt| prompt.contains_key("scheduledTaskId"))
        );
    }
}

#[test]
fn invariant_a_switch_targets_the_newest_of_the_threads_own_roots_past_the_boundary() {
    let mut draw = Draw::new(0x5EED_1606);
    for _ in 0..CASES {
        let roots = roots(&mut draw);
        let boundary = draw.below(6) as i64;
        let eligible: Vec<&Record> = roots
            .iter()
            .filter(|root| text(root, "appThreadId") == Some(THREAD) && !predates(root, boundary))
            .collect();
        let chosen = target(roots.clone(), THREAD, boundary);
        match &chosen {
            None => assert!(eligible.is_empty(), "{roots:?} {boundary}"),
            Some(chosen) => {
                assert!(eligible.contains(&chosen), "{roots:?} {boundary}");
                let rank = |root: &Record| (last_run(root), updated(root));
                assert!(
                    eligible.iter().all(|root| rank(root) <= rank(chosen)),
                    "{roots:?} {boundary}"
                );
                // On a tie, the first read wins.
                let first = eligible.iter().find(|root| rank(root) == rank(chosen));
                assert_eq!(first, Some(&chosen), "{roots:?}");
            }
        }
    }
}

#[test]
fn invariant_the_targets_last_run_is_its_newest_delivered_and_asks_only_when_not_completed() {
    let mut draw = Draw::new(0x5EED_1607);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let target = record(json!({ "id": *draw.pick(PROVIDER_THREADS) }));
        let delivered: Vec<bool> = runs.iter().map(|_| draw.below(2) == 0).collect();
        let delivered_of = |attempt: &str| {
            let index = runs
                .iter()
                .position(|run| text(run, "activeAttemptId") == Some(attempt))
                .unwrap_or_default();
            delivered[index]
        };
        let mut asked = Vec::new();
        let last = target_last::<()>(&runs, &target, |attempt| {
            asked.push(attempt.to_owned());
            Ok(delivered_of(attempt))
        });
        let on_target = |run: &&Record| {
            is_handoff_source(run) && run.get("providerThreadId") == target.get("id")
        };
        let reached = |run: &&Record| {
            text(run, "status") == Some("completed")
                || text(run, "activeAttemptId").is_some_and(delivered_of)
        };
        let expected = runs.iter().rev().filter(on_target).find(reached).cloned();
        assert_eq!(last, Ok(expected.clone()), "{runs:?} {delivered:?}");
        for attempt in &asked {
            let run = runs
                .iter()
                .find(|run| text(run, "activeAttemptId") == Some(attempt.as_str()));
            assert!(
                run.is_some_and(|run| on_target(&run) && text(run, "status") != Some("completed")),
                "{runs:?}"
            );
            // Nothing older than the run it settles on is asked about.
            if let Some(found) = &expected {
                assert!(
                    run.is_some_and(|run| ordinal_of(run) >= ordinal_of(found)),
                    "{runs:?}"
                );
            }
        }
        // Newest first.
        let ordinals: Vec<i64> = asked
            .iter()
            .filter_map(|attempt| {
                runs.iter()
                    .find(|run| text(run, "activeAttemptId") == Some(attempt.as_str()))
            })
            .map(ordinal_of)
            .collect();
        assert!(
            ordinals.windows(2).all(|pair| pair[0] > pair[1]),
            "{asked:?}"
        );
    }
}

#[test]
fn invariant_a_switch_covers_exactly_the_runs_that_reached_a_provider_since_the_target_last_saw() {
    let mut draw = Draw::new(0x5EED_1608);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let boundary = draw.below(8) as i64;
        let target_last = runs.iter().rfind(|_| draw.below(3) == 0);
        let (latest, covered) = covered(&runs, boundary, target_last);
        assert_eq!(
            latest.as_ref(),
            runs.iter().rfind(|run| is_handoff_source(run)),
            "{runs:?}"
        );
        let after = target_last.map_or(0, ordinal_of);
        let up_to = latest.as_ref().map_or(i64::MIN, ordinal_of);
        let expected: Vec<Record> = runs
            .iter()
            .filter(|run| {
                is_handoff_source(run)
                    && ordinal_of(run) >= boundary
                    && ordinal_of(run) > after
                    && ordinal_of(run) <= up_to
            })
            .cloned()
            .collect();
        assert_eq!(covered, expected, "{runs:?} {boundary} {after}");
        assert!(
            covered
                .windows(2)
                .all(|pair| ordinal_of(&pair[0]) < ordinal_of(&pair[1])),
            "{covered:?}"
        );
        // A run that never reached a provider is never handed over.
        assert!(covered.iter().all(is_handoff_source), "{covered:?}");
        if latest.is_none() {
            assert!(covered.is_empty());
        }
    }
}

#[test]
fn invariant_a_switch_reads_its_target_strategy_and_span_from_what_it_covers() {
    let mut draw = Draw::new(0x5EED_1609);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let roots = roots(&mut draw);
        let boundary = draw.below(6) as i64;
        let delivered = draw.below(2) == 0;
        let mut asked = 0;
        let decided = switch::<()>(runs.clone(), roots.clone(), THREAD, boundary, |_| {
            asked += 1;
            Ok(delivered)
        });
        let Ok(decided) = decided else {
            panic!("an answer that never fails fails nothing");
        };
        assert_eq!(decided.runs, runs);
        assert_eq!(decided.target, target(roots, THREAD, boundary));
        // With no target there is nothing to ask about.
        if decided.target.is_none() {
            assert_eq!(asked, 0);
            assert_eq!(decided.target_last, None);
        }
        let full = decided
            .target
            .as_ref()
            .is_none_or(|target| target.get("nativeThreadRef").is_none_or(Value::is_null));
        assert_eq!(decided.needs_full_context(), full);
        assert_eq!(
            decided.strategy(),
            if full {
                "full_thread_summary"
            } else {
                "delta_since_target_last_seen"
            }
        );
        let ids = decided.covered_ids();
        assert_eq!(ids.len(), decided.covered.len());
        let from = decided.from_provider_thread_ids();
        for (index, id) in from.iter().enumerate() {
            assert!(!id.is_null() && !from[..index].contains(id), "{from:?}");
            assert!(
                decided
                    .covered
                    .iter()
                    .any(|run| run.get("providerThreadId") == Some(id)),
                "{from:?}"
            );
        }
        assert!(
            decided
                .covered
                .iter()
                .filter_map(|run| run.get("providerThreadId"))
                .all(|id| id.is_null() || from.contains(id)),
            "{from:?}"
        );
        assert!(
            decided
                .runs
                .iter()
                .all(|run| ordinal_of(run) < decided.next_ordinal()),
            "{runs:?}"
        );
        let (first, last) = decided.covered_span();
        assert!(first <= last, "{first} {last}");
        assert!(
            decided
                .covered
                .iter()
                .all(|run| (first..=last).contains(&ordinal_of(run))),
            "{runs:?}"
        );
    }
}

#[test]
fn invariant_a_switch_needs_a_conversation_on_another_instance() {
    const INSTANCES: &[&str] = &["claude", "codex", ""];
    let mut draw = Draw::new(0x5EED_160A);
    for _ in 0..CASES {
        let selected = *draw.pick(INSTANCES);
        let active = draw.pick(&[None, Some("claude"), Some("codex"), Some("")]);
        assert_eq!(
            switches(selected, *active),
            active.is_some_and(|active| active != selected),
        );
        assert!(!switches(selected, Some(selected)));
        assert!(!switches(selected, None));
    }
}

#[test]
fn invariant_an_instance_takes_a_handoff_only_with_every_capability_it_needs() {
    const KEYS: &[&str] = &[
        "canConsumeHandoffSummaries",
        "acceptsSyntheticUserContext",
        "supportsDeltaHandoff",
        "supportsFullThreadHandoff",
    ];
    let mut draw = Draw::new(0x5EED_160B);
    for _ in 0..CASES {
        let mut context = Map::new();
        for key in KEYS {
            match draw.below(4) {
                0 => {}
                1 => {
                    context.insert((*key).into(), json!(false));
                }
                2 => {
                    context.insert((*key).into(), json!("true"));
                }
                _ => {
                    context.insert((*key).into(), json!(true));
                }
            }
        }
        let context = if draw.below(10) == 0 {
            Value::Null
        } else {
            Value::Object(context)
        };
        let full = draw.below(2) == 0;
        let on = |key: &str| context[key] == true;
        let needed = [
            "canConsumeHandoffSummaries",
            "acceptsSyntheticUserContext",
            if full {
                "supportsFullThreadHandoff"
            } else {
                "supportsDeltaHandoff"
            },
        ];
        let refused = unsupported(&context, full);
        assert_eq!(
            refused.is_none(),
            needed.iter().all(|key| on(key)),
            "{context} {full}"
        );
        if let Some(detail) = refused {
            assert!(detail.starts_with("providerInstanceId "), "{detail}");
            let error = unsupported_error("claude", detail);
            assert!(
                error.contains("claude") && error.ends_with(detail),
                "{error}"
            );
        }
    }
}

#[test]
fn invariant_a_source_point_carries_only_references_read_and_set() {
    let mut draw = Draw::new(0x5EED_160C);
    for _ in 0..CASES {
        for run in runs(&mut draw) {
            let provider_thread = match draw.below(3) {
                0 => None,
                1 => Some(record(json!({ "nativeThreadRef": Value::Null }))),
                _ => Some(record(json!({ "nativeThreadRef": { "id": "native" } }))),
            };
            let provider_turn = match draw.below(3) {
                0 => None,
                1 => Some(record(json!({}))),
                _ => Some(record(json!({ "nativeTurnRef": "turn" }))),
            };
            let point = source_point(
                THREAD,
                &run,
                provider_thread.as_ref(),
                provider_turn.as_ref(),
            );
            let Some(point) = point.as_object() else {
                panic!("a source point is an object");
            };
            assert_eq!(point["threadId"], json!(THREAD));
            assert_eq!(point["runId"], run["id"]);
            assert_eq!(
                point.get("checkpointId"),
                run.get("checkpointId").filter(|id| !id.is_null())
            );
            assert_eq!(
                point.get("providerThreadRef"),
                provider_thread
                    .as_ref()
                    .and_then(|thread| thread.get("nativeThreadRef"))
                    .filter(|reference| !reference.is_null())
            );
            assert_eq!(
                point.get("providerTurnRef"),
                provider_turn
                    .as_ref()
                    .and_then(|turn| turn.get("nativeTurnRef"))
                    .filter(|reference| !reference.is_null())
            );
            let order: Vec<&str> = point.keys().map(String::as_str).collect();
            let expected: Vec<&str> = [
                "threadId",
                "runId",
                "checkpointId",
                "providerThreadRef",
                "providerTurnRef",
            ]
            .into_iter()
            .filter(|key| point.contains_key(*key))
            .collect();
            assert_eq!(order, expected);
        }
    }
}
