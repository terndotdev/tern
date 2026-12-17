//! Invariants for `turns::begin`: a run goes to a provider thread on the selected instance that
//! records the run and the handoffs it takes, and a run started from a message writes its rows
//! once, in order, with a checkpoint scope only when it starts at once and a workspace item only
//! when it prepares one, a fork transfer resolved before the run and consumed after its message,
//! and a handoff named by the run and its row, never beside a model switch.

use serde_json::{Map, Value, json};
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::plan::Event;
use crate::turns::begin::{
    Begin, BeginFork, BeginIds, BeginMessage, BeginSwitch, Destination, SwitchHandoff, destination,
    hand_over, rows,
};
use crate::turns::intake::previous_work_started_at;

const ID: &str = "t1";
/// 2026-12-02T08:00:00.000Z.
const BASE: i64 = 1_796_198_400_000;

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn signal(run_id: &str, signal: &str) -> String {
    format!("turn-item:run:{run_id}:signal:{signal}")
}

fn kinds(events: &[Event]) -> Vec<&'static str> {
    events.iter().map(|event| event.kind).collect()
}

fn position(events: &[Event], kind: &str) -> usize {
    events
        .iter()
        .position(|event| event.kind == kind)
        .unwrap_or_else(|| panic!("no {kind} in {:?}", kinds(events)))
}

fn handoff(id: &str) -> Value {
    json!({
        "id": id,
        "strategy": "full_thread_summary",
        "summaryText": "What happened.",
        "fromProviderThreadIds": ["pt0"],
        "toProviderThreadId": "pt1",
    })
}

fn provider_thread(draw: &mut Draw) -> Map<String, Value> {
    map(json!({
        "id": "pt1",
        "driver": "codex",
        "providerInstanceId": *draw.pick(&["codex", "claude"]),
        "providerSessionId": if draw.below(3) == 0 { Value::Null } else { json!("s0") },
        "status": *draw.pick(&["active", "error", "not_loaded"]),
        "firstRunOrdinal": if draw.below(3) == 0 { Value::Null } else { json!(1) },
        "lastRunOrdinal": 1,
        "handoffIds": ["h0"],
    }))
}

#[test]
fn invariant_a_run_goes_to_a_provider_thread_on_the_selected_instance() {
    let mut draw = Draw::new(0xBE61_0001);
    let now = iso(BASE);
    for _ in 0..CASES {
        let reused = (draw.below(3) != 0).then(|| provider_thread(&mut draw));
        let switching = draw.below(2) == 0;
        let ordinal = 2 + draw.below(5) as i64;
        let to = Destination {
            instance: "claude",
            driver: "claudeAgent",
            thread_id: ID,
            ordinal,
            now: &now,
            switching,
            session: "session:claude:t1",
            pending: "pending-thread",
        };
        let (id, thread) = destination(reused.clone(), &to);
        assert_eq!(text(&thread, "id"), Some(id.as_str()));
        assert_eq!(text(&thread, "updatedAt"), Some(now.as_str()));
        match &reused {
            None => {
                assert_eq!(id, "pending-thread");
                assert_eq!(text(&thread, "providerInstanceId"), Some("claude"));
                assert_eq!(
                    text(&thread, "providerSessionId"),
                    Some("session:claude:t1")
                );
                assert_eq!(thread["firstRunOrdinal"], json!(ordinal));
                assert_eq!(thread["lastRunOrdinal"], json!(ordinal));
            }
            Some(reused) if switching => {
                assert_eq!(text(&thread, "providerInstanceId"), Some("claude"));
                // A session it had is kept; one it lacked is the selected instance's.
                let session = if reused["providerSessionId"].is_null() {
                    json!("session:claude:t1")
                } else {
                    reused["providerSessionId"].clone()
                };
                assert_eq!(thread["providerSessionId"], session);
                assert_eq!(thread["lastRunOrdinal"], reused["lastRunOrdinal"]);
            }
            Some(reused) => {
                assert_eq!(thread["providerInstanceId"], reused["providerInstanceId"]);
                assert_eq!(thread["providerSessionId"], reused["providerSessionId"]);
                assert_eq!(thread["lastRunOrdinal"], json!(ordinal));
            }
        }
        let mut handed = thread.clone();
        let taken: Vec<Value> = (0..3).map(|at| handoff(&format!("h{}", at + 1))).collect();
        let given: Vec<Option<&Value>> = taken
            .iter()
            .map(|handoff| (draw.below(2) == 0).then_some(handoff))
            .collect();
        hand_over(&mut handed, ordinal, [given[0], given[1], given[2]], &now);
        let status = if thread["status"] == "error" {
            "error"
        } else {
            "active"
        };
        assert_eq!(text(&handed, "status"), Some(status));
        assert_eq!(handed["lastRunOrdinal"], json!(ordinal));
        let first = if thread["firstRunOrdinal"].is_null() {
            json!(ordinal)
        } else {
            thread["firstRunOrdinal"].clone()
        };
        assert_eq!(handed["firstRunOrdinal"], first);
        // The handoffs it takes follow the ones it had, in order.
        let mut ids = thread["handoffIds"].as_array().cloned().unwrap_or_default();
        ids.extend(given.iter().flatten().map(|handoff| handoff["id"].clone()));
        assert_eq!(handed["handoffIds"], json!(ids));
    }
}

