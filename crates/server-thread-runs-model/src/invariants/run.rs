//! Invariants for `turns::run`: only snapshots take the batcher, a terminal without a status
//! fails, an earlier turn that ends late does not take the root thread back, a run stops reading only once its turn ended and no work it waits for is left, it owns
//! its provider thread only while its attempt and run are the thread's, a settlement writes its
//! events in order with the turn's status and the reason it stopped, only a run that ended its
//! turn records a checkpoint, the queue behind a completed run waits for it, and work outliving a
//! lost process fails with it.

use std::borrow::Cow;

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::turns::children::{Children, Open, Routing};
use crate::turns::run::{
    Derive, Outlived, Run, STOPPED_BY_PROVIDER, Settled, adapter_thread, as_run_holds, broken,
    checkpoint, child_items, closed_by_settlement, end_outlived, ended_early, final_events,
    opened_turn, owns_provider_thread, queue_now, reports_pending_work, retries_continuation,
    route, should_stop, snapshot_key, subagent_nodes, with_status,
};

type Record = Map<String, Value>;

const NOW: &str = "2026-12-19T09:00:00.000Z";
const STATUSES: &[&str] = &["completed", "interrupted", "failed", "cancelled"];
const DERIVE: Derive = Derive {
    run_signal_item: |run, signal| format!("signal:{run}:{signal}"),
    provider_item: |driver, item| format!("item:{driver}:{item}"),
    failure: |failure| json!({ "shaped": failure }),
};

fn record(value: Value) -> Record {
    value.as_object().cloned().unwrap_or_default()
}

fn run() -> Run {
    Run {
        thread_id: "t1".into(),
        run: record(json!({ "id": "r1", "ordinal": 3, "status": "running",
                            "delegatedCompletion": { "x": 1 } })),
        attempt: record(json!({ "id": "a1", "status": "running" })),
        root_node: record(json!({ "id": "n1", "status": "running", "providerTurnId": "pt" })),
        scope_id: "scope".into(),
        provider_thread_id: "p1".into(),
        provider_thread: record(json!({ "id": "p1", "driver": "codex", "status": "running" })),
        instance_id: "codex".into(),
        session_id: "s1".into(),
        delegated: false,
        related_threads: Vec::new(),
        related_provider_threads: Vec::new(),
    }
}

#[test]
fn invariant_only_snapshots_take_the_batcher_each_under_its_own_entity() {
    let mut draw = Draw::new(0x2B17_0001);
    let kinds = [
        ("node.updated", "node", true),
        ("message.updated", "message", true),
        ("turn_item.updated", "turnItem", true),
        ("plan.updated", "plan", true),
        ("turn.terminal", "turn", false),
        ("provider_thread.updated", "providerThread", false),
        ("subagent.updated", "subagent", false),
    ];
    for _ in 0..CASES {
        let (kind, field, snapshot) = *draw.pick(&kinds);
        let id = format!("e{}", draw.below(4));
        let event = json!({ "type": kind, field: { "id": id } });
        let key = snapshot_key(&event);
        assert_eq!(key.is_some(), snapshot, "{event}");
        if let Some(key) = key {
            assert_eq!(key, format!("{kind}:{id}"));
        }
    }
}

#[test]
fn invariant_a_terminal_without_a_status_fails_and_nothing_else_changes() {
    let mut draw = Draw::new(0x2B17_0002);
    for _ in 0..CASES {
        let kind = *draw.pick(&["turn.terminal", "message.updated"]);
        let status = draw
            .pick(&[json!("completed"), json!(3), Value::Null])
            .clone();
        let mut event = json!({ "type": kind, "status": status, "x": 1 });
        if draw.below(4) == 0 {
            event.as_object_mut().unwrap().remove("status");
        }
        let ingested = with_status(&event);
        if kind == "turn.terminal" && !event["status"].is_string() {
            let mut expected = event.clone();
            expected["status"] = json!("failed");
            assert_eq!(*ingested, expected);
        } else {
            assert_eq!(*ingested, event);
        }
    }
}

#[test]
fn invariant_an_earlier_runs_late_report_leaves_the_root_thread_with_the_run_that_has_it() {
    let mut draw = Draw::new(0x2B17_000C);
    let run = run();
    for _ in 0..CASES {
        let id = *draw.pick(&["p1", "p2"]);
        let status = *draw.pick(&["idle", "active", "error"]);
        let last = draw
            .pick(&[json!(2), json!(3), json!(4), Value::Null])
            .clone();
        let event = json!({ "type": "provider_thread.updated", "providerThread":
            { "id": id, "status": status, "lastRunOrdinal": last, "contextUsage": 7 } });
        let held = as_run_holds(&run, Cow::Borrowed(&event));
        let mut expected = event.clone();
        if id == "p1" && last == 2 {
            expected["providerThread"]["lastRunOrdinal"] = json!(3);
            // An unusable thread stays one.
            if status == "idle" {
                expected["providerThread"]["status"] = json!("active");
            }
        }
        assert_eq!(*held, expected);
    }
}

