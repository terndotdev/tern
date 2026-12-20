//! Invariants for the commands the delegation tools send (`threads::delegation::commands` and
//! `followup`): resolving a delivery settles the task once and takes only it off its wake, a wake
//! policy delivers a held result only for the live run that waited, a cancel marks only a task
//! still owed its result, and a message to a child continues only an open task and records
//! exactly the task it starts.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;

use serde_json::{Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};

use super::super::{CASES, Draw};
use super::{DELIVERIES, TASK_STATUSES, child, record, text, thread};
use crate::threads::delegation::commands::{
    CommandReads, Resolution, cancel_marker, resolve, wake_policy,
};
use crate::threads::delegation::follow::FollowReads;
use crate::threads::delegation::followup::{
    FollowUpReads, Gap, NewTask, Owner, Sent, allowed, owner, record as record_follow_up,
};
use crate::threads::delegation::{Reads, Record, delivery_state, live, task_terminal};
use crate::threads::plan::{Event, Refusal};

/// Every record the delegation commands and their follower read, with what was asked, in order.
#[derive(Default)]
pub(super) struct Store {
    pub(super) threads: HashMap<String, Result<Thread, Unreadable>>,
    pub(super) runs: HashMap<String, Vec<Record>>,
    pub(super) messages: HashMap<String, Record>,
    pub(super) tasks: HashMap<String, Vec<Record>>,
    pub(super) background: HashSet<String>,
    pub(super) children: HashMap<String, crate::threads::delegation::Child>,
    pub(super) asked: Vec<String>,
}

impl Reads for Store {
    type Error = Infallible;

    fn message(&mut self, thread_id: &str, message_id: &str) -> Result<Option<Record>, Infallible> {
        self.asked.push(format!("message:{thread_id}:{message_id}"));
        Ok(self.messages.get(message_id).cloned())
    }

    fn run(&mut self, run_id: &str) -> Result<Option<Record>, Infallible> {
        self.asked.push(format!("run:{run_id}"));
        Ok(self
            .runs
            .values()
            .flatten()
            .find(|run| text(run, "id") == Some(run_id))
            .cloned())
    }

    fn tasks(&mut self, thread_id: &str) -> Result<Vec<Record>, Infallible> {
        self.asked.push(format!("tasks:{thread_id}"));
        Ok(self.tasks.get(thread_id).cloned().unwrap_or_default())
    }

    fn message_count(&mut self, thread_id: &str) -> Result<i64, Infallible> {
        self.asked.push(format!("count:{thread_id}"));
        Ok(3)
    }

    fn thread_run(&mut self, thread_id: &str, run_id: &str) -> Result<Option<Record>, Infallible> {
        self.asked.push(format!("thread_run:{thread_id}:{run_id}"));
        Ok(self
            .runs
            .get(thread_id)
            .and_then(|runs| runs.iter().find(|run| text(run, "id") == Some(run_id)))
            .cloned())
    }

    fn capturing(&mut self, run_id: &str) -> Result<bool, Infallible> {
        self.asked.push(format!("capturing:{run_id}"));
        Ok(false)
    }

    fn thread(&mut self, thread_id: &str) -> Result<Option<Thread>, Infallible> {
        self.asked.push(format!("thread:{thread_id}"));
        Ok(self.threads.get(thread_id).cloned().and_then(Result::ok))
    }
}

impl FollowReads for Store {
    fn thread_runs(&mut self, thread_id: &str) -> Result<Vec<Record>, Infallible> {
        self.asked.push(format!("runs:{thread_id}"));
        Ok(self.runs.get(thread_id).cloned().unwrap_or_default())
    }

    fn background_pending(&mut self, thread_id: &str) -> Result<bool, Infallible> {
        self.asked.push(format!("background:{thread_id}"));
        Ok(self.background.contains(thread_id))
    }
}

impl CommandReads for Store {
    fn stored_thread(
        &mut self,
        thread_id: &str,
    ) -> Result<Option<Result<Thread, Unreadable>>, Infallible> {
        self.asked.push(format!("thread:{thread_id}"));
        Ok(self.threads.get(thread_id).cloned())
    }

    fn child(
        &mut self,
        child_id: &str,
    ) -> Result<Option<crate::threads::delegation::Child>, Infallible> {
        self.asked.push(format!("child:{child_id}"));
        Ok(self.children.get(child_id).cloned())
    }
}

