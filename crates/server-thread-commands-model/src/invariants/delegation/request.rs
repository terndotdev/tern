//! Invariants for what a delegated task's request decides (`threads::delegation::request`): an
//! agent delegates only from its latest active run, or the latest run a native subagent outlives;
//! a request is refused unless that run holds its node and is not stopping, reading only as far
//! as it reached; an accepted one writes the child, the task, its node and item, the child's first
//! message and the transfer on the ids it names; only a refusal own mode applies is recorded; and
//! `delegated_task` keeps only the task's runs' nodes and their requests.

use serde_json::{Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};

use super::super::{CASES, Draw};
use super::{record, text};
use crate::threads::control;
use crate::threads::delegation::request::{
    Ids, ParentReads, Refused, Request, RequestReads, decide, latest_run, parent_run, preparing,
    refusal_answer, replay, scope_to_runs, work_state,
};
use crate::threads::delegation::{Progress, Record, runs_after};
use crate::threads::plan::{Event, Plan, Refusal};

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
/// 2026-12-02T08:00:00.000Z.
const NOW: i64 = 1_796_198_400_000;

/// A request's records, and what it asked of them, in order.
#[derive(Default)]
struct Store {
    thread: Option<Result<Thread, Unreadable>>,
    runs: Vec<Record>,
    native: bool,
    stopping: bool,
    node: Option<Record>,
    driver: Option<Result<String, String>>,
    count: i64,
    provider_turn: Option<Record>,
    ordinal: i64,
    message: Option<Result<Plan, Refusal>>,
    source_point: Value,
    dispatched: Option<(Record, Value)>,
    asked: Vec<&'static str>,
}

impl ParentReads for Store {
    type Error = ();

    fn stored_thread(&mut self, _: &str) -> Result<Option<Result<Thread, Unreadable>>, ()> {
        self.asked.push("thread");
        Ok(self.thread.clone())
    }

    fn runs(&mut self, _: &str) -> Result<Vec<Record>, ()> {
        self.asked.push("runs");
        Ok(self.runs.clone())
    }

    fn native_subagent(&mut self, _: &str, _: &str) -> Result<bool, ()> {
        self.asked.push("native");
        Ok(self.native)
    }
}

impl RequestReads for Store {
    fn stopping(&mut self, _: &str, _: &str) -> Result<bool, ()> {
        self.asked.push("stopping");
        Ok(self.stopping)
    }

    fn node(&mut self, _: &str, _: &str) -> Result<Option<Record>, ()> {
        self.asked.push("node");
        Ok(self.node.clone())
    }

    fn driver(&mut self, _: &str) -> Result<Result<String, String>, ()> {
        self.asked.push("driver");
        Ok(self.driver.clone().unwrap_or(Ok("claudeAgent".into())))
    }

    fn task_count(&mut self, _: &str) -> Result<i64, ()> {
        self.asked.push("count");
        Ok(self.count)
    }

    fn provider_turn(&mut self, _: &str, _: &Record) -> Result<Option<Record>, ()> {
        self.asked.push("turn");
        Ok(self.provider_turn.clone())
    }

    fn next_item_ordinal(&mut self, _: &str) -> Result<i64, ()> {
        self.asked.push("ordinal");
        Ok(self.ordinal)
    }

    fn first_message(
        &mut self,
        child: &Record,
        dispatch: &Value,
    ) -> Result<Result<Plan, Refusal>, ()> {
        self.asked.push("message");
        self.dispatched = Some((child.clone(), dispatch.clone()));
        Ok(self.message.take().unwrap_or_else(|| Ok(Plan::default())))
    }

    fn source_point(&mut self, _: &str, _: &Record) -> Result<Value, ()> {
        self.asked.push("point");
        Ok(self.source_point.clone())
    }
}

fn parent(draw: &mut Draw) -> Thread {
    let mut thread = record(json!({
        "createdBy": "user", "creationSource": "web", "id": "P", "projectId": "p",
        "title": "Parent", "providerInstanceId": "codex",
        "modelSelection": { "instanceId": "codex", "model": "gpt" },
        "runtimeMode": "full-access", "interactionMode": "default", "branch": "main",
        "worktreePath": "/work", "activeProviderThreadId": "pt",
        "forkedFrom": null, "createdAt": "2026-12-01T00:00:00.000Z",
        "updatedAt": "2026-12-01T00:00:00.000Z",
        "archivedAt": if draw.below(6) == 0 { json!("2026-12-01T00:00:00.000Z") } else { Value::Null },
        "deletedAt": null, "delegatedFrom": "X", "historyOrigin": "Y",
    }));
    match draw.below(3) {
        0 => {}
        1 => {
            thread.insert("lineage".into(), json!({ "rootThreadId": "P" }));
        }
        _ => {
            thread.insert("lineage".into(), json!({ "rootThreadId": "root" }));
        }
    }
    // A parent the child cannot be written back from.
    if draw.below(12) == 0 {
        thread.remove("projectId");
    }
    Thread(thread)
}

