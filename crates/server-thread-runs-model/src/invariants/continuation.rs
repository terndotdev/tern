//! Invariants for `turns::continuation` and recovery's local delegation: a run is continued only
//! when nothing waits, nothing ran after it, its turn did not end unless it has a note to send and
//! the thread is on its instance, and a queued run, a run cancelled before it started or a request
//! a message answers does not hold it; how often a turn
//! was lost changes only whether it counts as a crash loop; the continuation's text ends with the
//! prompt unless the run ended on its own; a continuation that failed to start starts again at
//! most twice, waiting longer the second time, and keeps the crash count; and only app-owned
//! tasks with a child thread make a local delegation.

use serde_json::{Value, json};
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::turns::continuation::{
    CONTINUATION_LOOP_WINDOW_MS, CONTINUE_PROMPT, Held, MAX_CONTINUATION_CHAIN, Record,
    START_RETRY_DELAYS_MS, STOPPED_SUMMARY, SUMMARY, Source, continuation, held, notification,
    previous_effect, retry_effect, start_retry_delay,
};
use crate::turns::recovery::{
    Projection, continuation_id, delegation_owns, local_delegation, may_be_local_child,
};
use crate::turns::restart_note::{is_restart_note_source, never_started, ran_after};

/// 2026-12-02T08:00:00.000Z.
const NOW: i64 = 1_796_198_400_000;
const RUN_STATUSES: &[&str] = &[
    "queued",
    "starting",
    "running",
    "waiting",
    "completed",
    "failed",
    "cancelled",
    "cancelled",
    "interrupted",
];
const TURN_STATUSES: &[&str] = &["running", "completed", "failed", "interrupted", "cancelled"];
const INSTANCES: &[&str] = &["codex", "codex", "codex", "claude"];
const CLASSES: &[Option<&str>] = &[
    None,
    Some("usage_limit"),
    Some("permission_error"),
    Some("validation_error"),
    Some("provider_error"),
];

fn map(value: Value) -> Record {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// A time up to an hour before now, in whole minutes, so ends often tie.
fn time(draw: &mut Draw) -> Value {
    json!(iso(NOW - 60_000 * draw.below(60) as i64))
}

fn thread(draw: &mut Draw) -> Record {
    map(json!({
        "id": "t1",
        "projectId": "p1",
        "providerInstanceId": draw.pick(INSTANCES),
        "archivedAt": if draw.below(8) == 0 { time(draw) } else { Value::Null },
        "deletedAt": if draw.below(8) == 0 { time(draw) } else { Value::Null },
        "settledOverride": if draw.below(8) == 0 { json!("settled") } else { Value::Null },
        "snoozedUntil": match draw.below(8) {
            0 => json!(iso(NOW + 60_000)),
            1 => json!(iso(NOW - 60_000)),
            _ => Value::Null,
        },
    }))
}

fn work(draw: &mut Draw) -> Value {
    Value::Array(
        (0..draw.below(3))
            .map(|index| {
                json!({
                    "kind": draw.pick(&["subagent", "shell", "monitor"]),
                    "label": format!("task {index}"),
                    "id": format!("w{}", draw.below(4)),
                    "awaited": draw.below(2) == 0,
                })
            })
            .collect(),
    )
}

/// Runs `r1`.., each continuing the one before it at times, ended a few minutes apart.
fn runs(draw: &mut Draw) -> Vec<Record> {
    (1..=1 + draw.below(5))
        .map(|ordinal| {
            let at = time(draw);
            let mut run = map(json!({
                "id": format!("r{ordinal}"),
                "ordinal": ordinal,
                "status": draw.pick(RUN_STATUSES),
                "providerInstanceId": draw.pick(INSTANCES),
                "activeAttemptId": if draw.below(6) == 0 {
                    Value::Null
                } else {
                    json!(format!("a{ordinal}"))
                },
                "requestedAt": at,
                "startedAt": if draw.below(5) == 0 { Value::Null } else { at.clone() },
                "completedAt": if draw.below(5) == 0 { Value::Null } else { at },
            }));
            if ordinal > 1 && draw.below(3) != 0 {
                run.insert(
                    "restartContinuationOfRunId".into(),
                    json!(format!("r{}", ordinal - 1)),
                );
            }
            if draw.below(3) == 0 {
                run.insert("restartCancelledBackgroundWork".into(), work(draw));
            }
            run
        })
        .collect()
}

fn provider_turns(draw: &mut Draw, runs: &[Record]) -> Vec<Record> {
    (0..draw.below(5))
        .map(|ordinal| {
            let run = draw.pick(runs);
            map(json!({
                "id": format!("pt{ordinal}"),
                "ordinal": ordinal,
                "runAttemptId": run.get("activeAttemptId").cloned().unwrap_or(Value::Null),
                "status": draw.pick(TURN_STATUSES),
                "promptDropped": draw.below(4) == 0,
            }))
        })
        .collect()
}

fn requests(draw: &mut Draw, turns: &[Record]) -> Vec<Record> {
    (0..draw.below(3))
        .map(|_| {
            let turn = if turns.is_empty() || draw.below(2) == 0 {
                Value::Null
            } else {
                draw.pick(turns)["id"].clone()
            };
            map(json!({
                "kind": draw.pick(&["approval", "user_input", "dynamic_tool_call", "auth_refresh"]),
                "status": draw.pick(&["pending", "expired", "cancelled", "resolved"]),
                "responseCapability": { "type": draw.pick(&["message", "not_resumable", "resumable"]) },
                "providerTurnId": turn,
            }))
        })
        .collect()
}

/// A thread's records with one of its runs as the source.
struct Case {
    thread: Record,
    runs: Vec<Record>,
    source: usize,
    turns: Vec<Record>,
    requests: Vec<Record>,
}

impl Case {
    fn draw(draw: &mut Draw) -> Self {
        let runs = runs(draw);
        let turns = provider_turns(draw, &runs);
        Self {
            thread: thread(draw),
            source: draw.below(runs.len()),
            requests: requests(draw, &turns),
            runs,
            turns,
        }
    }

    fn records(&self) -> Source<'_> {
        Source {
            thread: &self.thread,
            runs: &self.runs,
            source: &self.runs[self.source],
            provider_turns: &self.turns,
            requests: &self.requests,
        }
    }
}