impl FollowUpReads for Store {
    fn provider_turn(&mut self, thread_id: &str, _: &Record) -> Result<Option<Record>, Infallible> {
        self.asked.push(format!("turn:{thread_id}"));
        Ok(Some(record(json!({ "id": "provider-turn" }))))
    }

    fn next_item_ordinal(&mut self, thread_id: &str) -> Result<i64, Infallible> {
        self.asked.push(format!("ordinal:{thread_id}"));
        Ok(9)
    }
}

fn state(task: &Record) -> Option<&str> {
    delivery_state(task)
}

/// A parent thread (missing, unreadable or stored), its task `T` and sibling `S` from run `P`,
/// the run, the cohort that may carry them, and the wake message and run it may name.
fn parent_store(draw: &mut Draw) -> Store {
    let mut store = Store::default();
    match draw.below(10) {
        0 => {}
        1 => {
            store.threads.insert("parent".into(), Err(Unreadable));
        }
        _ => {
            store
                .threads
                .insert("parent".into(), Ok(thread("parent", draw)));
        }
    }
    let task = |id: &str, draw: &mut Draw| {
        let mut task = record(json!({
            "id": id,
            "threadId": "parent",
            "origin": *draw.pick(&["app_owned", "app_owned", "app_owned", "provider"]),
            "status": *draw.pick(TASK_STATUSES),
            "completionWake": *draw.pick(&["always", "settled_only"]),
            "completionDelivery": draw.pick(DELIVERIES).map(|state| json!({ "state": state })),
        }));
        if draw.below(5) != 0 {
            task.insert("runId".into(), json!("P"));
        }
        task
    };
    let mut tasks = vec![task("S", draw)];
    if draw.below(8) != 0 {
        tasks.push(task("T", draw));
    }
    store.tasks.insert("parent".into(), tasks);
    let mut runs = Vec::new();
    if draw.below(5) != 0 {
        let carried = match draw.below(4) {
            0 => json!(["T"]),
            1 => json!(["S", "T"]),
            2 => json!(["S"]),
            _ => json!([]),
        };
        let delivery = if draw.below(4) == 0 {
            Value::Null
        } else {
            json!({ "generation": 2, "messageId": "wake", "taskIds": carried })
        };
        runs.push(record(json!({
            "id": "P",
            "status": *draw.pick(&["running", "completed", "interrupted"]),
            "delegatedCompletion": {
                "disposition": *draw.pick(&["open", "open", "stopped"]),
                "nextGeneration": 3,
                "delivery": delivery,
            },
        })));
    }
    if draw.below(3) != 0 {
        store.messages.insert(
            "wake".into(),
            record(json!({ "id": "wake", "runId": "W", "text": "" })),
        );
        if draw.below(4) != 0 {
            runs.push(record(json!({
                "id": "W",
                "status": *draw.pick(&["queued", "queued", "running"]),
                "userMessageId": "wake",
            })));
        }
    }
    store.runs.insert("parent".into(), runs);
    store
}

/// The refusal the parent and its task give before anything else is read, if any.
fn refused(store: &Store, outcome: &Result<impl std::fmt::Debug, Refusal>, case: usize) -> bool {
    match store.threads.get("parent") {
        None => {
            assert!(matches!(outcome, Err(Refusal::Missing)), "case {case}");
            assert_eq!(store.asked, ["thread:parent"], "case {case}");
            return true;
        }
        Some(Err(_)) => {
            assert!(
                matches!(outcome, Err(Refusal::NotApplied(_))),
                "case {case}"
            );
            assert_eq!(store.asked, ["thread:parent"], "case {case}");
            return true;
        }
        Some(Ok(_)) => {}
    }
    if target(store).is_none() {
        assert!(matches!(outcome, Err(Refusal::Dispatch(_))), "case {case}");
        assert_eq!(
            store.asked,
            ["thread:parent", "tasks:parent"],
            "case {case}"
        );
        return true;
    }
    false
}

/// The app-owned task `T`.
fn target(store: &Store) -> Option<Record> {
    store.tasks["parent"]
        .iter()
        .find(|task| text(task, "id") == Some("T") && text(task, "origin") == Some("app_owned"))
        .cloned()
}