fn runs(draw: &mut Draw) -> Vec<Record> {
    (0..draw.below(5))
        .map(|index| {
            let id = if index == 0 {
                "R".to_owned()
            } else {
                format!("o{index}")
            };
            record(json!({
                "id": id,
                "status": *draw.pick(STATUSES),
                "ordinal": draw.below(6),
                "rootNodeId": if draw.below(8) == 0 { Value::Null } else { json!("root") },
                "providerThreadId": "pt",
                "providerInstanceId": "codex",
            }))
        })
        .collect()
}

fn request(draw: &mut Draw) -> Request {
    Request {
        command_id: "c".into(),
        parent_thread_id: "P".into(),
        parent_run_id: "R".into(),
        parent_node_id: "N".into(),
        task: "Survey the repository".into(),
        title: (draw.below(2) == 0).then(|| "Survey".to_owned()),
        model_selection: json!({ "instanceId": "claude", "model": "opus" }),
        runtime_mode: "auto".into(),
        interaction_mode: "plan".into(),
        workspace_strategy: (draw.below(3) == 0).then(|| json!({ "type": "worktree" })),
        completion_wake: (draw.below(2) == 0).then(|| "always".to_owned()),
        created_by: "agent".into(),
        creation_source: "mcp".into(),
        started: false,
    }
}

fn ids() -> Ids {
    Ids {
        task: "node:c".into(),
        child: "thread:c".into(),
        message: "message:c".into(),
        item: "item:c".into(),
        transfer: "transfer:c".into(),
    }
}

/// The child's first message: a plan whose run the child creates, unless it is refused or
/// creates none.
fn message(draw: &mut Draw) -> Result<Plan, Refusal> {
    let created = |thread: &str| Event {
        kind: "run.created",
        thread_id: thread.into(),
        payload: record(json!({ "id": "child-run", "status": "starting" })),
        ..Event::default()
    };
    match draw.below(8) {
        0 => Err(Refusal::Dispatch("no".into())),
        1 => Ok(Plan {
            events: vec![created("elsewhere")],
            ..Plan::default()
        }),
        _ => Ok(Plan {
            events: vec![created("thread:c")],
            ..Plan::default()
        }),
    }
}

fn store(draw: &mut Draw) -> Store {
    let mut store = Store {
        thread: match draw.below(12) {
            0 => None,
            1 => Some(Err(Unreadable)),
            _ => Some(Ok(parent(draw))),
        },
        runs: runs(draw),
        native: draw.below(2) == 0,
        stopping: draw.below(6) == 0,
        node: match draw.below(6) {
            0 => None,
            1 => Some(record(json!({ "runId": "o1" }))),
            _ => Some(record(json!({ "runId": "R" }))),
        },
        driver: (draw.below(10) == 0).then(|| Err("No driver.".to_owned())),
        count: draw.below(4) as i64,
        provider_turn: (draw.below(2) == 0).then(|| record(json!({ "id": "turn" }))),
        ordinal: 1 + draw.below(9) as i64,
        source_point: if draw.below(4) == 0 {
            Value::Null
        } else {
            json!({ "turnItemId": "old", "runId": "R", "threadId": "P", "extra": 1 })
        },
        ..Store::default()
    };
    store.message = Some(message(draw));
    store
}

/// The reads a request makes, in order, up to where `decide` stops.
const READS: &[&str] = &[
    "thread", "runs", "stopping", "node", "driver", "count", "turn", "ordinal", "message", "point",
];