/// The state a message's run is started from, drawn.
struct Drawn {
    prepare: Option<Value>,
    fresh: bool,
    wakes: bool,
    side_chat: bool,
    native: Option<bool>,
    sourceless: bool,
    side_chat_handoff: bool,
    switch: Option<bool>,
    legacy: bool,
    superseded: bool,
    notification: bool,
    completion: bool,
    restart: bool,
}

impl Drawn {
    fn new(draw: &mut Draw) -> Self {
        let side_chat = draw.below(3) == 0;
        let native = (draw.below(3) == 0).then(|| draw.below(2) == 0);
        let sourceless = side_chat && native.is_none() && draw.below(2) == 0;
        Self {
            prepare: (draw.below(3) == 0).then(|| json!({ "mode": "worktree" })),
            fresh: draw.below(4) == 0,
            wakes: draw.below(2) == 0,
            side_chat,
            native,
            sourceless,
            side_chat_handoff: side_chat && draw.below(2) == 0,
            switch: (draw.below(3) == 0).then(|| draw.below(2) == 0),
            legacy: draw.below(5) == 0,
            superseded: draw.below(5) == 0,
            notification: draw.below(4) == 0,
            completion: draw.below(5) == 0,
            restart: draw.below(5) == 0,
        }
    }
}

#[test]
fn invariant_a_started_run_writes_its_rows_once_in_order() {
    let mut draw = Draw::new(0xBE61_0002);
    let now = iso(BASE);
    let selection = json!({ "instanceId": "codex", "model": "gpt-5.5" });
    let transfer = map(json!({ "id": "x1", "type": "fork", "status": "pending" }));
    let source_run = map(json!({
        "id": "r0",
        "providerInstanceId": "claude",
        "modelSelection": { "instanceId": "claude", "model": "opus" },
    }));
    let covered = vec![source_run.clone()];
    let fork_handoff = handoff("h-fork");
    let switch_handoff = handoff("h-switch");
    let side_chat_handoff = handoff("h-side");
    let legacy = handoff("h-legacy");
    let transfer_id = json!("x2");
    let source_instance = json!("claude");
    let notification = json!({ "kind": "wake", "title": "Done" });
    let completion = json!({ "parentRunId": "r0", "generation": 1, "taskIds": [] });
    let attachments: Vec<Value> = Vec::new();
    for _ in 0..CASES {
        let drawn = Drawn::new(&mut draw);
        let runs: Vec<Map<String, Value>> = (1..=draw.below(4) as i64)
            .map(|ordinal| {
                map(json!({
                    "id": format!("r{ordinal}"),
                    "ordinal": ordinal,
                    "startedAt": if draw.below(2) == 0 { json!(iso(BASE - 1000 * ordinal)) } else { Value::Null },
                }))
            })
            .collect();
        let preparing = drawn.prepare.is_some();
        let fork = drawn.native.map(|native| BeginFork {
            transfer: &transfer,
            source_run: &source_run,
            native,
            handoff: &fork_handoff,
        });
        let switch = drawn.switch.map(|prepared| BeginSwitch {
            covered: &covered,
            prepared: prepared.then(|| SwitchHandoff {
                transfer_id: &transfer_id,
                handoff: &switch_handoff,
                source_instance: &source_instance,
                source_point: json!({ "runId": "r0" }),
                base_point: Value::Null,
            }),
        });
        let handing_over = switch.is_some() || fork.is_some() || drawn.sourceless;
        let events = rows(Begin {
            thread_id: ID,
            run_id: "r9",
            ordinal: 9,
            instance: "codex",
            driver: "codex",
            model_selection: &selection,
            cwd: "/work",
            now: &now,
            message: BeginMessage {
                message_id: "m1",
                created_by: "user",
                creation_source: "web",
                scheduled_task_id: None,
                attachments: &attachments,
                sender_thread_id: None,
                context: None,
                prepare: drawn.prepare.as_ref(),
                restart_continuation_of: drawn.restart.then_some("r1"),
                manual_continuation_of: None,
                usage_limit_continuation_of: None,
                fresh_context: drawn.fresh,
            },
            ids: BeginIds {
                attempt: "a9",
                root_node: "n9",
                scope: "scope:t1",
                message_item: "item:m1",
                preparation_item: "item:prepare",
                signal,
            },
            text: "Hello",
            notification: drawn.notification.then_some(&notification),
            completion: drawn.completion.then_some(&completion),
            wake_notice: None,
            wakes: drawn.wakes,
            runs: &runs,
            provider_thread_id: "pt1",
            provider_thread: map(json!({ "id": "pt1" })),
            handing_over,
            side_chat: drawn.side_chat,
            legacy: drawn.legacy.then_some(&legacy),
            fork,
            sourceless: drawn.sourceless.then_some(&transfer),
            side_chat_handoff: drawn.side_chat_handoff.then_some(&side_chat_handoff),
            switch,
            superseded: drawn
                .superseded
                .then(|| map(json!({ "id": "x0", "status": "superseded" }))),
            model_switch: json!({ "from": "claude" }),
        });
        let kinds = kinds(&events);
        for once in [
            "provider-thread.updated",
            "run.created",
            "run-attempt.created",
            "message.updated",
        ] {
            assert_eq!(
                kinds.iter().filter(|kind| **kind == once).count(),
                1,
                "{kinds:?}"
            );
        }
        let thread_at = position(&events, "provider-thread.updated");
        let run_at = position(&events, "run.created");
        let attempt_at = position(&events, "run-attempt.created");
        let node_at = position(&events, "node.updated");
        let message_at = position(&events, "message.updated");
        assert!(thread_at < run_at && run_at < attempt_at && attempt_at < node_at);
        assert!(node_at < message_at);
        // The path that hands context over names no driver.
        assert_eq!(events[thread_at].driver.is_none(), handing_over);
        let run = &events[run_at].payload;
        assert_eq!(
            text(run, "status"),
            Some(if preparing { "preparing" } else { "starting" })
        );
        assert_eq!(run.contains_key("workspacePreparation"), preparing);
        assert_eq!(run.get("freshContext") == Some(&json!(true)), drawn.fresh);
        let started = previous_work_started_at(&runs).filter(|_| drawn.wakes);
        assert_eq!(run.get("workStartedAt"), started.as_ref());
        // A handoff the run takes is named by it; one beside a model switch never is.
        let handoff = drawn
            .switch
            .filter(|prepared| *prepared)
            .map(|_| &switch_handoff)
            .or(drawn.native.filter(|native| !native).map(|_| &fork_handoff));
        let named = handoff.or(drawn.legacy.then_some(&legacy));
        assert_eq!(
            run["contextHandoffId"],
            named.map_or(Value::Null, |handoff| handoff["id"].clone())
        );
        // A scope only for a run that starts at once; a workspace item, last, only for one that
        // prepares.
        assert_eq!(
            kinds.contains(&"checkpoint-scope.created"),
            !preparing,
            "{kinds:?}"
        );
        assert_eq!(
            events[node_at].payload["checkpointScopeId"].is_null(),
            preparing
        );
        let last = events.last().unwrap();
        assert_eq!(text(&last.payload, "id") == Some("item:prepare"), preparing);
        let item_at = events
            .iter()
            .position(|event| text(&event.payload, "id") == Some("item:m1"))
            .unwrap();
        assert!(message_at < item_at);
        let item = &events[item_at];
        // A notice shows instead of the message, with no model switch.
        assert_eq!(
            text(&item.payload, "type") == Some("notification"),
            drawn.notification
        );
        assert_eq!(
            item.payload.contains_key("modelSwitch"),
            handoff.is_none() && !drawn.notification
        );
        let row = format!(
            "turn-item:run:r9:signal:context-handoff:{}",
            handoff.map_or("", |handoff| handoff["id"].as_str().unwrap_or_default())
        );
        let has_row = events
            .iter()
            .any(|event| text(&event.payload, "id") == Some(row.as_str()));
        assert_eq!(
            has_row,
            handoff.is_some() && (!drawn.side_chat || drawn.switch.is_some())
        );
        // A fork transfer resolves before the provider thread takes it, and, unless the provider
        // forks natively, is consumed after the message that carried it.
        let transfers: Vec<(usize, &str)> = events
            .iter()
            .enumerate()
            .filter(|(_, event)| {
                event.kind == "context-transfer.updated" && text(&event.payload, "id") == Some("x1")
            })
            .map(|(at, event)| (at, text(&event.payload, "status").unwrap_or_default()))
            .collect();
        match (drawn.native, drawn.sourceless) {
            (None, false) => assert!(transfers.is_empty()),
            (Some(true), _) => {
                assert_eq!(transfers.len(), 1);
                assert!(transfers[0].0 < thread_at);
            }
            _ => {
                assert_eq!(transfers.len(), 2);
                assert_eq!(transfers[0].1, "resolved_portable");
                assert!(transfers[0].0 < thread_at);
                assert_eq!(transfers[1].1, "consumed");
                assert!(transfers[1].0 > message_at);
            }
        }
        assert_eq!(
            kinds.contains(&"context-transfer.created"),
            drawn.switch == Some(true)
        );
    }
}
