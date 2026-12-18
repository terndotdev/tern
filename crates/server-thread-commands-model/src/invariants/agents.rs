//! Invariants for `threads::agents`: an agent reaches only a readable, undeleted thread of its
//! project; a send steers or restarts only a turn it can reach, refuses one it cannot unless it
//! replays, and says what happened to the message; a steerable run is the latest running one with
//! a running turn, each running run read once; a wait follows a cut run to the run that continues
//! it, ends only on a terminal run that owes nothing and waits between a millisecond and a day;
//! and a settle after a run settles only after the automatic runs that follow it completed or
//! never started.

use std::collections::HashSet;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::agents::{
    Decision, MAX_WAIT, Outcome, Send, Wait, automatic, following, is_terminal, later_runs,
    latest_restart_continuation, latest_run, latest_steerable_run, may_continue, moved_into,
    moved_message, project_thread, resultless, wait_ended, waited_run,
};

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
/// 2026-12-02T08:00:00.000Z, after the thread was created.
const BASE: i64 = 1_796_198_400_000;
const STATUSES: &[&str] = &[
    "queued",
    "preparing",
    "starting",
    "running",
    "waiting",
    "completed",
    "failed",
    "cancelled",
    "interrupted",
    "rolled_back",
];
const MODES: &[&str] = &["auto", "queue", "steer", "restart"];

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(record: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal(run: &Map<String, Value>) -> i64 {
    run["ordinal"].as_i64().unwrap_or(0)
}

/// Runs in drawn statuses with drawn ordinals, some repeated, some with an attempt, some
/// continuing an earlier run.
fn runs(draw: &mut Draw) -> Vec<Map<String, Value>> {
    (0..draw.below(8))
        .map(|at| {
            let mut run = map(json!({
                "id": format!("r{at}"),
                "ordinal": draw.below(6),
                "status": *draw.pick(STATUSES),
                "userMessageId": format!("m{at}"),
            }));
            if draw.below(4) != 0 {
                run.insert("activeAttemptId".into(), json!(format!("a{at}")));
            }
            if at > 0 && draw.below(3) == 0 {
                let source = draw.below(at);
                run.insert(
                    "restartContinuationOfRunId".into(),
                    json!(format!("r{source}")),
                );
            }
            if draw.below(2) == 0 {
                run.insert("startedAt".into(), json!(iso(BASE)));
            }
            run
        })
        .collect()
}

#[test]
fn invariant_an_agent_reaches_only_a_readable_undeleted_thread_of_its_project() {
    let mut draw = Draw::new(0xA6_0001);
    for _ in 0..CASES {
        let project = *draw.pick(&["p1", "p2"]);
        let read = match draw.below(4) {
            0 => None,
            1 => Some(Err(Unreadable)),
            _ => {
                let mut thread = Thread::decode(STORED).unwrap();
                if draw.below(3) == 0 {
                    thread.set("deletedAt", json!(iso(BASE)));
                }
                if draw.below(3) == 0 {
                    thread.set("archivedAt", json!(iso(BASE)));
                }
                Some(Ok(thread))
            }
        };
        let expected = match &read {
            Some(Ok(thread)) => Some(!thread.deleted() && project == "p1"),
            _ => None,
        };
        let reached = project_thread(project, "t1", read);
        match (expected, reached) {
            (Some(true), Ok(thread)) => assert_eq!(thread.text("projectId"), Some(project)),
            (Some(false), Err(error)) => {
                assert_eq!(error["_tag"], "ThreadManagementThreadNotFoundError");
                assert_eq!(
                    (error["projectId"].clone(), error["threadId"].clone()),
                    (json!(project), json!("t1"))
                );
            }
            (None, Err(error)) => {
                assert_eq!(error["_tag"], "ThreadManagementProjectionLoadError");
                assert!(error["cause"].is_string(), "{error}");
            }
            (expected, reached) => panic!("{expected:?} {:?}", reached.map(|_| ())),
        }
    }
}

#[test]
fn invariant_a_steerable_run_is_the_latest_running_one_whose_turn_runs() {
    let mut draw = Draw::new(0xA6_0002);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let turning: HashSet<String> = runs
            .iter()
            .filter_map(|run| text(run, "activeAttemptId"))
            .filter(|_| draw.below(2) == 0)
            .map(str::to_owned)
            .collect();
        let mut asked = Vec::new();
        let steerable = latest_steerable_run(&runs, |attempt| {
            asked.push(attempt.to_owned());
            Ok::<_, ()>(turning.contains(attempt))
        })
        .unwrap();
        // Each running run with an attempt is read once, in the runs' order, and nothing else.
        let candidates: Vec<&Map<String, Value>> = runs
            .iter()
            .filter(|run| {
                text(run, "status") == Some("running") && run.contains_key("activeAttemptId")
            })
            .collect();
        let expected_reads: Vec<String> = candidates
            .iter()
            .filter_map(|run| text(run, "activeAttemptId").map(str::to_owned))
            .collect();
        assert_eq!(asked, expected_reads, "{runs:?}");
        let steering: Vec<&&Map<String, Value>> = candidates
            .iter()
            .filter(|run| turning.contains(text(run, "activeAttemptId").unwrap()))
            .collect();
        let best = steering.iter().map(|run| ordinal(run)).max();
        let expected = steering
            .iter()
            .find(|run| Some(ordinal(run)) == best)
            .and_then(|run| text(run, "id"));
        assert_eq!(steerable.as_deref(), expected, "{runs:?} {turning:?}");
        // A failed read stops the search with its error.
        if !candidates.is_empty() {
            assert_eq!(latest_steerable_run(&runs, |_| Err("read")), Err("read"));
        }
    }
}

