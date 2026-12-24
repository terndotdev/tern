//! Invariants for `threads::control`: which run ran last, what cancelling queued runs ends,
//! what editing a queued message changes, what resuming a queue releases, when a usage limit
//! holds a queue, when a cancellation reads a preparation and which queued messages follow the
//! thread's model, on runs drawn in every status a thread's runs take.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::control::{
    Cancel, Edit, Resume, Underway, cancel_runs, cancellation, cancelled_runs, cancels_preparation,
    deleted_requests, edit_text, follows_thread, follows_thread_selection, has_root_failure,
    instance_latest_executed, is_active, latest_executed, queue_resume, queued_cancel, queued_edit,
    queued_run, usage_limit, usage_limit_holds_queue,
};
use crate::threads::plan::Refusal;
use crate::turns::intake::WORKSPACE_PREPARATION_INPUT;

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
const ID: &str = "t1";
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
];

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

/// Runs in drawn statuses, by ordinal, each on one of two instances, some started, some
/// completed at a drawn time.
fn runs(draw: &mut Draw) -> Vec<Map<String, Value>> {
    (1..=draw.below(8) as i64)
        .map(|ordinal| {
            let status = *draw.pick(STATUSES);
            let mut run = map(json!({
                "id": format!("r{ordinal}"),
                "threadId": ID,
                "ordinal": ordinal,
                "status": status,
                "providerInstanceId": *draw.pick(&["codex", "claude"]),
                "rootNodeId": format!("n{ordinal}"),
                "activeAttemptId": format!("a{ordinal}"),
                "userMessageId": format!("m{ordinal}"),
                "queuePosition": if status == "queued" { json!(ordinal) } else { Value::Null },
                "startedAt": Value::Null,
                "completedAt": Value::Null,
            }));
            if draw.below(2) == 0 {
                run.insert("startedAt".into(), json!(iso(BASE)));
            }
            if draw.below(2) == 0 {
                let at = BASE + draw.below(10) as i64 * 1_000;
                run.insert("completedAt".into(), json!(iso(at)));
            }
            run
        })
        .collect()
}

fn thread(draw: &mut Draw) -> Thread {
    let mut thread = Thread::decode(STORED).unwrap();
    if draw.below(5) == 0 {
        thread.set("archivedAt", json!(iso(BASE)));
    }
    if draw.below(5) == 0 {
        thread.set("deletedAt", json!(iso(BASE)));
    }
    thread
}

#[test]
fn invariant_the_latest_executed_run_ran_and_none_ran_after_it() {
    let mut draw = Draw::new(0xC0_0001);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let executed = |run: &&Map<String, Value>| {
            text(run, "status") != Some("queued")
                && !(text(run, "status") == Some("cancelled")
                    && run.get("startedAt").is_none_or(Value::is_null))
        };
        let Some(latest) = latest_executed(&runs) else {
            assert!(!runs.iter().any(|run| executed(&run)), "{runs:?}");
            continue;
        };
        assert!(executed(&latest), "{latest:?}");
        // A run still going has no end yet, so it counts as the latest one.
        let end = |run: &Map<String, Value>| {
            text(run, "completedAt").map_or(i64::MAX, |at| {
                tern_server_wire::time::parse_millis(at).unwrap_or(i64::MAX)
            })
        };
        for run in runs.iter().filter(executed) {
            assert!(
                (end(run), run["ordinal"].as_i64()) <= (end(latest), latest["ordinal"].as_i64()),
                "{run:?} ran after {latest:?}"
            );
        }
    }
}

#[test]
fn invariant_only_a_queued_run_is_cancelled_or_edited_as_one() {
    let mut draw = Draw::new(0xC0_0002);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let wanted = format!("r{}", 1 + draw.below(8));
        match queued_run(runs.clone(), &wanted) {
            Ok(run) => {
                assert_eq!(text(&run, "id"), Some(wanted.as_str()));
                assert_eq!(text(&run, "status"), Some("queued"));
            }
            Err(refusal) => {
                assert_eq!(
                    refusal,
                    Refusal::Dispatch(format!("Run {wanted} is not queued."))
                );
                assert!(
                    !runs
                        .iter()
                        .any(|run| text(run, "id") == Some(wanted.as_str())
                            && text(run, "status") == Some("queued"))
                );
            }
        }
    }
}