fn run_of(store: &Store, id: &str) -> Option<Record> {
    store.runs["parent"]
        .iter()
        .find(|run| text(run, "id") == Some(id))
        .cloned()
}

#[test]
fn invariant_resolving_a_delivery_settles_the_task_once_and_takes_only_it_off_its_wake() {
    let mut draw = Draw::new(0x5EED_2801);
    for case in 0..CASES {
        let mut store = parent_store(&mut draw);
        let resolution = match draw.below(3) {
            0 => Resolution::Acknowledge { observed_by: None },
            1 => Resolution::Acknowledge {
                observed_by: Some("R".into()),
            },
            _ => Resolution::Dispose,
        };
        let mut cancels = 0;
        let outcome = resolve(
            &mut store,
            "parent",
            "T",
            &resolution,
            "now",
            |thread_id, ordinal| format!("message:{thread_id}:{ordinal}"),
            |run| {
                cancels += 1;
                assert_eq!(text(run, "id"), Some("W"));
                Ok(Vec::new())
            },
        )
        .unwrap();
        if refused(&store, &outcome, case) {
            assert_eq!(cancels, 0);
            continue;
        }
        let decided = outcome.unwrap();
        let events = &decided.plan.events;
        let task = target(&store).unwrap();
        let parent_run = text(&task, "runId").and_then(|_| run_of(&store, "P"));
        assert_eq!(
            store.asked.contains(&"runs:parent".to_owned()),
            text(&task, "runId").is_some(),
            "case {case}"
        );
        if resolution == (Resolution::Acknowledge { observed_by: None }) {
            assert_eq!(cancels, 0);
            let due = task_terminal(&task)
                && state(&task) == Some("pending")
                && !parent_run.as_ref().is_some_and(live);
            if !due {
                assert!(events.is_empty() && !decided.offer, "case {case}");
                assert_eq!(
                    store.asked.len(),
                    2 + usize::from(text(&task, "runId").is_some())
                );
                continue;
            }
            // A held result is delivered as a finalized one would be, or stays held.
            assert_eq!(decided.offer, !events.is_empty(), "case {case}");
            if let Some(first) = events.first() {
                assert_eq!(first.kind, "subagent.updated");
                assert_ne!(state(&first.payload), Some("pending"), "case {case}");
            }
            continue;
        }
        assert!(!decided.offer, "case {case}");
        let wanted = if resolution == Resolution::Dispose {
            "disposed"
        } else {
            "acknowledged"
        };
        if state(&task) == Some(wanted)
            || (wanted == "acknowledged" && state(&task) == Some("disposed"))
        {
            assert_eq!(events.len(), 1, "case {case}");
            assert_eq!(events[0].payload, task, "case {case}");
            assert_eq!(cancels, 0);
            continue;
        }
        let delivery = &events[0].payload["completionDelivery"];
        assert_eq!(delivery["state"], wanted, "case {case}");
        let observed = match &resolution {
            Resolution::Acknowledge { observed_by } => json!(observed_by),
            Resolution::Dispose => Value::Null,
        };
        assert_eq!(delivery["observedByRunId"], observed, "case {case}");
        let carried: Vec<String> = parent_run
            .as_ref()
            .map(|run| &run["delegatedCompletion"]["delivery"])
            .and_then(|delivery| delivery["taskIds"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect();
        if !carried.iter().any(|id| id == "T") {
            assert_eq!(events.len(), 1, "case {case}");
            assert!(
                !store
                    .asked
                    .iter()
                    .any(|asked| asked.starts_with("message:"))
            );
            assert_eq!(cancels, 0);
            continue;
        }
        let remaining: Vec<&String> = carried.iter().filter(|id| *id != "T").collect();
        let wake_run = store.messages.get("wake").and_then(|_| run_of(&store, "W"));
        let queued = wake_run
            .as_ref()
            .is_some_and(|run| text(run, "status") == Some("queued"));
        assert_eq!(events[1].kind, "run.updated");
        let next = &events[1].payload["delegatedCompletion"]["delivery"];
        if remaining.is_empty() && (wake_run.is_none() || queued) {
            assert!(next.is_null(), "case {case}");
        } else {
            assert_eq!(next["taskIds"], json!(remaining), "case {case}");
        }
        // Only a queued wake changes: cancelled once it reports nothing, else rewritten.
        assert_eq!(
            cancels,
            usize::from(queued && remaining.is_empty()),
            "case {case}"
        );
        let rewritten = events.iter().find(|event| event.kind == "message.updated");
        assert_eq!(
            rewritten.is_some(),
            queued && !remaining.is_empty(),
            "case {case}"
        );
        if let Some(rewritten) = rewritten {
            assert_eq!(
                rewritten.payload["delegatedCompletion"]["taskIds"],
                json!(remaining)
            );
            assert_eq!(store.asked.last().map(String::as_str), Some("tasks:parent"));
        }
    }
}

#[test]
fn invariant_a_wake_policy_delivers_a_held_result_only_for_the_live_run_that_waited() {
    let mut draw = Draw::new(0x5EED_2802);
    for case in 0..CASES {
        let mut store = parent_store(&mut draw);
        let wake = *draw.pick(&["always", "settled_only"]);
        let outcome = wake_policy(
            &mut store,
            "parent",
            "T",
            wake,
            "now",
            |thread_id, ordinal| format!("message:{thread_id}:{ordinal}"),
        )
        .unwrap();
        if refused(&store, &outcome, case) {
            continue;
        }
        let task = target(&store).unwrap();
        if text(&task, "completionWake") == Some(wake) {
            assert!(matches!(outcome, Err(Refusal::Dispatch(_))), "case {case}");
            assert_eq!(
                store.asked,
                ["thread:parent", "tasks:parent"],
                "case {case}"
            );
            continue;
        }
        let decided = outcome.unwrap();
        assert!(decided.offer, "case {case}");
        let events = &decided.plan.events;
        assert_eq!(events[0].payload["completionWake"], wake, "case {case}");
        assert_eq!(events[0].payload["updatedAt"], "now");
        let parent_run = text(&task, "runId").and_then(|_| run_of(&store, "P"));
        let delivers =
            wake == "always" && task_terminal(&task) && parent_run.as_ref().is_some_and(live);
        if !delivers {
            assert_eq!(events.len(), 1, "case {case}");
            assert_eq!(
                events[0].payload.get("completionDelivery"),
                task.get("completionDelivery"),
                "case {case}"
            );
            assert!(
                !store
                    .asked
                    .iter()
                    .any(|asked| asked.starts_with("message:") || asked.starts_with("count:")),
                "case {case}"
            );
        }
    }
}

#[test]
fn invariant_a_cancel_marks_only_a_task_still_owed_its_result() {
    let mut draw = Draw::new(0x5EED_2803);
    for case in 0..CASES {
        let mut store = Store::default();
        let task_id = *draw.pick(&["A", "B"]);
        let task = record(json!({
            "id": task_id,
            "origin": *draw.pick(&["app_owned", "app_owned", "provider"]),
            "childThreadId": *draw.pick(&["child", "child", "other"]),
            "status": *draw.pick(TASK_STATUSES),
        }));
        store.tasks.insert("parent".into(), vec![task.clone()]);
        let child = child(&mut draw);
        if draw.below(6) != 0 {
            store.children.insert("child".into(), child.clone());
        }
        let marker = cancel_marker(&mut store, "parent", "A", "child", "now").unwrap();
        let named = task_id == "A"
            && text(&task, "origin") == Some("app_owned")
            && text(&task, "childThreadId") == Some("child")
            && matches!(
                text(&task, "status"),
                Some("pending" | "running" | "waiting")
            );
        if !named {
            assert!(marker.is_none(), "case {case}");
            assert_eq!(store.asked, ["tasks:parent"], "case {case}");
            continue;
        }
        assert_eq!(store.asked, ["tasks:parent", "child:child"], "case {case}");
        if !store.children.contains_key("child") {
            assert!(marker.is_none(), "case {case}");
            continue;
        }
        let mut scoped = child.for_task("A");
        let latest_live = scoped
            .runs
            .iter()
            .filter(|run| live(run))
            .max_by_key(|run| run["ordinal"].as_i64())
            .and_then(|run| text(run, "id"))
            .map(str::to_owned);
        let progress = scoped.progress_after_turn();
        if progress.result_available {
            assert!(marker.is_none(), "case {case}");
            continue;
        }
        let expected = latest_live.or_else(|| {
            progress
                .result_run
                .as_ref()
                .and_then(|run| text(run, "id"))
                .map(str::to_owned)
        });
        match (marker, expected) {
            (None, None) => {}
            (Some(marker), Some(expected)) => {
                assert_eq!(marker.kind, "subagent.updated");
                assert_eq!(marker.thread_id, "parent");
                assert_eq!(marker.payload["cancelledRunId"], expected, "case {case}");
                assert_eq!(marker.payload["status"], task["status"]);
            }
            (marker, expected) => panic!("case {case}: {marker:?} for {expected:?}"),
        }
    }
}

/// A message to the child, as ownership reads it.
fn sent<'a>(draw: &mut Draw, notification: Option<&'a Value>) -> Sent<'a> {
    Sent {
        message_id: "sent",
        text: draw.pick(&["more", "more", "/compact"]),
        attachments: &[],
        created_by: draw.pick(&["user", "agent"]),
        creation_source: draw.pick(&["server", "mcp"]),
        notification: notification.filter(|_| draw.below(3) == 0),
        sender_thread_id: *draw.pick(&[None, Some("parent"), Some("other")]),
        scheduled: draw.below(8) == 0,
        restart_continuation: draw.below(8) == 0,
        usage_limit_continuation: draw.below(6) == 0,
    }
}