#[test]
fn invariant_a_request_delegates_only_from_its_active_run_and_node_and_reads_only_as_far_as_it_reached()
 {
    let mut draw = Draw::new(0x5EED_4001);
    for case in 0..CASES {
        let mut store = store(&mut draw);
        let request = request(&mut draw);
        let (thread, runs) = (store.thread.clone(), store.runs.clone());
        let (native, stopping, node) = (store.native, store.stopping, store.node.clone());
        let driver = store.driver.clone();
        let message = store
            .message
            .as_ref()
            .and_then(|plan| plan.as_ref().err().cloned());
        let creates = matches!(&store.message, Some(Ok(plan))
            if plan.events.iter().any(|event| event.thread_id == "thread:c"));
        let decided = decide(&mut store, &request, &ids(), NOW).unwrap();

        // Where the decision stopped, and the refusal it stops with.
        let refused = |cause: &str| Some(Refusal::Dispatch(cause.into()));
        let (reached, refusal) = 'expected: {
            let parent = match &thread {
                None => break 'expected (1, Some(Refusal::Missing)),
                Some(Err(_)) => break 'expected (1, Some(Refusal::NotApplied(String::new()))),
                Some(Ok(parent)) => parent,
            };
            let not_active = refused("Parent run R is not active.");
            let Some(run) = runs.iter().find(|run| text(run, "id") == Some("R")) else {
                break 'expected (2, not_active);
            };
            // A native subagent is asked of only the latest run of an unarchived thread with no
            // run under way.
            let asks_native = !control::is_active(run)
                && !parent.archived()
                && !runs.iter().any(control::is_active)
                && latest_run(&runs).and_then(|latest| text(latest, "id")) == Some("R");
            assert_eq!(store.asked.contains(&"native"), asks_native, "case {case}");
            if !control::is_active(run) && !(asks_native && native) {
                break 'expected (2, not_active);
            }
            if stopping {
                break 'expected (3, refused("Parent run R is stopping."));
            }
            if node.as_ref().and_then(|node| text(node, "runId")) != Some("R")
                || run["rootNodeId"].is_null()
            {
                break 'expected (4, refused("Parent node N is not part of active run R."));
            }
            if let Some(Err(cause)) = driver {
                break 'expected (5, refused(&cause));
            }
            if !parent.has("projectId") {
                break 'expected (6, Some(Refusal::NotApplied(String::new())));
            }
            if message.is_some() {
                break 'expected (9, message);
            }
            if !creates {
                break 'expected (
                    9,
                    refused("Delegated child thread thread:c did not create a run."),
                );
            }
            (10, None)
        };
        let asked: Vec<_> = store
            .asked
            .iter()
            .copied()
            .filter(|read| *read != "native")
            .collect();
        assert_eq!(asked, READS[..reached], "case {case}");
        match (decided, refusal) {
            (Err(Refusal::NotApplied(_)), Some(Refusal::NotApplied(_))) | (Ok(_), None) => {}
            (Err(got), Some(expected)) => assert_eq!(got, expected, "case {case}"),
            (got, expected) => panic!("case {case}: {got:?} where {expected:?}"),
        }
    }
}