#[test]
fn invariant_a_send_steers_or_restarts_only_a_turn_it_can_reach() {
    let mut draw = Draw::new(0xA6_0003);
    for _ in 0..CASES {
        let mut input = map(json!({
            "projectId": " p1 ",
            "commandId": "c1",
            "threadId": "t1",
            "messageId": "m1",
            "text": "hi",
        }));
        if draw.below(5) != 0 {
            input.insert(
                "mode".into(),
                json!(*draw.pick(&["auto", "queue", "steer", "restart", "other"])),
            );
        }
        if draw.below(2) == 0 {
            input.insert("freshContext".into(), json!(draw.below(2) == 0));
        }
        if draw.below(6) == 0 {
            input.insert(
                draw.pick(&["projectId", "threadId", "messageId"])
                    .to_string(),
                json!("  "),
            );
        }
        let Some(send) = Send::read(&input) else {
            let mode = input.get("mode").and_then(Value::as_str).unwrap_or("auto");
            let blank = ["projectId", "threadId", "messageId"]
                .iter()
                .any(|key| input[*key] == "  ");
            assert!(!MODES.contains(&mode) || blank, "{input:?}");
            continue;
        };
        assert_eq!(send.project_id, "p1");
        let fresh = input.get("freshContext") == Some(&json!(true));
        let mode = send.mode();
        // A fresh send never joins a running turn.
        if fresh {
            assert!(!matches!(mode, "steer" | "restart"), "{input:?}");
        }
        let steerable = (draw.below(2) == 0).then_some("r1");
        let replay = draw.below(3) == 0;
        let refused = send.refusal(steerable, replay);
        assert_eq!(
            refused.is_some(),
            matches!(mode, "steer" | "restart") && steerable.is_none() && !replay,
            "{input:?} {steerable:?} {replay}"
        );
        if let Some(refused) = refused {
            assert_eq!(refused["_tag"], "ThreadManagementNoSteerableRunError");
            assert_eq!(refused["mode"], mode);
        }
        let command = send.command(&input, steerable);
        let dispatch = &command["dispatchMode"];
        // Only a steer, a restart or an automatic send targets the running turn, and only one it found.
        match dispatch["type"].as_str().unwrap() {
            "restart_active" => assert_eq!((mode, steerable), ("restart", Some("r1"))),
            "steer_active" => {
                assert!(
                    matches!(mode, "steer" | "auto") && steerable == Some("r1"),
                    "{input:?}"
                );
            }
            "queue_after_active" => assert_eq!(mode, "queue"),
            "start_immediately" => assert!(steerable.is_none() && mode != "queue", "{input:?}"),
            other => panic!("{other}"),
        }
        if let Some(target) = dispatch.get("targetRunId") {
            assert_eq!(target, "r1");
        }
        assert_eq!(
            command["explicitQueue"] == true,
            mode == "queue",
            "{command}"
        );
        assert_eq!(
            command["deliveryIntent"] == "auto",
            mode == "auto",
            "{command}"
        );
        assert_eq!(command["freshContext"] == true, fresh, "{command}");
        assert_eq!(command["threadId"], "t1");
    }
}