#[test]
fn invariant_a_run_opens_only_with_its_own_running_turn() {
    let mut draw = Draw::new(0x2B17_000D);
    let run = run();
    for _ in 0..CASES {
        let kind = *draw.pick(&["provider_turn.updated", "turn.terminal"]);
        let status = *draw.pick(&["running", "completed"]);
        let attempt = draw.pick(&[json!("a1"), json!("a2"), Value::Null]).clone();
        let event = json!({ "type": kind, "providerTurn":
            { "id": "turn1", "status": status, "runAttemptId": attempt } });
        let opens = kind == "provider_turn.updated" && status == "running" && attempt == "a1";
        assert_eq!(opened_turn(&run, &event), opens.then_some("turn1"));
    }
}

#[test]
fn invariant_the_terminal_of_a_failed_start_ends_the_root_turn_whatever_else_routes() {
    let mut draw = Draw::new(0x2B17_000A);
    let run = run();
    for _ in 0..CASES {
        let mut routing = Routing::new(&run.identity(), None, Vec::new(), Vec::new());
        let mut children = Children::default();
        let turn = *draw.pick(&["failed-start", "pt", "other"]);
        let thread = *draw.pick(&["p1", "p2"]);
        let event =
            json!({ "type": "turn.terminal", "providerTurnId": turn, "providerThreadId": thread });
        let routed_alone = routing.clone().route(&event, &run.identity());
        let taken = route(
            &mut routing,
            &mut children,
            "failed-start",
            &run.identity(),
            &event,
        );
        if turn == "failed-start" {
            assert!(taken && routing.root_turn_ended, "{event}");
        } else {
            assert_eq!(taken, routed_alone, "{event}");
        }
    }
}

#[test]
fn invariant_settling_closes_the_root_threads_text_and_a_broken_thread_is_forgotten() {
    let mut draw = Draw::new(0x2B17_000B);
    let run = run();
    for _ in 0..CASES {
        let finalized = draw.below(2) == 0;
        let thread = *draw.pick(&["t1", "c1"]);
        let (kind, field) = *draw.pick(&[
            ("message.updated", "message"),
            ("turn_item.updated", "turnItem"),
        ]);
        let held = json!({ "type": kind, field: { "threadId": thread } });
        // Only children may still stream once the root run settled.
        assert_eq!(
            closed_by_settlement(&run, finalized, &held),
            finalized && thread == "t1"
        );
        let disposition = *draw.pick(&["broken", "reusable"]);
        let terminal = (draw.below(2) == 0).then(|| json!({ "threadDisposition": disposition }));
        let status = *draw.pick(&["error", "idle"]);
        let latest = record(json!({ "status": status }));
        assert_eq!(
            broken(terminal.as_ref(), &latest),
            terminal.is_some() && disposition == "broken" || status == "error"
        );
        let flagged = draw.pick(&[json!(true), json!(false), Value::Null]).clone();
        let tasks = draw.pick(&[json!([]), json!(["x"]), Value::Null]).clone();
        let update = json!({ "pendingBackgroundWork": flagged,
                             "providerThread": { "pendingBackgroundTasks": tasks } });
        assert_eq!(
            reports_pending_work(&update),
            flagged == true || tasks == json!(["x"])
        );
    }
}

#[test]
fn invariant_a_run_stops_reading_only_once_its_turn_ended_and_no_awaited_work_is_left() {
    let mut draw = Draw::new(0x2B17_0003);
    for _ in 0..CASES {
        let (owner_lost, pending_work) = (draw.below(2) == 0, draw.below(2) == 0);
        let children = Children::default();
        assert!(!should_stop(None, &children, owner_lost, pending_work));
        let status = *draw.pick(STATUSES);
        let continues = draw.below(2) == 0;
        let terminal = json!({ "status": status, "childTurnsContinue": continues });
        let stops = should_stop(Some(&terminal), &children, owner_lost, pending_work);
        // Background work the run still owns keeps it reading after a completed turn, or a
        // failed one whose process lives on; an interrupted or cancelled turn ends it all.
        let waits_for_work = !owner_lost && pending_work;
        let expected = match status {
            "interrupted" | "cancelled" => true,
            _ => !waits_for_work,
        };
        assert_eq!(stops, expected, "{terminal} {owner_lost} {pending_work}");
    }
}