#[test]
fn invariant_a_cancelled_queued_run_ends_with_its_attempt_and_root_node() {
    let mut draw = Draw::new(0xC0_0003);
    let now = iso(BASE);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let Some(run) = runs.first() else { continue };
        let root = (draw.below(3) > 0)
            .then(|| map(json!({ "id": run["rootNodeId"], "status": "pending" })));
        let attempt = (draw.below(3) > 0)
            .then(|| map(json!({ "id": run["activeAttemptId"], "status": "pending" })));
        let events = cancellation(ID, run, root.as_ref(), attempt.as_ref(), &now);
        let kinds: Vec<&str> = events.iter().map(|event| event.kind).collect();
        let mut expected = vec!["run.updated"];
        if root.is_some() && attempt.is_some() {
            expected.push("run-attempt.updated");
        }
        if root.is_some() {
            expected.push("node.updated");
        }
        assert_eq!(kinds, expected);
        for event in &events {
            assert_eq!(event.payload["status"], "cancelled");
            assert_eq!(event.payload["completedAt"], json!(now));
            assert_eq!(event.run_id.as_deref(), text(run, "id"));
            assert_eq!(
                event.provider_instance_id.as_deref(),
                text(run, "providerInstanceId")
            );
            assert_eq!(event.node_id.as_deref(), text(run, "rootNodeId"));
        }
        assert_eq!(events[0].payload["queuePosition"], Value::Null);
    }
}