#[test]
fn invariant_a_continued_run_has_nothing_waiting_or_after_it_on_the_threads_instance() {
    let mut draw = Draw::new(0x5EED_4501);
    let mut continued = 0;
    for _ in 0..CASES {
        let case = Case::draw(&mut draw);
        let loss = [None, Some(0), Some(1)][draw.below(3)];
        if held(&case.records(), loss, NOW).is_some() {
            continue;
        }
        continued += 1;
        let (thread, source) = (&case.thread, &case.runs[case.source]);
        let label = format!("{:?}", case.runs);
        assert!(
            thread["archivedAt"].is_null()
                && thread["deletedAt"].is_null()
                && thread["settledOverride"].is_null(),
            "{label}"
        );
        assert_ne!(thread["snoozedUntil"], json!(iso(NOW + 60_000)), "{label}");
        assert_eq!(
            thread.get("providerInstanceId"),
            source.get("providerInstanceId"),
            "{label}"
        );
        assert!(
            !case.runs.iter().any(|run| {
                run.get("id") != source.get("id")
                    && text(run, "status") != Some("queued")
                    && !(text(run, "status") == Some("cancelled") && never_started(run))
                    && ran_after(run, source)
            }),
            "{label}"
        );
        assert!(
            !case.requests.iter().any(|request| {
                request["status"] == "pending"
                    && request["responseCapability"]["type"] != "message"
                    && !matches!(
                        text(request, "kind"),
                        Some("dynamic_tool_call" | "auth_refresh")
                    )
            }),
            "{:?}",
            case.requests
        );
        // A turn that ended before the restart is continued only to send the run's note.
        let attempt = &source["activeAttemptId"];
        let ended = case
            .turns
            .iter()
            .filter(|turn| !attempt.is_null() && &turn["runAttemptId"] == attempt)
            .max_by_key(|turn| turn["ordinal"].as_i64())
            .is_some_and(|turn| {
                matches!(
                    text(turn, "status"),
                    Some("completed" | "failed" | "interrupted")
                )
            });
        assert!(
            !ended || is_restart_note_source(source, &case.turns),
            "{source:?} {:?}",
            case.turns
        );
        assert!(
            matches!(
                text(source, "status"),
                Some("cancelled" | "completed" | "waiting")
            ) || (text(source, "status") == Some("failed")
                && source.contains_key("restartContinuationOfRunId")),
            "{source:?}"
        );
    }
    assert!(continued > 0, "no case was continued");
}