#[test]
fn invariant_a_sends_answer_says_what_happened_to_its_message() {
    let mut draw = Draw::new(0xA6_0004);
    for _ in 0..CASES {
        let mode = *draw.pick(MODES);
        let input = map(json!({
            "projectId": "p1", "commandId": "c1", "threadId": "t1", "messageId": "m1",
            "mode": mode,
        }));
        let send = Send::read(&input).unwrap();
        let status = *draw.pick(STATUSES);
        let run = map(json!({ "id": "r1", "status": status }));
        let intent = *draw.pick(&[None, Some("queued_turn"), Some("turn_start"), Some("steer")]);
        let item = (draw.below(4) != 0).then(|| match intent {
            Some(intent) => map(json!({ "inputIntent": intent })),
            None => Map::new(),
        });
        let restarted = draw.below(2) == 0;
        let answered = send.answer(
            &json!({ "sequence": 7 }),
            Map::new(),
            run,
            item.clone(),
            restarted,
        );
        // A run that is not queued has an item that shows its message, or the send is not durable.
        let Ok(answer) = answered else {
            assert!(item.is_none() && status != "queued");
            continue;
        };
        assert!(item.is_some() || status == "queued");
        assert_eq!(answer["sequence"], 7);
        let intent = item.as_ref().and_then(|item| text(item, "inputIntent"));
        let expected = if mode == "restart" && restarted {
            "restarted"
        } else {
            match intent {
                None | Some("queued_turn") => "queued",
                Some("turn_start") => "started",
                _ if mode == "restart" => "restarted",
                _ => "steered",
            }
        };
        assert_eq!(
            answer["delivery"], expected,
            "{mode} {intent:?} {restarted}"
        );
    }
}

#[test]
fn invariant_a_wait_follows_a_cut_run_to_the_run_that_continues_it() {
    let mut draw = Draw::new(0xA6_0005);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let wanted = format!("r{}", draw.below(9));
        let Ok(run) = waited_run("t1", &runs, &wanted) else {
            assert!(!runs.iter().any(|run| text(run, "id") == Some(&wanted)));
            continue;
        };
        // The run waited for continues the run asked for, and nothing continues it further.
        let mut current = runs
            .iter()
            .find(|run| text(run, "id") == Some(&wanted))
            .unwrap();
        for _ in 0..runs.len() {
            if current == run {
                break;
            }
            current = runs
                .iter()
                .find(|next| text(next, "restartContinuationOfRunId") == text(current, "id"))
                .unwrap();
        }
        assert_eq!(current, run, "{runs:?}");
        assert!(
            !runs
                .iter()
                .any(|next| text(next, "restartContinuationOfRunId") == text(run, "id")),
            "{runs:?}"
        );
        assert_eq!(latest_restart_continuation(&runs, run), run);
        if let Some(latest) = latest_run(&runs) {
            assert!(runs.iter().all(|run| ordinal(run) <= ordinal(latest)));
        }
    }
}

#[test]
fn invariant_a_wait_ends_only_on_a_terminal_run_that_owes_nothing() {
    let mut draw = Draw::new(0xA6_0006);
    for _ in 0..CASES {
        let status = *draw.pick(STATUSES);
        let mut run = map(json!({ "id": "r1", "status": status }));
        if draw.below(2) == 0 {
            run.insert("outputSchema".into(), json!({}));
        }
        if draw.below(2) == 0 {
            run.insert("output".into(), json!({}));
        }
        let pending = draw.below(3) == 0;
        let until_output = draw.below(2) == 0;
        let until_delegated = draw.below(2) == 0;
        let ended = wait_ended(&run, pending, until_output);
        let owes = until_output
            && status == "completed"
            && run.contains_key("outputSchema")
            && !run.contains_key("output");
        assert_eq!(ended, is_terminal(status) && !pending && !owes, "{run:?}");
        assert_eq!(may_continue(&run), is_terminal(status));
        let result_run = (draw.below(2) == 0).then(|| run.clone());
        let failure = (draw.below(2) == 0).then(|| json!({ "class": "unknown" }));
        let outcome = Outcome::of(
            run.clone(),
            failure.clone(),
            ended,
            until_delegated,
            result_run.clone(),
        );
        // A wait for delegated work settles only with the run that answered.
        assert_eq!(
            outcome.settled,
            ended && (!until_delegated || result_run.is_some())
        );
        assert_eq!(
            outcome.run.get("failure"),
            failure.as_ref().or(run.get("failure"))
        );
        assert_eq!(outcome.run["status"], status);
    }
}

