//! Invariants for `threads::delegation`: a task owns only its runs and what they hold, its
//! progress never reports a result while it works and a pending restart holds it, a delivery
//! claims, waits or disposes and reads only as far as it reached, a settled delivery is never
//! claimed again, the wake's text inlines results within its budget, a child's title fits its cut
//! without splitting a character, and only an event that may have ended a delegated thread's work
//! sweeps it.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::delegation::{
    Child, RESULT_INLINE_BYTES, Reads, Record, delivery_state, plan_delivery, ran_after,
    subagent_thread_title, sweeps, wake_detail,
};

const TASKS: &[&str] = &["A", "B"];
const RUN_STATUSES: &[&str] = &[
    "completed",
    "completed",
    "failed",
    "cancelled",
    "interrupted",
    "rolled_back",
    "queued",
    "running",
    "waiting",
    "preparing",
];
const TASK_STATUSES: &[&str] = &[
    "completed",
    "failed",
    "cancelled",
    "interrupted",
    "running",
    "pending",
    "idle",
];
const DELIVERIES: &[Option<&str>] = &[
    None,
    Some("pending"),
    Some("claimed"),
    Some("acknowledged"),
    Some("delivered"),
    Some("disposed"),
];
/// 2026-12-02T08:00:00.000Z.
const NOW: i64 = 1_796_198_400_000;

fn record(value: Value) -> Record {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn thread(id: &str, draw: &mut Draw) -> Thread {
    let archived = draw.below(6) == 0;
    let deleted = draw.below(6) == 0;
    Thread(record(json!({
        "id": id,
        "providerInstanceId": "codex",
        "archivedAt": archived.then(|| iso(NOW)),
        "deletedAt": deleted.then(|| iso(NOW)),
    })))
}

/// A child thread's runs, messages and child work, as a task's progress reads them. Each run has
/// at most one wake message, so the run that requested it is unambiguous.
fn child(draw: &mut Draw) -> Child {
    let original = draw.pick(&["A", "B", "Z"]).to_string();
    let count = 1 + draw.below(7);
    let ids: Vec<String> = (0..count).map(|index| format!("r{index}")).collect();
    let runs: Vec<Record> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| {
            let status = *draw.pick(RUN_STATUSES);
            let mut run = record(json!({
                "id": id,
                "ordinal": index + 1,
                "status": status,
            }));
            if draw.below(2) == 0 {
                run.insert("delegatedTaskId".into(), json!(draw.pick(TASKS)));
            }
            if status != "queued" && draw.below(4) != 0 {
                run.insert("startedAt".into(), json!(iso(NOW + index as i64)));
            }
            if matches!(
                status,
                "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
            ) {
                run.insert(
                    "completedAt".into(),
                    json!(iso(NOW + draw.below(5) as i64 * 1_000)),
                );
            }
            if status == "queued" && draw.below(2) == 0 {
                run.insert("queueHeld".into(), json!(true));
            }
            run
        })
        .collect();
    let mut messages = Vec::new();
    for id in &ids {
        if draw.below(3) == 0 {
            continue;
        }
        let mut message =
            record(json!({ "runId": id, "createdBy": *draw.pick(&["user", "agent"]) }));
        match draw.below(4) {
            0 => {
                message.insert(
                    "delegatedCompletion".into(),
                    json!({ "parentRunId": draw.pick(&ids) }),
                );
            }
            1 => {
                message.insert(
                    "notification".into(),
                    json!({ "source": { "kind": "monitor" }, "outcome": "updated" }),
                );
            }
            _ => {}
        }
        messages.push(message);
    }
    if draw.below(3) == 0 {
        messages.push(record(json!({ "createdBy": "user" })));
    }
    let any_run = |draw: &mut Draw| {
        if draw.below(4) == 0 {
            Value::Null
        } else {
            json!(draw.pick(&ids))
        }
    };
    let subagents = (0..draw.below(3))
        .map(|_| {
            record(json!({
                "runId": any_run(draw),
                "status": *draw.pick(TASK_STATUSES),
                "completionDelivery": draw.pick(DELIVERIES).map(|state| json!({ "state": state })),
            }))
        })
        .collect();
    let provider_threads = (0..draw.below(2))
        .map(|_| {
            let tasks: Vec<Value> = (0..draw.below(3))
                .map(|_| {
                    json!({
                        "runId": any_run(draw),
                        "kind": *draw.pick(&["shell", "monitor", "subagent", "background_task"]),
                        "awaited": draw.below(3) == 0,
                    })
                })
                .collect();
            record(json!({ "pendingBackgroundTasks": tasks }))
        })
        .collect();
    Child {
        thread: Thread(record(json!({
            "id": "child",
            "forkedFrom": { "type": "node", "nodeId": original },
        }))),
        runs,
        messages,
        subagents,
        provider_threads,
    }
}