#[test]
fn invariant_queued_runs_unstarted_cancels_and_requests_a_message_answers_hold_nothing() {
    let mut draw = Draw::new(0x5EED_450A);
    let mut checked = 0;
    for _ in 0..CASES {
        let mut case = Case::draw(&mut draw);
        let loss = [None, Some(0)][draw.below(2)];
        if held(&case.records(), loss, NOW).is_some() {
            continue;
        }
        checked += 1;
        let ordinal = case.runs.len() + 1;
        let instance = case.thread["providerInstanceId"].clone();
        case.runs.push(map(json!({
            "id": format!("r{ordinal}"),
            "ordinal": ordinal,
            "status": "queued",
            "providerInstanceId": instance,
            "requestedAt": iso(NOW),
        })));
        case.runs.push(map(json!({
            "id": format!("r{}", ordinal + 1),
            "ordinal": ordinal + 1,
            "status": "cancelled",
            "providerInstanceId": instance,
            "requestedAt": iso(NOW),
            "completedAt": iso(NOW),
        })));
        case.requests.push(map(json!({
            "kind": draw.pick(&["approval", "user_input"]),
            "status": "pending",
            "responseCapability": { "type": "message" },
        })));
        case.requests.push(map(json!({
            "kind": draw.pick(&["dynamic_tool_call", "auth_refresh"]),
            "status": "pending",
            "responseCapability": { "type": "not_resumable" },
        })));
        assert_eq!(held(&case.records(), loss, NOW), None, "{:?}", case.runs);
    }
    assert!(checked > 0, "no case was continued");
}

#[test]
fn invariant_a_thread_that_waits_never_continues_a_run() {
    let mut draw = Draw::new(0x5EED_4502);
    for _ in 0..CASES {
        let mut case = Case::draw(&mut draw);
        match draw.below(4) {
            0 => case.thread.insert("archivedAt".into(), json!(iso(NOW))),
            1 => case.thread.insert("deletedAt".into(), json!(iso(NOW))),
            2 => case
                .thread
                .insert("settledOverride".into(), json!("settled")),
            _ => case
                .thread
                .insert("snoozedUntil".into(), json!(iso(NOW + 1))),
        };
        let decided = held(&case.records(), Some(0), NOW);
        assert!(
            matches!(decided, Some(Held::NotSource | Held::Blocked)),
            "{decided:?} {:?}",
            case.thread
        );
    }
}

#[test]
fn invariant_only_a_crash_loop_depends_on_how_often_the_turn_was_lost() {
    let mut draw = Draw::new(0x5EED_4503);
    for _ in 0..CASES {
        let case = Case::draw(&mut draw);
        let records = case.records();
        let besides_loop = |loss| held(&records, loss, NOW).filter(|held| *held != Held::CrashLoop);
        let retry = held(&records, Some(0), NOW);
        // A user's retry is no crash loop.
        assert_ne!(retry, Some(Held::CrashLoop));
        for loss in [None, Some(1), Some(MAX_CONTINUATION_CHAIN), Some(9)] {
            assert_eq!(besides_loop(loss), retry, "{loss:?} {:?}", case.runs);
        }
        // Past the most losses, a run that would continue is a crash loop.
        if retry.is_none() {
            assert_eq!(
                held(&records, Some(MAX_CONTINUATION_CHAIN + 1), NOW),
                Some(Held::CrashLoop)
            );
            assert_eq!(held(&records, Some(MAX_CONTINUATION_CHAIN), NOW), None);
        }
    }
}

/// A chain of `length` cancelled continuations on one instance, the last of which is the source,
/// each requested `gaps[i]` minutes before the source ended.
fn chain(length: usize, minutes_before: &[i64]) -> Vec<Record> {
    (0..=length)
        .map(|index| {
            let ordinal = index + 1;
            let requested = NOW - 60_000 * minutes_before[index];
            let mut run = map(json!({
                "id": format!("r{ordinal}"),
                "ordinal": ordinal,
                "status": "cancelled",
                "providerInstanceId": "codex",
                "activeAttemptId": format!("a{ordinal}"),
                "requestedAt": iso(requested),
                "startedAt": iso(requested),
                "completedAt": if index == length { json!(iso(NOW)) } else { json!(iso(requested)) },
            }));
            if index > 0 {
                run.insert(
                    "restartContinuationOfRunId".into(),
                    json!(format!("r{index}")),
                );
            }
            run
        })
        .collect()
}

#[test]
fn invariant_the_crash_loop_counts_three_continuations_requested_within_five_minutes() {
    let mut draw = Draw::new(0x5EED_4504);
    let window_minutes = CONTINUATION_LOOP_WINDOW_MS / 60_000;
    let thread = map(json!({ "id": "t1", "providerInstanceId": "codex" }));
    for _ in 0..CASES {
        let length = draw.below(6);
        // Earlier runs were requested earlier; the source last.
        let mut minutes: Vec<i64> = (0..=length).map(|_| draw.below(9) as i64).collect();
        minutes.sort_unstable_by(|a, b| b.cmp(a));
        let runs = chain(length, &minutes);
        let source = runs.last().unwrap();
        let records = Source {
            thread: &thread,
            runs: &runs,
            source,
            provider_turns: &[],
            requests: &[],
        };
        // The continuations in a row back from the source, while each was requested in the window.
        let in_window = minutes[1..]
            .iter()
            .rev()
            .take_while(|minutes| **minutes <= window_minutes)
            .count() as i64;
        let expected = (in_window >= MAX_CONTINUATION_CHAIN).then_some(Held::CrashLoop);
        assert_eq!(held(&records, None, NOW), expected, "{minutes:?}");
    }
}