#[test]
fn invariant_a_run_owns_its_provider_thread_only_while_its_attempt_and_run_are_the_threads() {
    let mut draw = Draw::new(0x2B17_0004);
    let run = run();
    for _ in 0..CASES {
        let attempt = *draw.pick(&[None, Some("a1"), Some("a2")]);
        let ordinal = *draw.pick(&[None, Some(3), Some(4)]);
        let stored = (draw.below(4) != 0).then_some((attempt, ordinal));
        let owns = owns_provider_thread(&run, stored);
        assert_eq!(owns, stored == Some((Some("a1"), Some(3))), "{stored:?}");
    }
}

#[test]
fn invariant_an_adapter_thread_drops_only_the_defaults_the_running_thread_lacked() {
    let mut draw = Draw::new(0x2B17_0005);
    for _ in 0..CASES {
        let mut run = run();
        for (key, value) in [
            ("pendingBackgroundTasks", json!(["x"])),
            ("goal", json!("g")),
        ] {
            if draw.below(2) == 0 {
                run.provider_thread.insert(key.into(), value);
            }
        }
        let driver = *draw.pick(&["codex", "claudeAgent"]);
        let tasks = draw.pick(&[json!([]), json!(["t"])]).clone();
        let goal = draw.pick(&[Value::Null, json!("g")]).clone();
        let reported =
            json!({ "id": "p1", "driver": driver, "pendingBackgroundTasks": tasks, "goal": goal });
        let held = adapter_thread(&run, &reported);
        for (key, default) in [("pendingBackgroundTasks", json!([])), ("goal", Value::Null)] {
            let dropped = driver != "claudeAgent"
                && !run.provider_thread.contains_key(key)
                && reported[key] == default;
            assert_eq!(held.get(key), (!dropped).then_some(&reported[key]));
        }
        assert_eq!(held["id"], "p1");
        assert_eq!(held["driver"], driver);
    }
}

#[test]
fn invariant_a_settlement_writes_its_events_in_order_with_the_turns_status() {
    let mut draw = Draw::new(0x2B17_0006);
    for _ in 0..CASES {
        let run = run();
        let status = *draw.pick(STATUSES);
        let reason = draw.pick(&[None, Some("quota")]).map(str::to_owned);
        let continues = draw.below(3) == 0;
        let broken = draw.below(3) == 0;
        let persisted = draw.pick(&[json!(true), json!(false), Value::Null]).clone();
        let terminal = json!({
            "status": status, "reason": reason, "childTurnsContinue": continues,
            "threadDisposition": if broken { "broken" } else { "reusable" },
            "failureItemPersisted": persisted, "failure": { "class": "unknown" },
            "providerTurnId": "pt", "driver": "codex",
        });
        let mut open = Open::default();
        if draw.below(2) == 0 {
            open.subagents.insert(
                "sa".into(),
                json!({ "id": "sa", "status": "running", "childThreadId": null }),
            );
        }
        let lost_calls: Vec<Record> = (0..draw.below(3))
            .map(|index| {
                record(
                    json!({ "id": format!("call{index}"), "threadId": "t1", "runId": "r1",
                               "nodeId": null, "status": "running" }),
                )
            })
            .collect();
        let request = draw.pick(&[None, Some("stop now")]).map(str::to_owned);
        let latest = record(json!({ "id": "p1", "status": "running" }));
        let events = final_events(
            &run,
            Settled {
                terminal: &terminal,
                latest_provider_thread: &latest,
                open: &open,
                lost_calls: lost_calls.clone(),
                interrupt_request: request.clone(),
                completed_at: NOW,
            },
            &DERIVE,
        );
        let kinds: Vec<&str> = events.iter().map(|event| event.kind).collect();
        // The child work a turn ends comes first, then the lost calls, then the attempt.
        let cascaded = status != "completed"
            && !(status == "failed" && continues)
            && !open.subagents.is_empty();
        let lead = usize::from(cascaded) + lost_calls.len();
        assert!(events.len() >= lead + 4, "{kinds:?}");
        assert_eq!(cascaded, kinds[0] == "subagent.updated", "{kinds:?}");
        for (event, call) in events[usize::from(cascaded)..lead].iter().zip(&lost_calls) {
            assert_eq!(event.payload["id"], call["id"]);
            assert_eq!(event.payload["status"], "interrupted");
        }
        assert_eq!(kinds[lead], "run-attempt.updated");
        let tail = &kinds[kinds.len() - 3..];
        assert_eq!(
            tail,
            ["run.updated", "node.updated", "provider-thread.updated"]
        );
        for event in [
            &events[lead],
            &events[events.len() - 3],
            &events[events.len() - 2],
        ] {
            assert_eq!(event.payload["status"], status);
            assert_eq!(event.payload["completedAt"], NOW);
        }
        let settled_run = &events[events.len() - 3].payload;
        assert!(!settled_run.contains_key("delegatedCompletion"));
        assert_eq!(
            settled_run.get("failure"),
            (status == "failed")
                .then(|| json!({ "shaped": { "class": "unknown" } }))
                .as_ref()
        );
        assert_eq!(
            events[events.len() - 2].payload["checkpointScopeId"],
            "scope"
        );
        let thread = &events[events.len() - 1].payload;
        assert_eq!(thread["status"], if broken { "error" } else { "idle" });
        // Between the attempt and the run: why the run stopped, or the failed turn's error.
        let notes = &events[lead + 1..events.len() - 3];
        let expected: Vec<String> = match status {
            "interrupted" => vec![
                request
                    .clone()
                    .or(reason.clone())
                    .unwrap_or(STOPPED_BY_PROVIDER.into()),
            ],
            "completed" => reason.iter().cloned().collect(),
            "failed" if persisted == false => vec!["error".into()],
            _ => Vec::new(),
        };
        let found: Vec<String> = notes
            .iter()
            .map(|note| match note.payload["type"].as_str() {
                Some("error") => "error".into(),
                _ => note.payload["message"].as_str().unwrap_or_default().into(),
            })
            .collect();
        assert_eq!(found, expected, "{terminal}");
        for note in notes {
            assert_eq!(note.kind, "turn-item.updated");
            assert_eq!(note.run_id.as_deref(), Some("r1"));
        }
    }
}