#[test]
fn invariant_a_delegation_writes_its_child_task_node_item_and_transfer_on_the_ids_it_names() {
    let mut draw = Draw::new(0x5EED_4002);
    let mut accepted = 0;
    for case in 0..CASES {
        let mut store = store(&mut draw);
        let request = request(&mut draw);
        let Ok(Ok(decision)) = decide(&mut store, &request, &ids(), NOW) else {
            continue;
        };
        accepted += 1;
        let Some(Ok(parent)) = store.thread.clone() else {
            panic!("case {case}: accepted without its parent");
        };
        let kinds: Vec<_> = decision
            .plan
            .events
            .iter()
            .map(|event| event.kind)
            .collect();
        assert_eq!(
            kinds,
            [
                "thread.created",
                "node.updated",
                "subagent.updated",
                "turn-item.updated",
                "run.created",
                "context-transfer.created",
            ],
            "case {case}"
        );
        let [child, node, task, item, _, transfer] = &decision.plan.events[..] else {
            unreachable!();
        };
        // The child is the parent's thread, less what stays with the parent.
        let payload = &child.payload;
        assert_eq!(child.thread_id, "thread:c");
        assert!(!payload.contains_key("delegatedFrom") && !payload.contains_key("historyOrigin"));
        assert_eq!(payload["projectId"], parent.0["projectId"], "case {case}");
        let root = parent
            .get("lineage")
            .map_or(json!("P"), |lineage| lineage["rootThreadId"].clone());
        assert_eq!(
            payload["lineage"],
            json!({ "parentThreadId": "P", "relationshipToParent": "subagent", "rootThreadId": root })
        );
        assert_eq!(payload["forkedFrom"]["nodeId"], "node:c");
        assert_eq!(payload["providerInstanceId"], "claude");
        assert_eq!(
            (&payload["runtimeMode"], &payload["interactionMode"]),
            (&json!("auto"), &json!("plan"))
        );
        // A child that waits for its own worktree does not start in the parent's.
        let worktree = request.workspace_strategy.is_some();
        assert_eq!(payload["worktreePath"].is_null(), worktree, "case {case}");
        assert_eq!(payload["branch"].is_null(), worktree, "case {case}");
        assert!(payload["archivedAt"].is_null() && payload["deletedAt"].is_null());
        // The parent's records name the task, under the parent's run.
        for event in [node, task, item] {
            assert_eq!(event.thread_id, "P");
            assert_eq!(event.run_id.as_deref(), Some("R"));
            assert_eq!(event.node_id.as_deref(), Some("node:c"));
        }
        assert_eq!(task.payload["childThreadId"], "thread:c");
        assert_eq!(task.payload["origin"], "app_owned");
        assert_eq!(
            task.payload.contains_key("completionWake"),
            request.completion_wake.is_some(),
            "case {case}"
        );
        assert_eq!(item.payload["ordinal"], json!(store.ordinal));
        assert_eq!(
            item.payload["providerTurnId"],
            store
                .provider_turn
                .as_ref()
                .map_or(Value::Null, |turn| turn["id"].clone())
        );
        let title = request
            .title
            .clone()
            .unwrap_or_else(|| child.payload["title"].as_str().unwrap().to_owned());
        assert_eq!(item.payload["title"], json!(title), "case {case}");
        assert_eq!(node.payload["rootNodeId"], "root");
        // The child's first message is its task, sent by the parent, and waits for a worktree
        // only when the request asks for one.
        let (written, dispatch) = store.dispatched.clone().unwrap();
        assert_eq!(&written, payload);
        assert_eq!(dispatch["threadId"], "thread:c");
        assert_eq!(dispatch["senderThreadId"], "P");
        assert_eq!(dispatch["messageId"], "message:c");
        assert_eq!(dispatch["text"], json!(request.task));
        let mode = ["start_immediately", "defer_start"][usize::from(worktree)];
        assert_eq!(dispatch["dispatchMode"]["type"], mode, "case {case}");
        // The transfer names the run the message created, from the parent's turn item.
        assert_eq!(transfer.thread_id, "thread:c");
        assert_eq!(transfer.run_id.as_deref(), Some("child-run"));
        assert_eq!(transfer.payload["id"], "transfer:c");
        assert_eq!(transfer.payload["targetRunId"], "child-run");
        assert_eq!(transfer.payload["sourcePoint"]["turnItemId"], "item:c");
        assert!(transfer.payload["sourcePoint"].get("extra").is_none());
        assert_eq!(text(&decision.child_run, "id"), Some("child-run"));
        assert_eq!(preparing(&decision.child_run), None);
    }
    assert!(accepted > CASES / 10, "only {accepted} accepted");
}

#[test]
fn invariant_an_agent_delegates_from_its_latest_active_run_or_the_latest_one_a_subagent_outlives() {
    let mut draw = Draw::new(0x5EED_4003);
    for case in 0..CASES {
        let mut store = store(&mut draw);
        let found = parent_run(&mut store, "P").unwrap();
        let Some(Ok(thread)) = &store.thread else {
            assert!(found.is_none(), "case {case}");
            assert_eq!(store.asked, ["thread"], "case {case}");
            continue;
        };
        let runs = &store.runs;
        if let Some(active) = runs.iter().rev().find(|run| control::is_active(run)) {
            assert_eq!(found.as_ref(), Some(active), "case {case}");
            assert_eq!(store.asked, ["thread", "runs"], "case {case}");
            continue;
        }
        let latest = latest_run(runs);
        let asks = !thread.archived() && latest.is_some();
        assert_eq!(store.asked.contains(&"native"), asks, "case {case}");
        let expected = latest.filter(|_| asks && store.native);
        assert_eq!(found.as_ref(), expected, "case {case}");
        assert!(
            found.is_none_or(|run| text(&run, "status") != Some("queued")),
            "case {case}"
        );
    }
}