#[test]
fn invariant_the_continuation_ends_with_the_prompt_unless_the_run_ended_on_its_own() {
    let mut draw = Draw::new(0x5EED_4505);
    for _ in 0..CASES {
        let case = Case::draw(&mut draw);
        let attempts: Vec<Record> = case
            .runs
            .iter()
            .filter_map(|run| {
                let id = run.get("activeAttemptId").filter(|id| !id.is_null())?;
                Some(map(json!({ "id": id, "runId": run["id"] })))
            })
            .collect();
        let source = &case.runs[case.source];
        let said = continuation(source, &case.runs, &case.turns, &attempts);
        let shown = notification(&said);
        assert_eq!(shown["detail"], json!(said.text));
        assert_eq!(shown["summary"], json!(said.summary));
        assert_eq!(shown["source"]["kind"], "system");
        if said.text == CONTINUE_PROMPT {
            assert_eq!(said.summary, SUMMARY);
            continue;
        }
        // Cut work leads the message, and the prompt follows unless the run had ended.
        assert!(
            said.text.starts_with("Note: the server restarted"),
            "{said:?}"
        );
        assert_eq!(
            said.summary == STOPPED_SUMMARY,
            !said.text.ends_with(CONTINUE_PROMPT),
            "{said:?}"
        );
    }
}

/// A chain of continuations back to a cut run: `failed[i]` says whether the i-th continuation
/// failed, and `delivered[i]` whether its provider took the prompt.
fn retry_chain(failed: &[bool], delivered: &[bool]) -> (Vec<Record>, Vec<String>) {
    let mut runs = vec![map(
        json!({ "id": "r0", "status": "cancelled", "activeAttemptId": "a0" }),
    )];
    let mut attempts = Vec::new();
    for (index, (&failed, &delivered)) in failed.iter().zip(delivered).enumerate() {
        let ordinal = index + 1;
        runs.push(map(json!({
            "id": format!("r{ordinal}"),
            "status": if failed { "failed" } else { "completed" },
            "activeAttemptId": format!("a{ordinal}"),
            "restartContinuationOfRunId": format!("r{index}"),
        })));
        if delivered {
            attempts.push(format!("a{ordinal}"));
        }
    }
    (runs, attempts)
}

#[test]
fn invariant_a_failed_start_starts_again_at_most_twice_and_waits_longer_the_second_time() {
    let mut draw = Draw::new(0x5EED_4506);
    for _ in 0..CASES {
        let length = 1 + draw.below(5);
        let failed: Vec<bool> = (0..length).map(|_| draw.below(4) != 0).collect();
        let delivered: Vec<bool> = (0..length).map(|_| draw.below(4) == 0).collect();
        let (runs, attempts) = retry_chain(&failed, &delivered);
        let class = *draw.pick(CLASSES);
        let run = runs.last().unwrap();
        let delay = start_retry_delay(run, &runs, &attempts, class);
        let failed_alike = matches!(
            class,
            Some("usage_limit" | "permission_error" | "validation_error")
        );
        // The continuations in a row, back from the last, that failed before the prompt.
        let failed_starts = failed
            .iter()
            .zip(&delivered)
            .rev()
            .take_while(|(failed, delivered)| **failed && !**delivered)
            .count();
        let expected = if failed_alike || failed_starts == 0 {
            None
        } else {
            START_RETRY_DELAYS_MS.get(failed_starts - 1).copied()
        };
        assert_eq!(delay, expected, "{failed:?} {delivered:?} {class:?}");
        if let Some(delay) = delay {
            assert!(delay >= START_RETRY_DELAYS_MS[0], "{delay}");
        }
    }
    // A run that continues nothing never starts again.
    let plain = map(json!({ "id": "r1", "status": "failed", "activeAttemptId": "a1" }));
    assert_eq!(
        start_retry_delay(&plain, std::slice::from_ref(&plain), &[], None),
        None
    );
    assert!(START_RETRY_DELAYS_MS[0] < START_RETRY_DELAYS_MS[1]);
}