#[test]
fn invariant_a_wait_lasts_between_a_millisecond_and_a_day() {
    let mut draw = Draw::new(0xA6_0007);
    for _ in 0..CASES {
        let mut input = map(json!({ "projectId": "p1", "threadId": "t1" }));
        let asked = draw
            .pick(&[
                None,
                Some(json!(0)),
                Some(json!(5)),
                Some(json!(-3)),
                Some(json!(1.5)),
                Some(json!(u64::MAX)),
            ])
            .clone();
        if let Some(asked) = &asked {
            input.insert("timeoutMs".into(), asked.clone());
        }
        let wait = Wait::read(&input).unwrap();
        assert!(wait.timeout >= Duration::from_millis(1) && wait.timeout <= MAX_WAIT);
        match asked.as_ref().and_then(Value::as_u64) {
            Some(ms) => assert_eq!(wait.timeout, Duration::from_millis(ms.max(1)).min(MAX_WAIT)),
            None => assert_eq!(wait.timeout, MAX_WAIT),
        }
        // A wait with no run answers that it did not time out.
        assert_eq!(wait.no_run()["timedOut"], false);
    }
}

#[test]
fn invariant_a_settle_after_a_run_settles_only_after_automatic_runs_that_completed() {
    let mut draw = Draw::new(0xA6_0008);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let ended = format!("r{}", draw.below(9));
        let Some(later) = later_runs(&runs, &ended) else {
            assert!(!runs.iter().any(|run| text(run, "id") == Some(&ended)));
            continue;
        };
        let ended_run = runs
            .iter()
            .find(|run| text(run, "id") == Some(&ended))
            .unwrap();
        assert!(later.iter().all(|run| ordinal(run) > ordinal(ended_run)));
        assert_eq!(
            later.len(),
            runs.iter()
                .filter(|run| ordinal(run) > ordinal(ended_run))
                .count()
        );
        // Only a cancelled run's message is read, and it moved only when it names the ended run.
        for run in &later {
            assert_eq!(
                moved_message(run).is_some(),
                text(run, "status") == Some("cancelled")
            );
        }
        let moved = map(json!({ "runId": ended }));
        assert!(moved_into(Some(&moved), &ended) && !moved_into(None, &ended));
        let automatic_ids: HashSet<String> = later
            .iter()
            .filter_map(|run| text(run, "userMessageId"))
            .filter(|_| draw.below(4) != 0)
            .map(str::to_owned)
            .collect();
        let person = draw.below(5) == 0;
        let decided = following(&later, &automatic_ids, person);
        if later.is_empty() {
            assert_eq!(decided, None);
            continue;
        }
        let all_automatic = !person
            && later
                .iter()
                .all(|run| text(run, "userMessageId").is_some_and(|id| automatic_ids.contains(id)));
        let going = later.iter().any(|run| {
            let status = text(run, "status").unwrap();
            status != "queued" && !is_terminal(status)
        });
        let did_other = later.iter().any(|run| {
            let status = text(run, "status").unwrap();
            status != "queued"
                && status != "completed"
                && !(status == "cancelled" && !run.contains_key("startedAt"))
        });
        let expected = if !all_automatic {
            Some(Decision::Leave)
        } else if going {
            Some(Decision::Wait)
        } else if did_other {
            Some(Decision::Leave)
        } else {
            None
        };
        assert_eq!(decided, expected, "{later:?} {automatic_ids:?} {person}");
    }
    assert!(automatic(&map(json!({ "notification": {} }))));
    assert!(automatic(&map(json!({ "delegatedCompletion": {} }))));
    assert!(!automatic(&map(json!({ "text": "hi" }))));
}

#[test]
fn invariant_a_delegated_wait_without_a_result_answers_only_when_every_run_ended() {
    let mut draw = Draw::new(0xA6_0009);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let answered = resultless(&runs);
        let all_ended = runs
            .iter()
            .all(|run| is_terminal(text(run, "status").unwrap()));
        assert_eq!(
            answered.is_some(),
            all_ended && !runs.is_empty(),
            "{runs:?}"
        );
        if let Some(run) = answered {
            assert_eq!(Some(run), latest_run(&runs));
        }
    }
}