/// The task that owns a run: its tag, else the owner of the run whose wake started it.
fn owner(child: &Child, run_id: &str, seen: &mut HashSet<String>) -> Option<String> {
    if !seen.insert(run_id.to_owned()) {
        return None;
    }
    let run = child
        .runs
        .iter()
        .find(|run| text(run, "id") == Some(run_id))?;
    if let Some(tag) = text(run, "delegatedTaskId") {
        return Some(tag.to_owned());
    }
    let parent = child.messages.iter().find_map(|message| {
        (text(message, "runId") == Some(run_id))
            .then(|| message.get("delegatedCompletion")?["parentRunId"].as_str())
            .flatten()
    })?;
    owner(child, parent, seen)
}

#[test]
fn invariant_a_task_owns_only_its_runs_and_what_they_hold() {
    let mut draw = Draw::new(0x5EED_2101);
    for case in 0..CASES {
        let child = child(&mut draw);
        let task = *draw.pick(&["A", "B", "Z"]);
        let original = child.thread.get("forkedFrom").unwrap()["nodeId"] == task;
        let owned = |run_id: &str| {
            owner(&child, run_id, &mut HashSet::new()).map_or(original, |owner| owner == task)
        };
        let scoped = child.clone().for_task(task);
        let expected: Vec<&str> = child
            .runs
            .iter()
            .filter_map(|run| text(run, "id"))
            .filter(|id| owned(id))
            .collect();
        let kept: Vec<&str> = scoped
            .runs
            .iter()
            .filter_map(|run| text(run, "id"))
            .collect();
        assert_eq!(kept, expected, "case {case}: {child:?}");
        let holds = |id: Option<&str>| id.map_or(original, |id| kept.contains(&id));
        assert!(
            scoped
                .messages
                .iter()
                .all(|message| holds(text(message, "runId")))
        );
        assert_eq!(
            scoped.messages.len(),
            child
                .messages
                .iter()
                .filter(|message| holds(text(message, "runId")))
                .count(),
            "case {case}"
        );
        assert!(
            scoped
                .subagents
                .iter()
                .all(|task| holds(text(task, "runId")))
        );
        for provider in &scoped.provider_threads {
            assert!(
                provider["pendingBackgroundTasks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|task| holds(task["runId"].as_str()))
            );
        }
        // Two tasks never share a run.
        let other = if task == "A" { "B" } else { "A" };
        let theirs = child.clone().for_task(other);
        assert!(
            theirs
                .runs
                .iter()
                .all(|run| !scoped.runs.iter().any(|mine| mine["id"] == run["id"])),
            "case {case}"
        );
    }
}

#[test]
fn invariant_progress_never_reports_a_result_while_the_task_works() {
    let mut draw = Draw::new(0x5EED_2102);
    for case in 0..CASES {
        let child = child(&mut draw);
        let unsettled = draw.below(2) == 0;
        let progress = child.progress(unsettled);
        if progress.result_available {
            assert!(!progress.working, "case {case}");
            assert!(
                !child
                    .subagents
                    .iter()
                    .any(|task| matches!(text(task, "status"), Some("running" | "pending"))),
                "case {case}: active child work holds the result"
            );
        }
        match &progress.result_run {
            None => assert!(progress.working, "case {case}"),
            Some(run) => {
                assert!(
                    matches!(
                        text(run, "status"),
                        Some("completed" | "failed" | "cancelled" | "interrupted")
                    ),
                    "case {case}: {run:?}"
                );
                assert!(run.contains_key("startedAt") || run["ordinal"] == 1);
            }
        }
        if progress.only_awaits_user_run {
            assert!(
                progress.working && progress.result_run.is_some(),
                "case {case}"
            );
        }
        if child.runs.iter().any(|run| {
            matches!(
                text(run, "status"),
                Some("running" | "preparing" | "waiting")
            )
        }) {
            assert!(progress.working, "case {case}: a run under way is work");
        }
    }
}

#[test]
fn invariant_a_pending_restart_holds_the_result_and_is_asked_only_of_later_runs() {
    let mut draw = Draw::new(0x5EED_2103);
    for case in 0..CASES {
        let child = child(&mut draw);
        let unsettled = draw.below(2) == 0;
        let pending: HashSet<String> = child
            .runs
            .iter()
            .filter(|_| draw.below(4) == 0)
            .filter_map(|run| text(run, "id").map(str::to_owned))
            .collect();
        let mut asked = Vec::new();
        let progress = child
            .task_progress(unsettled, |run_id| {
                asked.push(run_id.to_owned());
                Ok::<_, Infallible>(pending.contains(run_id))
            })
            .unwrap();
        let before = child
            .task_progress(unsettled, |_| Ok::<_, Infallible>(false))
            .unwrap();
        let Some(result) = &before.result_run else {
            assert!(asked.is_empty(), "case {case}");
            assert_eq!(progress, before);
            continue;
        };
        let order: Vec<String> = child
            .runs
            .iter()
            .filter(|run| run.get("id") == result.get("id") || ran_after(run, result))
            .filter_map(|run| text(run, "id").map(str::to_owned))
            .collect();
        let held = asked.last().is_some_and(|last| pending.contains(last));
        let stop = order
            .iter()
            .position(|id| pending.contains(id))
            .map_or(order.len(), |at| at + 1);
        assert_eq!(asked, order[..stop], "case {case}");
        if held {
            assert!(
                progress.working && !progress.result_available,
                "case {case}"
            );
            assert!(!progress.only_awaits_user_run);
        } else {
            assert_eq!(progress, before, "case {case}");
        }
    }
}

/// What a delivery read, in order.
#[derive(Debug, Clone, PartialEq)]
enum Asked {
    Message(String),
    Run(String),
    Tasks,
    Count,
}

#[derive(Default)]
struct Parent {
    messages: HashMap<String, Record>,
    runs: HashMap<String, Record>,
    tasks: Vec<Record>,
    asked: Vec<Asked>,
}

impl Reads for Parent {
    type Error = Infallible;

    fn message(&mut self, thread_id: &str, message_id: &str) -> Result<Option<Record>, Infallible> {
        assert_eq!(thread_id, "parent");
        self.asked.push(Asked::Message(message_id.to_owned()));
        Ok(self.messages.get(message_id).cloned())
    }

    fn run(&mut self, run_id: &str) -> Result<Option<Record>, Infallible> {
        self.asked.push(Asked::Run(run_id.to_owned()));
        Ok(self.runs.get(run_id).cloned())
    }

    fn tasks(&mut self, thread_id: &str) -> Result<Vec<Record>, Infallible> {
        assert_eq!(thread_id, "parent");
        self.asked.push(Asked::Tasks);
        Ok(self.tasks.clone())
    }

    fn message_count(&mut self, thread_id: &str) -> Result<i64, Infallible> {
        assert_eq!(thread_id, "parent");
        self.asked.push(Asked::Count);
        Ok(7)
    }
}

fn task(id: &str, run_id: &str, draw: &mut Draw) -> Record {
    record(json!({
        "id": id,
        "threadId": "parent",
        "runId": run_id,
        "origin": *draw.pick(&["app_owned", "app_owned", "app_owned", "provider"]),
        "status": *draw.pick(TASK_STATUSES),
        "completionWake": *draw.pick(&["always", "settled_only"]),
        "completionDelivery": draw.pick(DELIVERIES).map(|state| json!({ "state": state })),
    }))
}

fn delivery_of(run: &Record) -> Option<&Value> {
    run.get("delegatedCompletion")
        .map(|cohort| &cohort["delivery"])
        .filter(|delivery| delivery.is_object())
}

#[test]
fn invariant_a_delivery_claims_waits_or_disposes_and_reads_only_as_far_as_it_reached() {
    let mut draw = Draw::new(0x5EED_2106);
    for case in 0..CASES {
        let parent = thread("parent", &mut draw);
        let mut store = Parent::default();
        let task_id = "node:delegated-task:A";
        let mut task = task(task_id, "P", &mut draw);
        let delivery = draw.below(2) == 0;
        let generation = 1 + draw.below(3) as i64;
        let cohort = match draw.below(4) {
            0 => Value::Null,
            _ => json!({
                "disposition": *draw.pick(&["open", "open", "stopped", "disposed"]),
                "nextGeneration": generation + 1,
                "delivery": if delivery {
                    json!({ "generation": generation, "messageId": "wake", "taskIds": [*draw.pick(&["node:delegated-task:B", task_id])] })
                } else {
                    Value::Null
                },
            }),
        };
        let parent_run = (draw.below(5) != 0).then(|| {
            record(json!({
                "id": "P",
                "status": *draw.pick(&["running", "completed", "interrupted"]),
                "delegatedCompletion": cohort,
            }))
        });
        if draw.below(3) != 0 {
            let run_id = *draw.pick(&["W", "Q"]);
            store.messages.insert(
                "wake".into(),
                record(json!({ "id": "wake", "runId": run_id, "text": "" })),
            );
            store.runs.insert(
                run_id.into(),
                record(json!({
                    "id": run_id,
                    "status": *draw.pick(&["queued", "running"]),
                    "userMessageId": *draw.pick(&["wake", "other"]),
                })),
            );
        }
        store.tasks = vec![
            task.clone(),
            self::task("node:delegated-task:B", "P", &mut draw),
        ];
        task.insert("status".into(), json!("completed"));
        let updated = task.clone();
        let mut allocated = 0;
        let plan = plan_delivery(
            &mut store,
            &parent,
            parent_run.as_ref(),
            &task,
            updated.clone(),
            "now",
            |thread_id, ordinal| {
                allocated += 1;
                format!("message:{thread_id}:{ordinal}")
            },
        )
        .unwrap();
        let settled = matches!(
            delivery_state(&updated),
            Some("acknowledged" | "delivered" | "disposed")
        );
        let current = parent_run
            .as_ref()
            .and_then(|run| run.get("delegatedCompletion"))
            .filter(|cohort| cohort.is_object());
        let open = parent_run.is_some()
            && !parent.archived()
            && !parent.deleted()
            && current.is_none_or(|cohort| cohort["disposition"] == "open");
        let waits_for_turn = text(&task, "completionWake") == Some("settled_only")
            && parent_run
                .as_ref()
                .is_some_and(|run| text(run, "status") == Some("running"));
        if settled || !open || waits_for_turn {
            assert!(store.asked.is_empty(), "case {case}: {:?}", store.asked);
            assert_eq!(allocated, 0);
            assert!(plan.parent_run.is_none() && plan.message.is_none() && !plan.offer);
            let state = delivery_state(&plan.task);
            if settled || open {
                assert_eq!(plan.task, updated, "case {case}");
            } else {
                assert_eq!(state, Some("disposed"), "case {case}");
            }
            continue;
        }
        let state = delivery_state(&plan.task);
        assert!(matches!(state, Some("claimed" | "pending")), "case {case}");
        match delivery_of(parent_run.as_ref().unwrap()) {
            None => {
                assert_eq!(store.asked, [Asked::Count], "case {case}");
                assert_eq!(allocated, 1);
                assert_eq!(state, Some("claimed"));
                assert!(plan.offer && plan.message.is_none());
                let cohort = &plan.parent_run.as_ref().unwrap()["delegatedCompletion"];
                let generation = current
                    .and_then(|cohort| cohort["nextGeneration"].as_i64())
                    .unwrap_or(1);
                assert_eq!(cohort["disposition"], "open");
                assert_eq!(cohort["nextGeneration"], generation + 1);
                assert_eq!(cohort["delivery"]["generation"], generation);
                assert_eq!(cohort["delivery"]["messageId"], "message:parent:8");
                assert_eq!(cohort["delivery"]["taskIds"], json!([task_id]));
            }
            Some(_) => {
                assert_eq!(allocated, 0, "case {case}");
                assert!(!store.asked.contains(&Asked::Count));
                assert_eq!(store.asked[0], Asked::Message("wake".into()));
                if state == Some("pending") {
                    assert!(plan.parent_run.is_none() && !plan.offer, "case {case}");
                    continue;
                }
                let cohort = &plan.parent_run.as_ref().unwrap()["delegatedCompletion"];
                let ids = cohort["delivery"]["taskIds"].as_array().unwrap();
                assert_eq!(
                    ids.iter().filter(|id| *id == task_id).count(),
                    1,
                    "case {case}"
                );
                // A queued wake is rewritten with every task it reports; otherwise it is offered.
                assert_eq!(plan.offer, plan.message.is_none(), "case {case}");
                if let Some(message) = &plan.message {
                    assert_eq!(store.asked.last(), Some(&Asked::Tasks));
                    let ids: Vec<String> = ids
                        .iter()
                        .map(|id| id.as_str().unwrap().to_owned())
                        .collect();
                    assert_eq!(message["delegatedCompletion"]["taskIds"], json!(ids));
                    assert_eq!(message["updatedAt"], "now");
                }
            }
        }
    }
}

#[test]
fn invariant_a_wake_inlines_results_within_its_budget_and_names_every_task_once() {
    let mut draw = Draw::new(0x5EED_2108);
    for case in 0..CASES {
        let ids: Vec<String> = (0..1 + draw.below(6))
            .map(|index| format!("node:delegated-task:{index}"))
            .collect();
        let mut tasks: Vec<Record> = Vec::new();
        for id in &ids {
            if draw.below(5) == 0 {
                continue;
            }
            let mut task =
                record(json!({ "id": id, "status": "completed", "childThreadId": "child" }));
            if draw.below(4) != 0 {
                let size = *draw.pick(&[10, 1_000, 6_000, 12_000, 20_000]);
                task.insert("result".into(), json!("r".repeat(size)));
            }
            tasks.push(task);
        }
        let detail = wake_detail(&ids, &tasks);
        let parts: Vec<&str> = detail.split("\n\n").collect();
        assert_eq!(parts.len(), ids.len(), "case {case}");
        let mut inlined = 0;
        for (part, id) in parts.iter().zip(&ids) {
            assert!(
                part.starts_with(&format!("Delegated task {id}")),
                "case {case}"
            );
            if part.ends_with("to read the result.") {
                assert!(part.contains(&format!("taskId {id}")));
            } else {
                inlined += part.len();
            }
        }
        assert!(inlined <= RESULT_INLINE_BYTES, "case {case}");
    }
}

#[test]
fn invariant_a_child_title_fits_its_cut_without_splitting_a_character() {
    const PIECES: &[&str] = &["a", " ", "한", "😀", "\t", "x"];
    let mut draw = Draw::new(0x5EED_2109);
    for case in 0..CASES {
        let piece = |draw: &mut Draw| -> String {
            (0..draw.below(90)).map(|_| *draw.pick(PIECES)).collect()
        };
        let title = (draw.below(2) == 0).then(|| piece(&mut draw));
        let prompt = piece(&mut draw);
        let ordinal = 1 + draw.below(9) as i64;
        let named = subagent_thread_title("Parent", title.as_deref(), &prompt, ordinal);
        let detail = title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .or_else(|| Some(prompt.trim()).filter(|prompt| !prompt.is_empty()));
        let Some(detail) = detail else {
            assert_eq!(named, format!("Parent subagent {ordinal}"), "case {case}");
            continue;
        };
        if detail.encode_utf16().count() <= 72 {
            assert_eq!(named, detail, "case {case}");
        } else {
            let kept = named
                .strip_suffix("...")
                .expect("a cut title ends with ...");
            assert!(detail.starts_with(kept), "case {case}: {named}");
            let units = kept.encode_utf16().count();
            assert!(units == 69 || units == 68, "case {case}: {units}");
        }
    }
}

#[test]
fn invariant_only_an_event_that_may_end_a_delegated_threads_work_sweeps_it() {
    const KINDS: &[&str] = &[
        "subagent.updated",
        "run.updated",
        "provider-session.updated",
        "provider-thread.updated",
        "provider-session.detached",
        "run.background-work-cancelled",
        "message.updated",
        "turn-item.updated",
    ];
    const STATUSES: &[Option<&str>] = &[
        None,
        Some("pending"),
        Some("running"),
        Some("waiting"),
        Some("starting"),
        Some("completed"),
        Some("failed"),
        Some("stopped"),
    ];
    let mut draw = Draw::new(0x5EED_2110);
    for case in 0..CASES {
        let kind = *draw.pick(KINDS);
        let child = draw.below(2) == 0;
        let id = *draw.pick(&[None, Some("node:delegated-task:c1"), Some("node:native:n1")]);
        let status = *draw.pick(STATUSES);
        let holds = draw.below(2) == 0;
        let swept = sweeps(kind, child, id, status, holds);
        if kind == "subagent.updated" {
            // A task's end sweeps its parent, wherever it runs.
            assert_eq!(
                swept,
                !matches!(status, Some("pending" | "running" | "waiting"))
                    && id.is_some_and(|id| id.starts_with("node:delegated-task:")),
                "case {case}"
            );
            continue;
        }
        if !child || matches!(kind, "message.updated" | "turn-item.updated") {
            assert!(!swept, "case {case}: {kind}");
        }
        if kind == "provider-thread.updated" && child {
            assert_eq!(swept, !holds, "case {case}");
        }
        if matches!(status, Some("running" | "pending" | "waiting")) && kind == "run.updated" {
            assert!(!swept, "case {case}: a run under way ended nothing");
        }
    }
}

#[test]
fn invariant_a_settled_delivery_is_never_reclaimed() {
    let mut draw = Draw::new(0x5EED_2111);
    for case in 0..CASES {
        let mut store = Parent::default();
        let parent = thread("parent", &mut draw);
        let state = *draw.pick(&["acknowledged", "delivered", "disposed"]);
        let mut task = task("node:delegated-task:A", "P", &mut draw);
        task.insert("completionDelivery".into(), json!({ "state": state }));
        let run =
            record(json!({ "id": "P", "status": "completed", "delegatedCompletion": Map::new() }));
        let plan = plan_delivery(
            &mut store,
            &parent,
            Some(&run),
            &task,
            task.clone(),
            "now",
            |_, _| unreachable!("a settled delivery allocates no wake"),
        )
        .unwrap();
        assert_eq!(delivery_state(&plan.task), Some(state), "case {case}");
        assert!(store.asked.is_empty() && !plan.offer);
    }
}