#[test]
fn invariant_a_start_retry_continues_the_failed_run_and_keeps_its_crash_count() {
    let mut draw = Draw::new(0x5EED_4507);
    for _ in 0..CASES {
        let run_id = format!("r{}", draw.below(9));
        let previous = match draw.below(4) {
            0 => None,
            1 => Some(json!({ "type": "provider-runtime.continue" })),
            2 => Some(
                json!({ "type": "provider-runtime.continue", "processLossCount": draw.below(5) }),
            ),
            _ => Some(json!({ "type": "provider-turn.start", "processLossCount": draw.below(5) })),
        };
        let effect = retry_effect(&run_id, previous.as_ref());
        assert_eq!(effect.id, continuation_id(&run_id));
        assert_eq!(effect.request["type"], "provider-runtime.continue");
        assert_eq!(effect.request["sourceRunId"], json!(run_id));
        let carried = previous
            .as_ref()
            .filter(|request| request["type"] == "provider-runtime.continue")
            .map(|request| &request["processLossCount"])
            .filter(|count| !count.is_null());
        assert_eq!(
            effect.request.get("processLossCount"),
            carried,
            "{previous:?}"
        );
    }
    let continuing = map(json!({ "id": "r2", "restartContinuationOfRunId": "r1" }));
    assert_eq!(previous_effect(&continuing), Some(continuation_id("r1")));
    assert_eq!(previous_effect(&map(json!({ "id": "r1" }))), None);
}

fn task(draw: &mut Draw) -> Value {
    json!({
        "origin": draw.pick(&["provider_native", "app_owned", "app_owned", "imported"]),
        "childThreadId": if draw.below(3) == 0 { Value::Null } else { json!("child") },
    })
}

#[test]
fn invariant_a_local_delegation_holds_only_app_owned_tasks_with_a_child_and_native_ones() {
    let mut draw = Draw::new(0x5EED_4508);
    for _ in 0..CASES {
        let relationship = draw.pick(&[Value::Null, json!("subagent")]).clone();
        let thread = map(json!({
            "lineage": { "relationshipToParent": relationship },
            "creationSource": draw.pick(&["provider", "web", "mcp"]),
            "forkedFrom": match draw.below(3) {
                0 => Value::Null,
                1 => json!({ "type": "node", "nodeId": "n1" }),
                _ => json!({ "type": "message", "messageId": "m1" }),
            },
        }));
        let candidate = may_be_local_child(&thread);
        // Only a subagent thread the app made from a task's node may be a local child.
        assert_eq!(
            candidate,
            relationship == "subagent"
                && thread["creationSource"] != "provider"
                && thread["forkedFrom"]["type"] == "node",
            "{thread:?}"
        );
        let projection = Projection {
            thread,
            subagents: (0..draw.below(4)).map(|_| map(task(&mut draw))).collect(),
            ..Projection::default()
        };
        let local_child = candidate && draw.below(2) == 0;
        let local = local_delegation(&projection, local_child);
        let label = format!("{:?} {local_child}", projection.subagents);
        if local {
            assert!(
                projection.subagents.iter().all(|task| {
                    task["origin"] == "provider_native"
                        || (task["origin"] == "app_owned" && task["childThreadId"].is_string())
                }),
                "{label}"
            );
            assert!(
                local_child
                    || projection
                        .subagents
                        .iter()
                        .any(|task| task["origin"] == "app_owned"),
                "{label}"
            );
            assert!(relationship != "subagent" || local_child, "{label}");
        } else if local_child
            && projection.subagents.iter().all(|task| {
                task["origin"] == "provider_native"
                    || (task["origin"] == "app_owned" && task["childThreadId"].is_string())
            })
        {
            panic!("a confirmed local child with only known tasks is local: {label}");
        }
    }
}

#[test]
fn invariant_only_a_queued_delegated_completion_stays_where_it_is() {
    let mut draw = Draw::new(0x5EED_4509);
    for _ in 0..CASES {
        let messages: Vec<Record> = (0..draw.below(4))
            .map(|_| {
                let mut message = map(json!({ "id": format!("m{}", draw.below(4)) }));
                if draw.below(2) == 0 {
                    message.insert("delegatedCompletion".into(), json!({ "taskId": "task" }));
                }
                message
            })
            .collect();
        let run = map(json!({ "id": "r1", "userMessageId": format!("m{}", draw.below(5)) }));
        let owned = delegation_owns(&run, &messages);
        let completion = messages.iter().any(|message| {
            message.get("id") == run.get("userMessageId")
                && message.contains_key("delegatedCompletion")
        });
        assert_eq!(owned, completion, "{run:?} {messages:?}");
    }
}