#[test]
fn invariant_only_a_refusal_own_mode_applies_is_recorded_and_a_retry_replays_only_an_accepted_command()
 {
    let refusals = [
        Refusal::Missing,
        Refusal::Dispatch("cause".into()),
        Refusal::NotApplied("what".into()),
        Refusal::Failed {
            name: "Error",
            message: "failed".into(),
        },
        Refusal::Caused {
            name: "Error",
            message: "caused".into(),
            cause: Value::Null,
        },
    ];
    for refusal in refusals {
        // Only what own mode does not apply goes unrecorded, so a retry decides it again.
        match refusal_answer(refusal.clone(), "P") {
            Refused::NotApplied(message) => {
                assert_eq!(message, "tern-server does not apply what yet.")
            }
            // The rest records the cause the dispatch was refused with.
            Refused::Rejected(message) => assert_eq!(
                message,
                match &refusal {
                    Refusal::Missing => "No orchestration projection exists for thread P.",
                    Refusal::Dispatch(cause) => cause,
                    Refusal::Failed { message, .. } | Refusal::Caused { message, .. } => message,
                    Refusal::NotApplied(_) => panic!("own mode recorded what it does not apply"),
                }
            ),
        }
    }
    assert_eq!(replay("c", true, Some("ignored".into())), Ok(()));
    let again = replay("c", false, Some("Parent run R is not active.".into())).unwrap_err();
    assert!(
        again.starts_with("Command c was previously rejected") && again.ends_with("not active.")
    );
    assert!(replay("c", false, None).is_err());
}

#[test]
fn invariant_a_task_answers_with_only_its_runs_nodes_and_their_requests() {
    let mut draw = Draw::new(0x5EED_4004);
    for case in 0..CASES {
        let runs: Vec<Record> = ["a", "b", "c"]
            .into_iter()
            .filter(|_| draw.below(2) == 0)
            .map(|id| record(json!({ "id": id })))
            .collect();
        let nodes: Vec<Value> = (0..draw.below(6))
            .map(|index| {
                let run = draw.pick(&[Some("a"), Some("b"), Some("c"), Some("z"), None]);
                json!({ "id": format!("n{index}"), "runId": run })
            })
            .collect();
        let requests: Vec<Value> = (0..draw.below(6))
            .map(|_| match draw.below(4) {
                0 => json!({ "id": "q" }),
                _ => json!({ "nodeId": format!("n{}", draw.below(7)) }),
            })
            .collect();
        let mut records = json!({ "task": {}, "requests": requests, "nodes": nodes });
        scope_to_runs(&mut records, &runs);
        let ran = |id: &str| runs.iter().any(|run| text(run, "id") == Some(id));
        let kept_nodes: Vec<_> = nodes
            .iter()
            .filter(|node| node["runId"].as_str().is_some_and(ran))
            .cloned()
            .collect();
        assert_eq!(records["nodes"], json!(kept_nodes), "case {case}");
        let kept: Vec<_> = requests
            .iter()
            .filter(|request| {
                request["nodeId"]
                    .as_str()
                    .is_none_or(|id| kept_nodes.iter().any(|node| node["id"] == id))
            })
            .cloned()
            .collect();
        assert_eq!(records["requests"], json!(kept), "case {case}");
        // Nothing else of the records changes, and the keys keep their order.
        let keys: Vec<_> = records.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["task", "requests", "nodes"]);
    }
    let progress = |working, result_available| Progress {
        working,
        result_available,
        only_awaits_user_run: false,
        result_run: None,
    };
    assert_eq!(work_state(&progress(true, true)), "working");
    assert_eq!(work_state(&progress(false, true)), "result_available");
    assert_eq!(work_state(&progress(false, false)), "waiting_for_children");
}

#[test]
fn invariant_a_commands_runs_take_each_runs_last_update_of_that_thread_in_place() {
    let mut draw = Draw::new(0x5EED_4005);
    for case in 0..CASES {
        let runs: Vec<Record> = (0..draw.below(4))
            .map(|index| record(json!({ "id": format!("r{index}"), "version": 0 })))
            .collect();
        let events: Vec<Event> = (0..draw.below(6))
            .map(|version| Event {
                kind: draw.pick(&[
                    "run.updated",
                    "run.updated",
                    "run.created",
                    "thread.updated",
                ]),
                thread_id: draw.pick(&["T", "T", "U"]).to_string(),
                payload: record(
                    json!({ "id": format!("r{}", draw.below(5)), "version": version + 1 }),
                ),
                ..Event::default()
            })
            .collect();
        let after = runs_after(runs.clone(), "T", &events);
        assert_eq!(after.len(), runs.len(), "case {case}");
        for (before, after) in runs.iter().zip(&after) {
            assert_eq!(before["id"], after["id"], "case {case}");
            let last = events
                .iter()
                .rev()
                .find(|event| {
                    event.kind == "run.updated"
                        && event.thread_id == "T"
                        && event.payload["id"] == before["id"]
                })
                .map_or(before, |event| &event.payload);
            assert_eq!(after, last, "case {case}");
        }
    }
}