#[test]
fn invariant_only_a_run_that_ended_its_turn_records_a_checkpoint_and_its_queue_waits_for_it() {
    let run = run();
    for status in STATUSES {
        let effect = checkpoint(&run, status);
        assert_eq!(effect.is_some(), *status != "failed");
        if let Some((command, effect)) = effect {
            assert_eq!(command, "command:effect:checkpoint.capture:r1");
            assert_eq!(effect.request["runId"], "r1");
            assert_eq!(effect.request["scopeId"], "scope");
        }
        let queued = queue_now(Some(status));
        assert_eq!(queued.is_none(), *status == "completed");
        assert_eq!(queued == Some(true), *status == "failed");
        assert_eq!(retries_continuation(Some(status)), *status == "failed");
    }
    assert_eq!(queue_now(None), None);
    assert!(!retries_continuation(None));
}

#[test]
fn invariant_an_ingestion_that_ended_early_fails_the_run_and_keeps_its_thread() {
    let run = run();
    let terminal = ended_early(&run, "why");
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["threadDisposition"], "reusable");
    assert_eq!(terminal["failure"]["message"], "why");
    assert_eq!(terminal["providerThreadId"], "p1");
    assert_eq!(terminal["providerTurnId"], "ingest-failure:r1");
}

#[test]
fn invariant_work_outliving_a_lost_process_fails_with_only_its_own_items_and_nodes() {
    let mut draw = Draw::new(0x2B17_0009);
    let run = run();
    for _ in 0..CASES {
        let child = *draw.pick(&[None, Some("c1")]);
        let mut open = Open::default();
        for index in 0..draw.below(4) {
            let thread = *draw.pick(&["c1", "c2"]);
            open.child_turn_items.insert(
                format!("ci{index}"),
                json!({ "id": format!("ci{index}"), "threadId": thread }),
            );
            let node_thread = draw
                .pick(&[json!("c1"), json!("c2"), json!("t1"), Value::Null])
                .clone();
            let node_id = *draw.pick(&["sa", "x"]);
            open.nodes.insert(
                format!("{node_id}{index}"),
                json!({ "id": format!("{node_id}{index}"), "threadId": node_thread }),
            );
        }
        if draw.below(2) == 0 {
            open.nodes
                .insert("sa".into(), json!({ "id": "sa", "threadId": "t1" }));
        }
        if let Some(child) = child {
            for id in child_items(&open, child) {
                assert_eq!(open.child_turn_items[&id]["threadId"], child);
            }
        }
        // Its own node, and only with a child thread, that thread's nodes.
        let nodes = subagent_nodes(&open, "sa", child);
        for (id, node) in &open.nodes {
            let its = id == "sa" || child.is_some_and(|child| node["threadId"] == child);
            assert_eq!(nodes.contains(id), its, "{id} {node}");
        }
        let item_type = *draw.pick(&["subagent", "command_execution"]);
        let item = (draw.below(2) == 0).then(|| {
            record(json!({ "id": "i-sa", "type": item_type, "runId": "r1", "status": "running" }))
        });
        let events = end_outlived(
            &run,
            Outlived {
                subagent: json!({ "id": "sa", "status": "running", "childThreadId": child }),
                item: item.clone(),
                child_items: Vec::new(),
                nodes: Vec::new(),
            },
            NOW,
        );
        assert!(
            events
                .iter()
                .all(|event| event.payload["status"] == "failed")
        );
        let ended_item = events.iter().any(|event| event.payload["id"] == "i-sa");
        assert_eq!(ended_item, item.is_some() && item_type == "subagent");
        assert!(events.iter().any(|event| event.kind == "subagent.updated"));
    }
}