#[test]
fn invariant_cancelling_a_queued_message_never_dismisses_a_wake_by_accident() {
    let mut draw = Draw::new(0xC0_0004);
    for _ in 0..CASES {
        let mut message = map(json!({ "id": "m1", "text": "hi" }));
        let guest = draw.below(4) == 0;
        let wake = draw.below(3) == 0;
        let explicit = draw.below(2) == 0;
        if guest {
            message.insert("context".into(), json!({ "guest": { "id": "g1" } }));
        }
        if wake {
            message.insert("delegatedCompletion".into(), json!({ "generation": 1 }));
        }
        match queued_cancel(&message, explicit) {
            Ok(Cancel::Run) => assert!(!guest && !wake),
            // Only a `queued-run.cancel` disposes of a delegated result's wake.
            Ok(Cancel::Wake) => assert!(!guest && wake && explicit),
            Err(Refusal::NotApplied(why)) if guest => {
                assert!(why.starts_with("cancelling a guest's message"), "{why}");
            }
            Err(Refusal::NotApplied(why)) => {
                assert!(wake && !explicit, "{why}");
                assert!(why.starts_with("interrupting a delegated result's wake"));
            }
            Err(other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn invariant_cancelled_runs_end_once_each_with_what_is_under_way() {
    let mut draw = Draw::new(0xC0_0005);
    let now = iso(BASE);
    let sets: &[&[&str]] = &[
        &["queued", "preparing"],
        &["preparing", "queued", "starting", "running", "waiting"],
    ];
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let statuses = *draw.pick(sets);
        let preparation = draw.below(2) == 0;
        let cancelled = cancelled_runs(&runs, statuses);
        assert!(
            cancelled.iter().all(|run| {
                text(run, "status").is_some_and(|status| statuses.contains(&status))
            })
        );
        assert_eq!(
            cancelled.len(),
            runs.iter()
                .filter(|run| text(run, "status").is_some_and(|s| statuses.contains(&s)))
                .count()
        );
        // Each cancelled run's attempt and node under way, a preparation command for each, and
        // a row of a run that is not cancelled, as the store's `IN` would never return it.
        let mut underway = Underway::default();
        for run in &cancelled {
            let run_id = &run["id"];
            underway.attempts.push(map(
                json!({ "id": format!("{}-a", run_id.as_str().unwrap()), "runId": run_id, "rootNodeId": run["rootNodeId"], "status": "running" }),
            ));
            underway.nodes.push(map(
                json!({ "id": run["rootNodeId"], "runId": run_id, "status": "running" }),
            ));
            underway.commands.push(map(json!({
                "id": format!("{}-prep", run_id.as_str().unwrap()),
                "runId": run_id,
                "nodeId": run["rootNodeId"],
                "input": *draw.pick(&[WORKSPACE_PREPARATION_INPUT, "ls"]),
                "status": *draw.pick(&["running", "completed"]),
            })));
        }
        let commands = underway.commands.clone();
        let events = cancel_runs(ID, &cancelled, preparation, underway, &now);
        let ended: Vec<&str> = events
            .iter()
            .filter(|event| event.kind == "run.updated")
            .filter_map(|event| event.run_id.as_deref())
            .collect();
        let expected: Vec<&str> = cancelled.iter().filter_map(|run| text(run, "id")).collect();
        assert_eq!(ended, expected, "every cancelled run ends once, in order");
        let preparations: Vec<&str> = events
            .iter()
            .filter(|event| event.kind == "turn-item.updated")
            .filter_map(|event| event.run_id.as_deref())
            .collect();
        let expected: Vec<&str> = cancelled
            .iter()
            .filter(|run| preparation && text(run, "status") == Some("preparing"))
            .filter(|run| {
                commands.iter().any(|item| {
                    item["runId"] == run["id"]
                        && item["input"] == WORKSPACE_PREPARATION_INPUT
                        && item["status"] == "running"
                })
            })
            .filter_map(|run| text(run, "id"))
            .collect();
        assert_eq!(
            preparations, expected,
            "only a running preparation is cancelled"
        );
        for event in &events {
            assert_eq!(event.payload["status"], "cancelled");
            let run = cancelled
                .iter()
                .find(|run| text(run, "id") == event.run_id.as_deref());
            assert_eq!(
                event.provider_instance_id.as_deref(),
                run.and_then(|run| text(run, "providerInstanceId")),
                "{event:?}"
            );
        }
    }
}

#[test]
fn invariant_a_deleted_threads_requests_can_no_longer_be_answered() {
    let mut draw = Draw::new(0xC0_0006);
    let now = iso(BASE);
    for _ in 0..CASES {
        let requests: Vec<Map<String, Value>> = (0..draw.below(4))
            .map(|n| {
                let mut request = map(json!({ "id": format!("q{n}"), "status": "pending" }));
                if draw.below(2) == 0 {
                    request.insert("nodeId".into(), json!(format!("n{n}")));
                }
                request
            })
            .collect();
        let events = deleted_requests(ID, requests.clone(), &now);
        assert_eq!(events.len(), requests.len());
        for (event, request) in events.iter().zip(&requests) {
            assert_eq!(event.kind, "runtime-request.updated");
            assert_eq!(event.payload["id"], request["id"]);
            assert_eq!(event.payload["status"], "cancelled");
            assert_eq!(event.payload["responseCapability"]["type"], "not_resumable");
            assert_eq!(event.node_id.as_deref(), text(request, "nodeId"));
            assert_eq!(
                (
                    event.run_id.as_deref(),
                    event.provider_instance_id.as_deref()
                ),
                (None, None)
            );
        }
    }
}

#[test]
fn invariant_an_edit_changes_only_a_persons_text_and_unparks_a_command() {
    let mut draw = Draw::new(0xC0_0007);
    let now = iso(BASE);
    for _ in 0..CASES {
        let new_text = *draw.pick(&["", "  ", "fix it", "/compact", "/review now"]);
        if let Err(refusal) = edit_text("r1", new_text) {
            assert!(new_text.trim().is_empty());
            assert_eq!(
                refusal,
                Refusal::Dispatch("Queued run r1 cannot be edited to an empty message.".into())
            );
            continue;
        }
        let mut run = map(
            json!({ "id": "r1", "status": "queued", "rootNodeId": "n1", "providerInstanceId": "codex" }),
        );
        let parked = draw.below(2) == 0;
        if parked {
            run.insert("steerWhenReadyRunId".into(), json!("r0"));
        }
        if draw.below(6) == 0 {
            run.insert("outputSchema".into(), json!({}));
        }
        let message = (draw.below(6) > 0).then(|| {
            let mut message = map(json!({ "id": "m1", "text": "before", "attachments": [] }));
            for key in ["delegatedCompletion", "notification"] {
                if draw.below(6) == 0 {
                    message.insert(key.into(), json!({}));
                }
            }
            if draw.below(6) == 0 {
                message.insert("context".into(), json!({ "guest": {} }));
            }
            message
        });
        let item = (draw.below(2) == 0)
            .then(|| map(json!({ "id": "i1", "messageId": "m1", "text": "before" })));
        let edit = Edit {
            thread_id: ID,
            run_id: "r1",
            new_text,
            context: None,
            now: &now,
        };
        let decided = queued_edit(edit, &run, message.as_ref(), item.clone());
        let Some(message) = message else {
            assert_eq!(
                decided.unwrap_err(),
                Refusal::Dispatch("Queued run r1 has no user message.".into())
            );
            continue;
        };
        let automatic =
            message.contains_key("delegatedCompletion") || message.contains_key("notification");
        let guest = message.contains_key("context");
        match decided {
            Err(Refusal::Dispatch(why)) if automatic => {
                assert_eq!(why, "Automatic completion deliveries cannot be edited.");
            }
            Err(Refusal::Dispatch(why)) => {
                assert!(guest, "{why}");
                assert_eq!(
                    why,
                    "A guest's message cannot be edited. Cancel it instead."
                );
            }
            Err(refusal) => {
                assert!(
                    !automatic && !guest && run.contains_key("outputSchema"),
                    "{refusal:?}"
                );
            }
            Ok(plan) => {
                assert!(!automatic && !guest && !run.contains_key("outputSchema"));
                let unparks = parked && new_text.starts_with('/');
                let kinds: Vec<&str> = plan.events.iter().map(|event| event.kind).collect();
                let mut expected = Vec::new();
                if unparks {
                    expected.push("run.updated");
                }
                expected.push("message.updated");
                if item.is_some() {
                    expected.push("turn-item.updated");
                }
                assert_eq!(kinds, expected);
                if unparks {
                    assert!(!plan.events[0].payload.contains_key("steerWhenReadyRunId"));
                }
                for event in plan
                    .events
                    .iter()
                    .filter(|event| event.kind != "run.updated")
                {
                    assert_eq!(event.payload["text"], json!(new_text));
                    assert_eq!(event.payload["updatedAt"], json!(now));
                }
            }
        }
    }
}

#[test]
fn invariant_resuming_a_queue_releases_every_queued_run_and_nothing_else() {
    let mut draw = Draw::new(0xC0_0008);
    let now = iso(BASE);
    for _ in 0..CASES {
        let thread = thread(&mut draw);
        let runs = runs(&mut draw);
        let message = map(json!({ "id": "m1", "text": "hi" }));
        let automatic = map(json!({ "id": "m1", "text": "hi", "notification": {} }));
        let selected = match draw.below(4) {
            0 => Some(None),
            1 => Some(Some(&message)),
            2 => Some(Some(&automatic)),
            _ => None,
        };
        let usage_limited = draw.below(5) == 0;
        let resume = Resume {
            thread_id: ID,
            runs: &runs,
            selected,
            usage_limited,
            now: &now,
        };
        let decided = queue_resume(&thread, &resume);
        if thread.archived() || thread.deleted() {
            assert_eq!(
                decided.unwrap_err(),
                Refusal::Dispatch("Thread t1 is not active.".into())
            );
            continue;
        }
        if let Some(selected) = selected
            && (selected != Some(&message) || runs.iter().any(is_active))
        {
            assert_eq!(
                decided.unwrap_err(),
                Refusal::Dispatch(
                    "A queued user message can only be sent now while the thread is stopped."
                        .into()
                )
            );
            continue;
        }
        if usage_limited {
            assert!(matches!(decided, Err(Refusal::NotApplied(_))));
            continue;
        }
        let plan = decided.unwrap();
        let queued: Vec<&str> = runs
            .iter()
            .filter(|run| text(run, "status") == Some("queued"))
            .filter_map(|run| text(run, "id"))
            .collect();
        if queued.is_empty() {
            assert_eq!(plan.events.len(), 1);
            assert_eq!(plan.events[0].kind, "thread.metadata-updated");
            assert_eq!(plan.events[0].provider_instance_id, None);
            continue;
        }
        let released: Vec<&str> = plan
            .events
            .iter()
            .filter_map(|event| event.run_id.as_deref())
            .collect();
        assert_eq!(released, queued);
        for event in &plan.events {
            assert_eq!(event.kind, "run.updated");
            assert_eq!(event.payload["queueHeld"], json!(false));
            assert_eq!(event.payload["status"], "queued");
        }
    }
}

#[test]
fn invariant_a_usage_limit_holds_a_queue_only_while_it_is_the_last_word() {
    let mut draw = Draw::new(0xC0_0009);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let instance = *draw.pick(&[Some("codex"), Some("claude"), None]);
        let Some(limited) = instance_latest_executed(&runs, instance) else {
            assert!(
                latest_executed(
                    &runs
                        .iter()
                        .filter(|run| text(run, "providerInstanceId") == instance)
                        .cloned()
                        .collect::<Vec<_>>()
                )
                .is_none()
            );
            continue;
        };
        // The run asked about is the instance's, and none of the instance's ran after it.
        assert_eq!(text(&limited, "providerInstanceId"), instance);
        assert!(runs.contains(&limited));
        // Only a failed run has a root failure to read.
        assert_eq!(
            has_root_failure(&limited),
            text(&limited, "status") == Some("failed")
        );
        let class = *draw.pick(&[Some("usage_limit"), Some("provider_error"), None]);
        let mut failure = Map::new();
        if let Some(class) = class {
            failure.insert("class".into(), json!(class));
        }
        failure.insert("message".into(), json!(*draw.pick(&["limit", "other"])));
        let session_error = *draw.pick(&[None, Some("limit"), Some("other")]);
        let holds = usage_limit_holds_queue(&runs, &limited, &failure, session_error);
        let latest = latest_executed(&runs).and_then(|run| text(run, "id"));
        assert_eq!(
            holds,
            usage_limit(class)
                && session_error.is_none_or(|error| text(&failure, "message") == Some(error))
                && latest == text(&limited, "id"),
            "{runs:?} {failure:?} {session_error:?}"
        );
        assert_eq!(usage_limit(class), class == Some("usage_limit"));
    }
}

#[test]
fn invariant_a_cancellation_reads_a_preparation_only_when_it_cancels_one() {
    let mut draw = Draw::new(0xC0_000A);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let statuses: Vec<&str> = STATUSES
            .iter()
            .copied()
            .filter(|_| draw.below(2) == 0)
            .collect();
        let cancelled = cancelled_runs(&runs, &statuses);
        let preparation = draw.below(2) == 0;
        assert_eq!(
            cancels_preparation(&cancelled, preparation),
            preparation && cancelled.iter().any(|run| run["status"] == "preparing"),
            "{cancelled:?}"
        );
    }
}

#[test]
fn invariant_a_queued_wake_or_delegated_result_follows_the_threads_model() {
    let mut draw = Draw::new(0xC0_000B);
    for _ in 0..CASES {
        let mut message = Map::new();
        if draw.below(2) == 0 {
            message.insert(
                "followsThreadSelection".into(),
                json!(*draw.pick(&[true, false])),
            );
        }
        if draw.below(3) == 0 {
            message.insert("delegatedCompletion".into(), json!({ "parentRunId": "r1" }));
        }
        if draw.below(2) == 0 {
            message.insert(
                "notification".into(),
                json!({ "source": { "kind": *draw.pick(&["monitor", "schedule"]) } }),
            );
        }
        message.insert("createdBy".into(), json!(*draw.pick(&["agent", "user"])));
        let follows = follows_thread_selection(&message);
        // A run whose instance the thread left starts where the thread is; any other as its
        // message says.
        let instance = *draw.pick(&["codex", "claude"]);
        let run = json!({ "modelSelection": { "instanceId": instance, "model": "m" } });
        let thread_selection = json!({ "instanceId": *draw.pick(&["codex", "claude"]) });
        assert_eq!(
            follows_thread(&message, run.as_object().unwrap(), &thread_selection),
            follows || thread_selection["instanceId"] != instance,
            "{message:?} {thread_selection}"
        );
        // A person's message keeps the model it was queued with unless it asks otherwise.
        if message["createdBy"] == "user" && !message.contains_key("delegatedCompletion") {
            assert_eq!(
                follows,
                message.get("followsThreadSelection") == Some(&json!(true)),
                "{message:?}"
            );
        }
        if message.get("followsThreadSelection") == Some(&json!(true))
            || message.contains_key("delegatedCompletion")
        {
            assert!(follows, "{message:?}");
        }
        if follows && message.get("followsThreadSelection") != Some(&json!(true)) {
            assert!(
                message.contains_key("delegatedCompletion")
                    || crate::threads::watches::is_monitor_wake(&message),
                "{message:?}"
            );
        }
    }
}