#[test]
fn invariant_a_message_to_a_child_continues_only_an_open_task() {
    let mut draw = Draw::new(0x5EED_2806);
    let notes = [
        json!({ "source": { "kind": "monitor" }, "outcome": "updated" }),
        json!({ "source": { "kind": "pull_request" }, "outcome": "updated" }),
    ];
    for case in 0..CASES {
        let mut store = Store::default();
        let child = Thread(record(json!({
            "id": "child",
            "title": "Survey",
            "lineage": if draw.below(8) == 0 { json!({}) } else { json!({ "parentThreadId": "parent" }) },
            "forkedFrom": { "type": *draw.pick(&["node", "node", "node", "run"]), "nodeId": "O" },
        })));
        let task = |id: &str, draw: &mut Draw| {
            record(json!({
                "id": id,
                "threadId": "parent",
                "origin": *draw.pick(&["app_owned", "app_owned", "app_owned", "provider"]),
                "childThreadId": *draw.pick(&["child", "child", "child", "other"]),
                "result": if draw.below(2) == 0 { Value::Null } else { json!("done") },
                "cancelledRunId": if draw.below(4) == 0 { json!("x") } else { Value::Null },
                "createdBy": if draw.below(4) == 0 { json!("user") } else { json!("agent") },
            }))
        };
        store.tasks.insert(
            "parent".into(),
            vec![
                task("O", &mut draw),
                task("F1", &mut draw),
                task("F2", &mut draw),
            ],
        );
        store.runs.insert(
            "parent".into(),
            vec![record(json!({
                "id": "P",
                "status": *draw.pick(&["running", "completed", "queued"]),
                "startedAt": "2026-12-18T00:00:00.000Z",
                "rootNodeId": if draw.below(4) == 0 { Value::Null } else { json!("root") },
            }))],
        );
        let runs: Vec<Record> = (0..draw.below(3))
            .map(|index| {
                record(json!({
                    "id": format!("r{index}"),
                    "delegatedTaskId": *draw.pick(&[None, Some("F1"), Some("F2")]),
                }))
            })
            .collect();
        let source = (draw.below(3) == 0).then(|| runs.first()).flatten();
        let note = draw.pick(&notes);
        let message = sent(&mut draw, Some(note));
        // A monitor's update, a scheduled send, compaction and a restart's continuation never
        // start a follow-up; otherwise a person's message always may, and a foreign agent's never.
        let monitor = message.notification.is_some_and(|note| {
            note["source"]["kind"] == "monitor" && note["outcome"] == "updated"
        });
        let barred = message.scheduled
            || message.restart_continuation
            || message.text == "/compact"
            || monitor;
        if barred {
            assert!(!allowed(&message, "parent"), "case {case}");
        } else if message.created_by == "user" {
            assert!(allowed(&message, "parent"), "case {case}");
        } else if message.notification.is_none()
            && !message.usage_limit_continuation
            && message.sender_thread_id == Some("other")
        {
            assert!(!allowed(&message, "parent"), "case {case}");
        }
        let chosen = owner(&mut store, &child, &message, &runs, source).unwrap();
        let tasks = store.tasks["parent"].clone();
        let linked = |id: &str| {
            tasks.iter().find(|task| {
                text(task, "id") == Some(id)
                    && text(task, "origin") == Some("app_owned")
                    && text(task, "childThreadId") == Some("child")
            })
        };
        let open = |task: &Record| task["result"].is_null() && task["cancelledRunId"].is_null();
        // A subagent the user started keeps every message on its one task.
        let by_user = |task: &Record| task["createdBy"] == "user";
        let eligible = child.0["lineage"]["parentThreadId"].is_string()
            && child.0["forkedFrom"]["type"] == "node"
            && (source.is_some() || allowed(&message, "parent"));
        if !eligible {
            assert!(chosen.is_none() && store.asked.is_empty(), "case {case}");
            continue;
        }
        assert_eq!(store.asked[0], "tasks:parent");
        // The parent's runs are read only for a new task, or to find none.
        let read_runs = store.asked.contains(&"runs:parent".to_owned());
        match &chosen {
            None => {}
            Some(Owner::Original) => {
                let original = linked("O").unwrap();
                assert!(open(original) || by_user(original), "case {case}");
                assert!(!read_runs);
            }
            Some(Owner::Continue(id)) => {
                assert!(linked(id).is_some_and(open), "case {case}");
                let tag = match source {
                    Some(run) => text(run, "delegatedTaskId"),
                    None => runs
                        .iter()
                        .rev()
                        .find_map(|run| text(run, "delegatedTaskId")),
                };
                assert_eq!(tag, Some(id.as_str()), "case {case}");
                assert!(source.is_some() || message.notification.is_some());
                assert!(!read_runs);
            }
            Some(Owner::New(new)) => {
                assert!(source.is_none(), "case {case}");
                let original = linked("O").unwrap();
                assert!(!open(original) && !original["result"].is_null());
                assert_eq!(&new.original, original);
                assert_eq!(new.owner["rootNodeId"], "root");
                assert_eq!(new.title, "Survey");
                assert!(read_runs);
            }
        }
        if source.is_some() {
            assert!(!matches!(chosen, Some(Owner::New(_))), "case {case}");
        }
        if linked("O").is_none() {
            assert!(chosen.is_none(), "case {case}");
        }
        if linked("O").is_some_and(by_user) {
            assert!(matches!(chosen, Some(Owner::Original)), "case {case}");
        }
    }
}

