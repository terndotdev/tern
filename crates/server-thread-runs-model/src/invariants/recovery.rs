//! Invariants for `turns::recovery` and `turns::restart_note`: a run rewinds only when it was
//! marked running with an attempt, a thread holding work recovery does not port is left as it
//! is, the held queue keeps its delivery order, an open item ends cancelled and stops streaming, a
//! continuation runs only on its own live provider thread and counts every process loss, cut work
//! is noted once on the latest run that started on the provider thread that awaited it, and
//! merged work keeps what was there first and each entry once.

use std::collections::HashSet;

use serde_json::{Value, json};
use tern_server_wire::time::{iso, parse_millis};

use super::{CASES, Draw};
use crate::turns::recovery::{
    LostWork, PROCESS_BOUND, Projection, REPLAY_SAFE, Record, cancelled_item, continuation_effect,
    continuation_run, delivery_order, has_open_awaited_work, may_rewind, replaced_continuation,
    rewind, unported,
};
use crate::turns::restart_note::{self, Work, never_started, ran_after};

const THREAD: &str = "t1";
/// 2026-12-02T08:00:00.000Z.
const NOW: i64 = 1_796_198_400_000;
const RUN_STATUSES: &[&str] = &[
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
const OPEN: &[&str] = &["pending", "running", "waiting", "completed", "cancelled"];
/// Mostly one instance and driver, so a run, its provider thread and its session often agree.
const INSTANCES: &[&str] = &["codex", "codex", "codex", "claude"];
const DRIVERS: &[&str] = &["codex", "codex", "codex", "claudeAgent"];
const PROVIDER_THREADS: &[&str] = &["pt1", "pt2"];

fn map(value: Value) -> Record {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn maybe(draw: &mut Draw, value: impl FnOnce(&mut Draw) -> Value) -> Value {
    if draw.below(2) == 0 {
        Value::Null
    } else {
        value(draw)
    }
}

fn time(draw: &mut Draw) -> Value {
    json!(iso(NOW - 60_000 * (1 + draw.below(60) as i64)))
}

/// A thread's records as recovery reads them, with the runs the provider accepted.
struct Case {
    projection: Projection,
    accepted: HashSet<String>,
}

fn thread(draw: &mut Draw) -> Record {
    let relationship = draw
        .pick(&[Value::Null, Value::Null, json!("subagent")])
        .clone();
    map(json!({
        "id": THREAD,
        "providerInstanceId": draw.pick(INSTANCES),
        "lineage": { "relationshipToParent": relationship },
        "creationSource": draw.pick(&["provider", "web", "mcp"]),
        "archivedAt": if draw.below(6) == 0 { time(draw) } else { Value::Null },
        "deletedAt": Value::Null,
        "settledOverride": if draw.below(6) == 0 { json!("settled") } else { Value::Null },
        "snoozedUntil": match draw.below(6) {
            0 => json!(iso(NOW + 60_000)),
            1 => json!(iso(NOW - 60_000)),
            _ => Value::Null,
        },
        "limitRecovery": if draw.below(3) == 0 {
            json!({ "autoResume": true, "requestId": null })
        } else {
            Value::Null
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

fn run(draw: &mut Draw, ordinal: usize) -> Record {
    let id = format!("r{ordinal}");
    let status = *draw.pick(RUN_STATUSES);
    let mut run = map(json!({
        "id": id,
        "threadId": THREAD,
        "ordinal": ordinal,
        "status": status,
        "providerThreadId": draw.pick(PROVIDER_THREADS),
        "providerInstanceId": draw.pick(INSTANCES),
        "activeAttemptId": maybe(draw, |_| json!(format!("a{ordinal}"))),
        "rootNodeId": format!("n{ordinal}"),
        "userMessageId": format!("m{ordinal}"),
        "startedAt": maybe(draw, time),
        "completedAt": maybe(draw, time),
    }));
    if draw.below(3) == 0 {
        run.insert("queuePosition".into(), json!(draw.below(5)));
    }
    if draw.below(3) == 0 {
        run.insert("queueHeld".into(), json!(true));
    }
    if draw.below(4) == 0 {
        run.insert(
            "restartContinuationOfRunId".into(),
            json!(format!("r{}", draw.below(ordinal.max(1)))),
        );
    }
    if draw.below(5) == 0 {
        run.insert("usageLimitContinuationOfRunId".into(), json!("r0"));
    }
    if draw.below(3) == 0 {
        run.insert("restartCancelledBackgroundWork".into(), work(draw));
    }
    run
}

fn task(draw: &mut Draw) -> Value {
    json!({
        "taskId": format!("w{}", draw.below(4)),
        "kind": draw.pick(&["command", "subagent", "monitor"]),
        "description": "background",
        "awaited": draw.below(2) == 0,
        "parentTaskId": maybe(draw, |draw| json!(format!("w{}", draw.below(4)))),
    })
}

pub(super) fn projection(draw: &mut Draw) -> Projection {
    let thread = thread(draw);
    let runs: Vec<Record> = (1..=draw.below(6))
        .map(|ordinal| run(draw, ordinal))
        .collect();
    let mut attempts = Vec::new();
    let mut nodes = Vec::new();
    let mut provider_turns = Vec::new();
    let mut messages = Vec::new();
    for run in &runs {
        let run_id = text(run, "id").unwrap_or_default();
        nodes.push(map(json!({
            "id": run["rootNodeId"], "runId": run_id, "status": draw.pick(OPEN),
        })));
        let Some(attempt) = text(run, "activeAttemptId") else {
            continue;
        };
        attempts.push(map(json!({
            "id": attempt, "runId": run_id, "rootNodeId": run["rootNodeId"],
            "status": draw.pick(&["pending", "running", "completed"]),
        })));
        if draw.below(2) == 0 {
            provider_turns.push(map(json!({
                "id": format!("turn-{attempt}"),
                "providerThreadId": run["providerThreadId"],
                "runAttemptId": attempt,
                "nodeId": run["rootNodeId"],
                "ordinal": draw.below(3),
                "status": draw.pick(&["pending", "running", "completed", "failed", "interrupted", "cancelled"]),
            })));
        }
        if draw.below(3) == 0 {
            messages.push(map(json!({
                "id": format!("stream-{run_id}"), "runId": run_id, "nodeId": run["rootNodeId"],
                "streaming": true,
            })));
        }
    }
    let mut provider_threads: Vec<Record> = Vec::new();
    for id in PROVIDER_THREADS {
        if draw.below(4) == 0 {
            continue;
        }
        provider_threads.push({
            let driver = *draw.pick(DRIVERS);
            let pending: Vec<Value> = (0..draw.below(3)).map(|_| task(draw)).collect();
            map(json!({
                "id": id,
                "appThreadId": THREAD,
                "providerInstanceId": draw.pick(INSTANCES),
                "providerSessionId": "s1",
                "driver": driver,
                "status": draw.pick(&["active", "idle", "closed"]),
                "ownerNodeId": maybe(draw, |_| json!("n1")),
                "nativeThreadRef": {
                    "driver": if draw.below(5) == 0 { "other" } else { driver },
                    "nativeId": maybe(draw, |_| json!(format!("native-{id}"))),
                    "strength": draw.pick(&["strong", "strong", "weak"]),
                },
                "pendingBackgroundTasks": pending,
            }))
        });
    }
    let sessions = (0..draw.below(4).min(1))
        .map(|_| {
            map(json!({
                "id": "s1",
                "providerInstanceId": draw.pick(INSTANCES),
                "driver": draw.pick(DRIVERS),
                "status": draw.pick(&["running", "ready", "stopped", "error"]),
                "extensionStatuses": if draw.below(2) == 0 { json!([]) } else { json!([{ "id": "x" }]) },
                "silentSince": "2026-12-01T00:00:00.000Z",
                "lastError": maybe(draw, |_| json!("boom")),
            }))
        })
        .collect();
    let requests = (0..draw.below(4))
        .map(|index| {
            map(json!({
                "id": format!("q{index}"),
                "kind": draw.pick(&["user_input", "approval", "dynamic_tool_call", "auth_refresh"]),
                "status": "pending",
                "nodeId": format!("n{}", 1 + draw.below(5)),
                "responseCapability": { "type": draw.pick(&["live", "live", "message"]) },
            }))
        })
        .collect::<Vec<_>>();
    let mut items: Vec<Record> = (0..draw.below(6))
        .map(|index| {
            let kind = *draw.pick(&[
                "command_execution",
                "subagent",
                "dynamic_tool",
                "assistant_message",
                "user_message",
                "secret_request",
            ]);
            // An item of a run sits on its root node; one without, on a node of its own.
            let run = (draw.below(2) == 0).then(|| 1 + draw.below(5));
            map(json!({
                "id": format!("i{index}"),
                "type": kind,
                "status": draw.pick(OPEN),
                "runId": run.map(|run| format!("r{run}")),
                "nodeId": run.map_or(format!("free{index}"), |run| format!("n{run}")),
                "providerThreadId": draw.pick(PROVIDER_THREADS),
                "origin": draw.pick(&["provider_native", "app_owned"]),
                "childThreadId": maybe(draw, |_| json!("child")),
                "title": "work",
                "command": "cargo build",
                "nativeItemRef": { "nativeId": format!("w{}", draw.below(4)) },
                "secretStatus": "pending",
                "streaming": true,
            }))
        })
        .collect();
    for request in &requests {
        if draw.below(2) == 0 {
            items.push(map(json!({
                "id": format!("item-{}", request["id"].as_str().unwrap_or_default()),
                "type": "user_input_request",
                "status": "pending",
                "requestId": request["id"],
                "nodeId": request["nodeId"],
                "questions": [{ "question": *draw.pick(&["Which one?", "  "]) }],
            })));
        }
    }
    let subagents = if draw.below(8) == 0 {
        vec![map(
            json!({ "id": "sub1", "origin": draw.pick(&["provider_native", "app_owned"]) }),
        )]
    } else {
        Vec::new()
    };
    Projection {
        thread,
        runs,
        attempts,
        nodes,
        subagents,
        sessions,
        provider_threads,
        provider_turns,
        requests,
        messages,
        items,
    }
}

fn case(draw: &mut Draw) -> Case {
    let projection = projection(draw);
    let accepted = projection
        .runs
        .iter()
        .filter(|_| draw.below(2) == 0)
        .filter_map(|run| text(run, "id").map(str::to_owned))
        .collect();
    Case {
        projection,
        accepted,
    }
}

/// Half the time, a thread whose runs, provider threads and session agree on the instance and
/// driver, unarchived and awake, so a continuation's other conditions decide.
fn coherent(draw: &mut Draw, mut case: Case) -> Case {
    if draw.below(2) == 0 {
        return case;
    }
    let projection = &mut case.projection;
    for key in ["archivedAt", "settledOverride", "snoozedUntil"] {
        projection.thread.insert(key.into(), Value::Null);
    }
    let instance = projection.thread["providerInstanceId"].clone();
    for run in &mut projection.runs {
        run.insert("providerInstanceId".into(), instance.clone());
    }
    for provider_thread in &mut projection.provider_threads {
        provider_thread.insert("providerInstanceId".into(), instance.clone());
        provider_thread.insert("driver".into(), json!("codex"));
        provider_thread.insert("ownerNodeId".into(), Value::Null);
        provider_thread.insert(
            "nativeThreadRef".into(),
            json!({ "driver": "codex", "nativeId": "native", "strength": "strong" }),
        );
    }
    for session in &mut projection.sessions {
        session.insert("providerInstanceId".into(), instance.clone());
        session.insert("driver".into(), json!("codex"));
    }
    case
}

/// The projection once the runs the provider never accepted are rewound.
fn rewound(case: &Case) -> Projection {
    let mut projection = case.projection.clone();
    for run in &mut projection.runs {
        if may_rewind(run) && !case.accepted.contains(text(run, "id").unwrap_or_default()) {
            rewind(run);
        }
    }
    projection
}

#[test]
fn invariant_a_run_rewinds_only_when_it_was_marked_running_with_an_attempt() {
    let mut draw = Draw::new(0x5EED_1101);
    for _ in 0..CASES {
        let mut run = run(&mut draw, 1);
        let status = text(&run, "status").unwrap_or_default().to_owned();
        let started = !run["startedAt"].is_null();
        let attempt = !run["activeAttemptId"].is_null();
        if !may_rewind(&run) {
            assert!(
                !attempt || !(status == "running" || (status == "starting" && started)),
                "{run:?}"
            );
            continue;
        }
        assert!(attempt, "{run:?}");
        assert!(
            status == "running" || (status == "starting" && started),
            "{run:?}"
        );
        rewind(&mut run);
        assert_eq!(text(&run, "status"), Some("starting"));
        assert!(run["startedAt"].is_null());
        assert!(
            never_started(&run) || run.contains_key("restartContinuationOfRunId"),
            "{run:?}"
        );
    }
}

#[test]
fn invariant_a_thread_holding_unported_work_is_left_as_it_is() {
    let mut draw = Draw::new(0x5EED_1102);
    for _ in 0..CASES {
        let case = case(&mut draw);
        let projection = rewound(&case);
        let live: Vec<&Record> = projection
            .runs
            .iter()
            .filter(|run| {
                matches!(
                    text(run, "status"),
                    Some("preparing" | "starting" | "running" | "waiting")
                )
            })
            .collect();
        let delegated = projection
            .subagents
            .iter()
            .any(|subagent| text(subagent, "origin") != Some("provider_native"));
        let waiting = live
            .iter()
            .any(|run| text(run, "status") == Some("waiting"));
        let thread = &projection.thread;
        let delegated_thread = thread["lineage"]["relationshipToParent"] == "subagent"
            && thread.get("creationSource") != Some(&json!("provider"));
        let left = unported(&projection, &live);
        assert_eq!(
            left.is_some(),
            delegated || waiting || delegated_thread,
            "{projection:?}"
        );
        // The first reason found is the one it names.
        if delegated {
            assert_eq!(left, Some("delegated tasks"));
        } else if waiting {
            assert_eq!(left, Some("a run waiting on background work"));
        }
    }
}

#[test]
fn invariant_the_held_queue_keeps_its_delivery_order() {
    let mut draw = Draw::new(0x5EED_1105);
    for _ in 0..CASES {
        let queued: Vec<Record> = (1..=draw.below(8))
            .map(|ordinal| run(&mut draw, ordinal))
            .collect();
        let ordered = delivery_order(&queued);
        assert_eq!(ordered.len(), queued.len());
        for run in &queued {
            assert!(ordered.contains(run));
        }
        let key = |run: &Record| {
            let ordinal = run["ordinal"].as_i64().unwrap_or_default();
            (
                run.get("queuePosition")
                    .and_then(Value::as_i64)
                    .unwrap_or(ordinal),
                ordinal,
            )
        };
        assert!(
            ordered
                .windows(2)
                .all(|pair| key(&pair[0]) <= key(&pair[1])),
            "{ordered:?}"
        );
    }
}

#[test]
fn invariant_a_continuation_runs_only_on_its_own_live_provider_thread() {
    let mut draw = Draw::new(0x5EED_1106);
    let mut continued = 0;
    for _ in 0..CASES * 4 {
        let drawn = case(&mut draw);
        let case = coherent(&mut draw, drawn);
        let projection = rewound(&case);
        let Some(run) = continuation_run(&projection, NOW) else {
            continue;
        };
        continued += 1;
        let thread = &projection.thread;
        assert!(thread["archivedAt"].is_null() && thread["deletedAt"].is_null());
        assert_ne!(thread["settledOverride"], "settled");
        assert!(
            thread["snoozedUntil"]
                .as_str()
                .and_then(parse_millis)
                .is_none_or(|until| until <= NOW)
        );
        assert!(!never_started(&run) && text(&run, "status") != Some("queued"));
        assert_eq!(
            thread.get("providerInstanceId"),
            run.get("providerInstanceId")
        );
        let provider_thread = projection
            .provider_threads
            .iter()
            .find(|candidate| candidate.get("id") == run.get("providerThreadId"))
            .expect("the run's provider thread");
        let native = &provider_thread["nativeThreadRef"];
        assert_eq!(native["strength"], "strong");
        assert!(!native["nativeId"].is_null());
        assert_eq!(native["driver"], provider_thread["driver"]);
        assert!(provider_thread["ownerNodeId"].is_null());
        assert_ne!(provider_thread["status"], "closed");
        assert_eq!(
            provider_thread.get("providerInstanceId"),
            run.get("providerInstanceId")
        );
        let session = projection
            .sessions
            .iter()
            .find(|session| session.get("id") == provider_thread.get("providerSessionId"))
            .expect("the provider thread's session");
        assert_eq!(session.get("driver"), provider_thread.get("driver"));
    }
    assert!(continued > 10, "{continued}");
}

#[test]
fn invariant_a_continuation_counts_every_process_loss() {
    let mut draw = Draw::new(0x5EED_1107);
    let mut continued = 0;
    for _ in 0..CASES * 4 {
        let drawn = case(&mut draw);
        let case = coherent(&mut draw, drawn);
        let projection = rewound(&case);
        let Some(run) = continuation_run(&projection, NOW) else {
            continue;
        };
        continued += 1;
        let run_id = text(&run, "id").unwrap_or_default();
        let replaced = replaced_continuation(&run);
        let settled = matches!(text(&run, "status"), Some("completed" | "waiting"));
        match text(&run, "restartContinuationOfRunId") {
            Some(previous) if !settled => assert_eq!(
                replaced.as_deref(),
                Some(format!("effect:restart-continuation:{previous}").as_str())
            ),
            _ => assert_eq!(replaced, None),
        }
        let previous = match draw.below(3) {
            0 => Some(
                json!({ "type": "provider-runtime.continue", "processLossCount": draw.below(4) }),
            ),
            1 => Some(json!({ "type": "checkpoint.capture", "processLossCount": 7 })),
            _ => None,
        };
        let effect = continuation_effect(&run, previous.as_ref());
        assert_eq!(effect.id, format!("effect:restart-continuation:{run_id}"));
        assert_eq!(effect.request["type"], "provider-runtime.continue");
        assert_eq!(effect.request["sourceRunId"], run_id);
        let carried = previous
            .as_ref()
            .filter(|request| request["type"] == "provider-runtime.continue")
            .map_or(0, |request| {
                request["processLossCount"].as_i64().unwrap_or(0)
            });
        assert_eq!(effect.request["processLossCount"], json!(1 + carried));
    }
    assert!(continued > 10, "{continued}");
}

#[test]
fn invariant_a_cancelled_item_ends_and_stops_streaming() {
    let mut draw = Draw::new(0x5EED_1108);
    let now = iso(NOW);
    for _ in 0..CASES {
        let case = case(&mut draw);
        for item in &case.projection.items {
            let cancelled = cancelled_item(item, &now);
            assert_eq!(text(&cancelled, "status"), Some("cancelled"));
            assert_eq!(text(&cancelled, "completedAt"), Some(now.as_str()));
            assert_eq!(text(&cancelled, "updatedAt"), Some(now.as_str()));
            let secret = text(item, "type") == Some("secret_request")
                && text(item, "secretStatus") == Some("pending");
            if secret {
                assert_eq!(text(&cancelled, "secretStatus"), Some("cancelled"));
            } else if item.contains_key("streaming") {
                assert_eq!(cancelled["streaming"], false);
            }
            for (key, value) in item {
                if !matches!(
                    key.as_str(),
                    "status" | "completedAt" | "updatedAt" | "streaming" | "secretStatus"
                ) {
                    assert_eq!(cancelled.get(key), Some(value), "{key}");
                }
            }
        }
    }
}

#[test]
fn invariant_cut_work_is_noted_once_on_the_latest_run_that_started_on_its_provider_thread() {
    assert!(PROCESS_BOUND.iter().all(|kind| !REPLAY_SAFE.contains(kind)));
    let mut draw = Draw::new(0x5EED_1109);
    let mut noted_any = 0;
    for _ in 0..CASES * 2 {
        let case = case(&mut draw);
        let projection = rewound(&case);
        let mut lost = LostWork::default();
        for item in &projection.items {
            lost.record_item(item, &projection);
        }
        for provider_thread in &projection.provider_threads {
            lost.record_roster(provider_thread);
        }
        let mut noted = HashSet::new();
        for (run, payload) in lost.notes(&projection.runs) {
            noted_any += 1;
            let run_id = text(run, "id").unwrap_or_default();
            assert_eq!(text(&payload, "runId"), Some(run_id));
            assert!(noted.insert(run_id.to_owned()), "{run_id} noted twice");
            assert!(!never_started(run));
            assert!(!matches!(
                text(run, "status"),
                Some("queued" | "rolled_back")
            ));
            // No later run started on the same provider thread.
            assert!(!projection.runs.iter().any(|other| {
                other.get("id") != run.get("id")
                    && other.get("providerThreadId") == run.get("providerThreadId")
                    && !never_started(other)
                    && !matches!(text(other, "status"), Some("queued" | "rolled_back"))
                    && ran_after(other, run)
            }));
            let work: Vec<Work> = payload["restartCancelledBackgroundWork"]
                .as_array()
                .expect("the cut work")
                .iter()
                .filter_map(Value::as_object)
                .cloned()
                .collect();
            let before = restart_note::work_of(run);
            assert!(!work.is_empty());
            assert_eq!(&work[..before.len()], &before[..]);
            assert_eq!(restart_note::merge(&work, &work), work);
        }
        // A provider thread an owner node holds lists nothing recovery records.
        for provider_thread in &projection.provider_threads {
            if provider_thread["ownerNodeId"].is_null() {
                continue;
            }
            let mut owned = LostWork::default();
            owned.record_roster(provider_thread);
            assert!(owned.notes(&projection.runs).is_empty());
        }
    }
    assert!(noted_any > CASES / 10, "{noted_any}");
}

#[test]
fn invariant_awaited_roster_work_keeps_a_provider_thread_waiting() {
    let mut draw = Draw::new(0x5EED_110C);
    for _ in 0..CASES {
        let case = case(&mut draw);
        let projection = Projection {
            items: Vec::new(),
            ..rewound(&case)
        };
        for provider_thread in &projection.provider_threads {
            let awaited = provider_thread["ownerNodeId"].is_null()
                && provider_thread["pendingBackgroundTasks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_object)
                    .any(|task| {
                        restart_note::is_awaited(&restart_note::cancelled_roster_task_work(task))
                    });
            assert_eq!(
                has_open_awaited_work(&projection, provider_thread),
                awaited,
                "{provider_thread:?}"
            );
        }
    }
}

#[test]
fn invariant_merged_work_keeps_what_was_there_first_and_each_entry_once() {
    let mut draw = Draw::new(0x5EED_110A);
    for _ in 0..CASES {
        let current: Vec<Work> = restart_note::work_of(&map(json!({
            "restartCancelledBackgroundWork": work(&mut draw),
        })));
        let added: Vec<Work> = restart_note::work_of(&map(json!({
            "restartCancelledBackgroundWork": work(&mut draw),
        })));
        let merged = restart_note::merge(&current, &added);
        assert_eq!(&merged[..current.len()], &current[..]);
        for entry in &added {
            assert!(
                merged.iter().any(|kept| kept.get("id") == entry.get("id")),
                "{entry:?}"
            );
        }
        let ids: Vec<&Value> = merged[current.len()..]
            .iter()
            .map(|entry| &entry["id"])
            .collect();
        let unique: HashSet<String> = ids.iter().map(|id| id.to_string()).collect();
        assert_eq!(unique.len(), ids.len());
        assert_eq!(restart_note::merge(&merged, &added), merged);
    }
}