#[test]
fn invariant_recording_a_follow_up_tags_its_run_and_writes_exactly_the_task_it_starts() {
    let mut draw = Draw::new(0x5EED_2807);
    for case in 0..CASES {
        let mut store = Store::default();
        let original = record(json!({
            "id": "O", "threadId": "parent", "origin": "app_owned", "childThreadId": "child",
            "result": "done", "cancelledRunId": "x", "progress": {}, "status": "completed",
        }));
        let owner = match draw.below(4) {
            0 => Owner::Original,
            1 => Owner::Continue("F1".into()),
            _ => Owner::New(Box::new(NewTask {
                original,
                owner: record(json!({
                    "id": "P", "rootNodeId": "root", "providerThreadId": "pt",
                    "delegatedCompletion": {
                        "disposition": *draw.pick(&["open", "stopped"]), "nextGeneration": 2,
                    },
                })),
                title: json!("Survey"),
            })),
        };
        let status = *draw.pick(&["queued", "running"]);
        let run = record(json!({
            "id": "R", "threadId": "child", "status": status,
            "queueHeld": draw.below(2) == 0,
            "providerInstanceId": "codex", "modelSelection": { "model": "gpt" },
        }));
        let mut events = vec![Event {
            kind: "message.updated",
            thread_id: "child".into(),
            occurred_at: "now".into(),
            payload: record(json!({ "id": "sent", "runId": "R" })),
            ..Event::default()
        }];
        let start = draw.below(4);
        match start {
            0 => events.push(Event {
                kind: "run.created",
                thread_id: "child".into(),
                payload: run.clone(),
                ..Event::default()
            }),
            1 => events.push(Event {
                kind: "run-attempt.created",
                payload: record(json!({ "runId": "R" })),
                ..Event::default()
            }),
            // A steer joins the attempt under way.
            _ => {}
        }
        if draw.below(4) != 0 {
            store.runs.insert("child".into(), vec![run.clone()]);
        }
        let before = events.clone();
        let mut draw_message = Draw::new(case as u64 + 1);
        let message = sent(&mut draw_message, None);
        let written = record_follow_up(
            &mut store,
            &owner,
            &message,
            "codex",
            "node:new",
            "item:new",
            &mut events,
        )
        .unwrap();
        let attempt = start < 2;
        if matches!(owner, Owner::Original) || !attempt {
            assert_eq!(written, Ok(()));
            assert_eq!(events.len(), before.len(), "case {case}");
            assert!(store.asked.is_empty(), "case {case}");
            continue;
        }
        if start == 1 && !store.runs.contains_key("child") {
            assert_eq!(written, Err(Gap::Run), "case {case}");
            continue;
        }
        assert_eq!(written, Ok(()), "case {case}");
        let task_id = match &owner {
            Owner::Continue(id) => id.as_str(),
            _ => "node:new",
        };
        let tagged: Vec<&Event> = events
            .iter()
            .filter(|event| event.thread_id == "child" && text(&event.payload, "id") == Some("R"))
            .collect();
        assert!(
            tagged
                .iter()
                .any(|event| text(&event.payload, "delegatedTaskId") == Some(task_id)),
            "case {case}"
        );
        if start == 0 && matches!(owner, Owner::Continue(_)) {
            // The created run carries its tag in place.
            assert_eq!(events.len(), before.len(), "case {case}");
        }
        let written: Vec<&Event> = events
            .iter()
            .filter(|event| event.thread_id == "parent")
            .collect();
        let Owner::New(new) = &owner else {
            assert!(written.is_empty(), "case {case}");
            assert!(!store.asked.iter().any(|asked| asked.starts_with("turn:")));
            continue;
        };
        let stopped = new.owner["delegatedCompletion"]["disposition"] == "stopped";
        let reopened = written
            .iter()
            .filter(|event| event.kind == "run.updated")
            .collect::<Vec<_>>();
        assert_eq!(reopened.len(), usize::from(stopped), "case {case}");
        if let Some(run) = reopened.first() {
            assert_eq!(run.payload["delegatedCompletion"]["disposition"], "open");
            assert_eq!(
                run.payload["delegatedCompletion"]["reopenedAfterStop"],
                true
            );
        }
        let kinds: Vec<&str> = written
            .iter()
            .filter(|event| event.kind != "run.updated")
            .map(|event| event.kind)
            .collect();
        assert_eq!(
            kinds,
            ["node.updated", "subagent.updated", "turn-item.updated"]
        );
        let expected = match (status, run["queueHeld"] == true) {
            ("queued", true) => "idle",
            ("queued", false) => "pending",
            _ => "running",
        };
        for event in written.iter().filter(|event| event.kind != "run.updated") {
            assert_eq!(event.payload["status"], expected, "case {case}");
            assert_eq!(event.run_id.as_deref(), Some("P"));
            assert_eq!(event.node_id.as_deref(), Some("node:new"));
        }
        let task = &written
            .iter()
            .find(|e| e.kind == "subagent.updated")
            .unwrap()
            .payload;
        assert_eq!(task["id"], "node:new");
        assert!(task["result"].is_null() && !task.contains_key("cancelledRunId"));
        assert!(!task.contains_key("progress"));
        assert_eq!(task["completionDelivery"]["state"], "pending");
        assert_eq!(task["completionWake"], "always");
        let item = &written
            .iter()
            .find(|e| e.kind == "turn-item.updated")
            .unwrap()
            .payload;
        assert_eq!(item["id"], "item:new");
        assert_eq!(item["ordinal"], 9);
        assert_eq!(item["providerTurnId"], "provider-turn");
        let tail: Vec<&str> = store
            .asked
            .iter()
            .rev()
            .take(2)
            .map(String::as_str)
            .collect();
        assert_eq!(tail, ["ordinal:parent", "turn:parent"], "case {case}");
    }
}
