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
    Child, Disposal, RESULT_INLINE_BYTES, Reads, Record, ResultReads, RunResult, delivery_state,
    dispose_cohorts, dispose_queued_wake, finish_wake, plan_delivery, ran_after, result_for_run,
    result_of_run, subagent_thread_title, sweeps, wake_detail,
};
use crate::threads::plan::Event;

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
    ThreadRun(String),
    Capturing(String),
    Thread,
}

#[derive(Default)]
struct Parent {
    messages: HashMap<String, Record>,
    runs: HashMap<String, Record>,
    tasks: Vec<Record>,
    /// Runs whose checkpoint capture is still pending or running.
    capturing: HashSet<String>,
    thread: Option<Thread>,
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

    fn thread_run(&mut self, thread_id: &str, run_id: &str) -> Result<Option<Record>, Infallible> {
        assert_eq!(thread_id, "parent");
        self.asked.push(Asked::ThreadRun(run_id.to_owned()));
        Ok(self.runs.get(run_id).cloned())
    }

    fn capturing(&mut self, run_id: &str) -> Result<bool, Infallible> {
        self.asked.push(Asked::Capturing(run_id.to_owned()));
        Ok(self.capturing.contains(run_id))
    }

    fn thread(&mut self, thread_id: &str) -> Result<Option<Thread>, Infallible> {
        assert_eq!(thread_id, "parent");
        self.asked.push(Asked::Thread);
        Ok(self.thread.clone())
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

/// A child thread's result records by run: what a run's result reads.
#[derive(Default)]
struct Results {
    items: HashMap<String, Vec<Record>>,
    messages: HashMap<String, Vec<Record>>,
    notices: HashMap<String, Record>,
    /// The executed model by attempt.
    executed: HashMap<String, String>,
    /// The runs each read asked of, in order.
    asked: Vec<(&'static str, String)>,
}

impl ResultReads for Results {
    type Error = Infallible;

    fn result_items(&mut self, thread_id: &str, run_id: &str) -> Result<Vec<Record>, Infallible> {
        assert_eq!(thread_id, "child");
        self.asked.push(("items", run_id.to_owned()));
        Ok(self.items.get(run_id).cloned().unwrap_or_default())
    }

    fn assistant_messages(
        &mut self,
        thread_id: &str,
        run_id: &str,
    ) -> Result<Vec<Record>, Infallible> {
        assert_eq!(thread_id, "child");
        self.asked.push(("messages", run_id.to_owned()));
        Ok(self.messages.get(run_id).cloned().unwrap_or_default())
    }

    fn stop_notice(&mut self, thread_id: &str, run_id: &str) -> Result<Option<Record>, Infallible> {
        assert_eq!(thread_id, "child");
        self.asked.push(("notice", run_id.to_owned()));
        Ok(self.notices.get(run_id).cloned())
    }

    fn executed_model(
        &mut self,
        thread_id: &str,
        attempt_id: &str,
    ) -> Result<Option<String>, Infallible> {
        assert_eq!(thread_id, "child");
        let run_id = attempt_id.strip_prefix("attempt:").unwrap_or(attempt_id);
        self.asked.push(("executed", run_id.to_owned()));
        Ok(self.executed.get(attempt_id).cloned())
    }
}

/// Each run's turn items, assistant messages, stop notice and executed model, drawn so a run may
/// have said something, failed after saying it, or said nothing.
fn results(child: &mut Child, draw: &mut Draw) -> Results {
    let mut results = Results::default();
    for run in &mut child.runs {
        let id = text(run, "id").unwrap().to_owned();
        run.insert("activeAttemptId".into(), json!(format!("attempt:{id}")));
        run.insert(
            "modelSelection".into(),
            json!({ "model": *draw.pick(&["opus", "sonnet"]) }),
        );
        let messages: Vec<Record> = (0..draw.below(3))
            .map(|index| {
                record(json!({
                    "id": format!("m:{id}:{index}"),
                    "text": *draw.pick(&["", "  ", "Found it.", "Done."]),
                    "createdAt": iso(NOW + draw.below(3) as i64),
                    "updatedAt": iso(NOW + draw.below(3) as i64),
                }))
            })
            .collect();
        let items: Vec<Record> = (0..draw.below(4))
            .map(|index| {
                let ordinal = index as i64 + 1;
                match draw.below(3) {
                    0 => record(json!({
                        "id": format!("i:{id}:{index}"),
                        "type": "error",
                        "ordinal": ordinal,
                        "failure": { "message": format!("Error {index}") },
                    })),
                    1 => record(json!({
                        "id": format!("i:{id}:{index}"),
                        "type": "system_notice",
                        "ordinal": ordinal,
                        "message": "Notice",
                    })),
                    _ => record(json!({
                        "id": format!("i:{id}:{index}"),
                        "type": "assistant_message",
                        "ordinal": ordinal,
                        "text": *draw.pick(&["", " ", "Reported."]),
                        "messageId": format!("m:{id}:{}", draw.below(3)),
                    })),
                }
            })
            .collect();
        results.items.insert(id.clone(), items);
        results.messages.insert(id.clone(), messages);
        if draw.below(4) == 0 {
            results.notices.insert(
                id.clone(),
                record(json!({ "message": "Stopped: max turns." })),
            );
        }
        if draw.below(3) == 0 {
            results.executed.insert(
                format!("attempt:{id}"),
                draw.pick(&["opus", "haiku"]).to_string(),
            );
        }
    }
    results
}

fn blank(text: Option<&str>) -> bool {
    text.is_none_or(|text| text.trim().is_empty())
}

#[test]
fn invariant_a_run_result_names_its_sources_and_says_what_the_provider_reported() {
    let mut draw = Draw::new(0x5EED_2501);
    for case in 0..CASES {
        let mut child = child(&mut draw);
        let mut store = results(&mut child, &mut draw);
        let run = draw.pick(&child.runs).clone();
        let id = text(&run, "id").unwrap();
        let result = result_of_run(&mut store, "child", &run).unwrap();
        let items = &store.items[id];
        let messages = &store.messages[id];
        let failure = (text(&run, "status") == Some("failed"))
            .then(|| {
                items
                    .iter()
                    .rfind(|item| text(item, "type") == Some("error"))
            })
            .flatten();
        let said = items.iter().rfind(|item| {
            text(item, "type") == Some("assistant_message") && !blank(text(item, "text"))
        });
        let executed = store.executed.get(&format!("attempt:{id}"));
        let requested = run["modelSelection"]["model"].as_str().unwrap();
        // The provider's own model leads the text only when it differs from the requested one.
        let mismatch = executed.is_some_and(|executed| executed != requested);
        let body = if mismatch {
            let lead = format!(
                "Requested model {requested}; the provider reported running {}.\n\n",
                executed.unwrap()
            );
            assert!(result.text.starts_with(&lead), "case {case}");
            &result.text[lead.len()..]
        } else {
            assert!(!result.text.starts_with("Requested model "), "case {case}");
            &result.text[..]
        };
        // A failure is reported from its error item and names no message.
        if let Some(failure) = failure {
            assert_eq!(result.message_id, None, "case {case}");
            assert_eq!(result.turn_item_id.as_deref(), text(failure, "id"));
            assert!(
                body.starts_with(failure["failure"]["message"].as_str().unwrap()),
                "case {case}: {body}"
            );
            // The stop notice is never asked of a failure.
            assert_eq!(
                store
                    .asked
                    .iter()
                    .map(|(read, _)| *read)
                    .collect::<Vec<_>>(),
                ["items", "messages", "executed"],
                "case {case}"
            );
            continue;
        }
        assert_eq!(
            result.turn_item_id.as_deref(),
            said.and_then(|item| text(item, "id"))
        );
        // The message it names is one of the run's that said something, else the item's when
        // none did.
        let spoken = messages.iter().any(|message| !blank(text(message, "text")));
        match &result.message_id {
            Some(message_id) if spoken => assert!(
                messages.iter().any(|message| {
                    text(message, "id") == Some(message_id) && !blank(text(message, "text"))
                }),
                "case {case}"
            ),
            Some(message_id) => assert_eq!(
                said.and_then(|item| text(item, "messageId")),
                Some(message_id.as_str()),
                "case {case}"
            ),
            None => {
                assert!(said.is_none(), "case {case}");
                assert!(messages.iter().all(|message| blank(text(message, "text"))));
            }
        }
        // The stop notice ends the text.
        let body = match store.notices.get(id) {
            Some(notice) => body
                .strip_suffix(&format!("\n\n{}", text(notice, "message").unwrap()))
                .unwrap_or_else(|| panic!("case {case}: {body}")),
            None => body,
        };
        if result.message_id.is_none() && said.is_none() {
            let status = text(&run, "status").unwrap();
            let placeholder = if status == "completed" {
                "Child task completed without an assistant result.".to_owned()
            } else {
                format!("Child task ended with status {status}.")
            };
            assert_eq!(body, placeholder, "case {case}");
        } else {
            assert!(!blank(Some(body)), "case {case}");
        }
    }
}

#[test]
fn invariant_a_silent_completed_run_reports_the_first_earlier_run_that_said_something() {
    let mut draw = Draw::new(0x5EED_2502);
    for case in 0..CASES {
        let mut child = child(&mut draw);
        // Half the time every run completed in turn, so a silent run has earlier reports.
        if draw.below(2) == 0 {
            for (index, run) in child.runs.iter_mut().enumerate() {
                run.insert("status".into(), json!("completed"));
                run.insert("startedAt".into(), json!(iso(NOW)));
                run.insert("completedAt".into(), json!(iso(NOW + index as i64 * 1_000)));
            }
        }
        let mut store = results(&mut child, &mut draw);
        let run = if draw.below(2) == 0 {
            child.runs.last().unwrap().clone()
        } else {
            draw.pick(&child.runs).clone()
        };
        let id = text(&run, "id").unwrap().to_owned();
        // Half the time the run said nothing at all.
        if draw.below(2) == 0 {
            store.items.insert(id.clone(), Vec::new());
            store.messages.insert(id.clone(), Vec::new());
            store.notices.remove(&id);
        }
        let result = result_for_run(&mut store, &child, &run).unwrap();
        let asked: Vec<(&str, String)> = std::mem::take(&mut store.asked);
        let sourced =
            |result: &RunResult| result.message_id.is_some() || result.turn_item_id.is_some();
        let own = result_of_run(&mut store, "child", &run).unwrap();
        store.asked.clear();
        let mut expected = own.clone();
        let mut read = vec![id.clone()];
        let silent = text(&run, "status") == Some("completed")
            && !sourced(&own)
            && !store.notices.contains_key(&id);
        if silent {
            for earlier in child.report_runs(&run) {
                read.push(text(&earlier, "id").unwrap().to_owned());
                let report = result_of_run(&mut store, "child", &earlier).unwrap();
                if sourced(&report) {
                    expected = report;
                    break;
                }
            }
        }
        assert_eq!(result, expected, "case {case}");
        // Each run's reads come together, its own first and its stop notice after them.
        let mut runs: Vec<String> = Vec::new();
        for (_, run_id) in &asked {
            if runs.last() != Some(run_id) {
                runs.push(run_id.clone());
            }
        }
        assert_eq!(runs, read, "case {case}: {asked:?}");
        let own_reads = asked.iter().take_while(|(_, run_id)| *run_id == id).count();
        assert_eq!(asked[own_reads - 1], ("notice", id.clone()), "case {case}");
    }
}

/// The parent run `P`'s tasks: some of another run, some not the app's, in any state.
fn parent_tasks(draw: &mut Draw) -> Vec<Record> {
    (0..draw.below(5))
        .map(|index| {
            let run_id = *draw.pick(&["P", "P", "P", "Q"]);
            task(&format!("node:delegated-task:{index}"), run_id, draw)
        })
        .collect()
}

fn state_of(event: &Event) -> Option<&str> {
    delivery_state(&event.payload)
}

#[test]
fn invariant_a_wake_end_delivers_its_tasks_and_reserves_the_next_wake_for_what_ended_meanwhile() {
    let mut draw = Draw::new(0x5EED_2503);
    for case in 0..CASES {
        let mut store = Parent::default();
        let parent = thread("parent", &mut draw);
        store.thread = (draw.below(8) != 0).then(|| parent.clone());
        store.tasks = parent_tasks(&mut draw);
        // Most tasks wait on a wake: claimed by this one, or pending behind it.
        for task in &mut store.tasks {
            if draw.below(3) != 0 {
                let state = *draw.pick(&["claimed", "pending"]);
                task.insert("completionDelivery".into(), json!({ "state": state }));
            }
        }
        let ids: Vec<String> = store
            .tasks
            .iter()
            .filter_map(|task| text(task, "id").map(str::to_owned))
            .collect();
        let carried: Vec<String> = ids.iter().filter(|_| draw.below(2) == 0).cloned().collect();
        let generation = 1 + draw.below(3) as i64;
        let next_generation = generation + 1;
        let disposition = *draw.pick(&["open", "open", "stopped", "disposed"]);
        let delivery = match draw.below(6) {
            0 => Value::Null,
            1 => json!({ "generation": generation, "messageId": "older", "taskIds": carried }),
            _ => json!({ "generation": generation, "messageId": "wake", "taskIds": carried }),
        };
        if draw.below(8) != 0 {
            store.runs.insert(
                "P".into(),
                record(json!({
                    "id": "P",
                    "status": "completed",
                    "delegatedCompletion": if draw.below(8) == 0 { Value::Null } else {
                        json!({
                            "disposition": disposition,
                            "nextGeneration": next_generation,
                            "delivery": delivery,
                        })
                    },
                })),
            );
        }
        let status = *draw.pick(&[
            "completed",
            "completed",
            "cancelled",
            "failed",
            "interrupted",
        ]);
        let checkpointed = draw.below(2) == 0;
        if draw.below(8) != 0 {
            store.runs.insert(
                "W".into(),
                record(json!({
                    "id": "W",
                    "status": status,
                    "userMessageId": *draw.pick(&["wake", "wake", "wake", "other"]),
                    "checkpointId": checkpointed.then_some("checkpoint:W"),
                })),
            );
        }
        if draw.below(3) == 0 {
            store.capturing.insert("W".into());
        }
        let owned = draw.below(8) != 0;
        let ownership_generation = if draw.below(6) == 0 {
            generation + 1
        } else {
            generation
        };
        store.messages.insert(
            "wake".into(),
            record(json!({
                "id": "wake",
                "runId": "W",
                "delegatedCompletion": owned.then(|| json!({
                    "parentRunId": *draw.pick(&["P", "P", "P", "X"]),
                    "generation": ownership_generation,
                    "taskIds": carried,
                })),
            })),
        );
        let before = store.tasks.clone();
        let mut allocated = 0;
        let end = finish_wake(&mut store, "parent", "W", "now", |thread_id, ordinal| {
            allocated += 1;
            format!("message:{thread_id}:{ordinal}")
        })
        .unwrap();

        let wake_run = store.runs.get("W");
        let capturing = wake_run.is_some_and(|run| {
            text(run, "status") == Some("completed")
                && !checkpointed
                && store.capturing.contains("W")
        });
        // The capture is asked only of a completed run that has no checkpoint yet.
        assert_eq!(
            store.asked.contains(&Asked::Capturing("W".into())),
            wake_run.is_some_and(|run| text(run, "status") == Some("completed") && !checkpointed),
            "case {case}: {:?}",
            store.asked
        );
        let wake = &store.messages["wake"];
        let ownership = wake["delegatedCompletion"].clone();
        let parent_run = store
            .runs
            .get("P")
            .filter(|_| ownership["parentRunId"] == "P");
        let cohort = parent_run
            .map(|run| run["delegatedCompletion"].clone())
            .filter(Value::is_object);
        let current = wake_run.is_some()
            && !capturing
            && wake_run.is_some_and(|run| text(run, "userMessageId") == Some("wake"))
            && ownership.is_object()
            && cohort.as_ref().is_some_and(|cohort| {
                cohort["delivery"]["messageId"] == "wake"
                    && cohort["delivery"]["generation"] == ownership["generation"]
            })
            && store.thread.is_some();
        let Some(end) = end else {
            assert!(!current, "case {case}: a current wake's end was dropped");
            assert!(
                !store.asked.contains(&Asked::Tasks) && !store.asked.contains(&Asked::Count),
                "case {case}: {:?}",
                store.asked
            );
            assert_eq!(allocated, 0);
            continue;
        };
        assert!(current, "case {case}: a stale wake ended a cohort");
        let cohort = cohort.unwrap();
        let cancelled = status == "cancelled";
        let mine = |task: &Record| {
            text(task, "origin") == Some("app_owned") && text(task, "runId") == Some("P")
        };
        let returned = |task: &Record| {
            cancelled
                && carried
                    .iter()
                    .any(|id| Some(id.as_str()) == text(task, "id"))
                && delivery_state(task) == Some("claimed")
        };
        let next: Vec<String> = before
            .iter()
            .filter(|task| {
                mine(task)
                    && matches!(
                        text(task, "status"),
                        Some("completed" | "failed" | "cancelled" | "interrupted")
                    )
                    && (delivery_state(task) == Some("pending") || returned(task))
            })
            .filter_map(|task| text(task, "id").map(str::to_owned))
            .collect();
        let reserve = cohort["disposition"] == "open"
            && !parent.archived()
            && !parent.deleted()
            && !next.is_empty();
        let (run, tasks) = end.events.split_last().unwrap();
        assert_eq!(
            (run.kind, run.payload["id"].as_str()),
            ("run.updated", Some("P"))
        );
        let written = &run.payload["delegatedCompletion"];
        assert_eq!(written["disposition"], cohort["disposition"], "case {case}");
        assert_eq!(end.offer.is_some(), reserve, "case {case}");
        assert_eq!(store.asked.contains(&Asked::Count), reserve, "case {case}");
        assert_eq!(allocated, usize::from(reserve));
        if reserve {
            // The next wake carries exactly the tasks that ended meanwhile, at the next generation.
            assert_eq!(end.offer.as_deref(), Some("P"));
            assert_eq!(written["delivery"]["taskIds"], json!(next), "case {case}");
            assert_eq!(written["delivery"]["generation"], next_generation);
            assert_eq!(written["delivery"]["messageId"], "message:parent:8");
            assert_eq!(written["nextGeneration"], next_generation + 1);
        } else {
            assert!(written["delivery"].is_null(), "case {case}");
            assert_eq!(written["nextGeneration"], next_generation);
        }
        let mut seen = HashSet::new();
        for event in tasks {
            let id = event.payload["id"].as_str().unwrap();
            assert!(seen.insert(id), "case {case}: {id} written twice");
            let task = before
                .iter()
                .find(|task| text(task, "id") == Some(id))
                .unwrap();
            assert!(mine(task), "case {case}: another run's task {id}");
            let state = state_of(event);
            if reserve && next.iter().any(|next| next == id) {
                assert_eq!(state, Some("claimed"), "case {case}");
                continue;
            }
            // A cancelled wake delivers nothing; one that ran puts nothing back.
            assert!(
                carried.iter().any(|carried| carried == id)
                    && delivery_state(task) == Some("claimed"),
                "case {case}: {id} was not carried"
            );
            assert_eq!(
                state,
                Some(if cancelled { "pending" } else { "delivered" }),
                "case {case}"
            );
        }
        for task in before.iter().filter(|task| mine(task)) {
            let id = text(task, "id").unwrap();
            let carried_claim = carried.iter().any(|carried| carried == id)
                && delivery_state(task) == Some("claimed");
            let claimed = reserve && next.iter().any(|next| next == id);
            assert_eq!(
                seen.contains(id),
                carried_claim || claimed,
                "case {case}: {id}"
            );
        }
    }
}

#[test]
fn invariant_cancelling_a_queued_wake_disposes_exactly_the_tasks_it_carries() {
    let mut draw = Draw::new(0x5EED_2504);
    for case in 0..CASES {
        let mut store = Parent {
            tasks: parent_tasks(&mut draw),
            ..Parent::default()
        };
        let ids: Vec<String> = store
            .tasks
            .iter()
            .filter_map(|task| text(task, "id").map(str::to_owned))
            .chain((draw.below(6) == 0).then(|| "node:delegated-task:gone".to_owned()))
            .filter(|_| draw.below(3) != 0)
            .collect();
        let generation = *draw.pick(&[0, 1, 1, 1, 2]);
        let mut owned_ids = json!(ids);
        if draw.below(8) == 0 {
            owned_ids = json!([]);
        }
        let off = |draw: &mut Draw, good: &'static str, bad: &'static str| {
            if draw.below(12) == 0 { bad } else { good }
        };
        let run = record(json!({
            "id": off(&mut draw, "W", "P"),
            "threadId": off(&mut draw, "parent", "other"),
            "userMessageId": off(&mut draw, "wake", "other"),
        }));
        let wake = record(json!({
            "id": "wake",
            "threadId": off(&mut draw, "parent", "other"),
            "runId": off(&mut draw, "W", "other"),
            "delegatedCompletion": {
                "parentRunId": off(&mut draw, "P", "X"),
                "generation": generation,
                "taskIds": owned_ids,
            },
        }));
        let cohort = json!({
            "disposition": off(&mut draw, "open", "stopped"),
            "nextGeneration": 3,
            "delivery": {
                "generation": if draw.below(12) == 0 { 9 } else { generation },
                "messageId": off(&mut draw, "wake", "older"),
                "taskIds": ids,
            },
        });
        store.runs.insert(
            "P".into(),
            record(json!({
                "id": "P",
                "threadId": off(&mut draw, "parent", "other"),
                "delegatedCompletion": cohort,
            })),
        );
        let disposed = dispose_queued_wake(&mut store, "parent", &run, &wake, "now").unwrap();

        let parent_run = store
            .runs
            .get(wake["delegatedCompletion"]["parentRunId"].as_str().unwrap());
        let carries = |task: &Record| {
            text(task, "origin") == Some("app_owned")
                && text(task, "threadId") == Some("parent")
                && text(task, "runId") == Some("P")
                && matches!(
                    text(task, "status"),
                    Some("completed" | "failed" | "cancelled" | "interrupted")
                )
                && delivery_state(task) == Some("claimed")
        };
        let current = parent_run.is_some_and(|parent| {
            let delivery = &parent["delegatedCompletion"]["delivery"];
            let ownership = &wake["delegatedCompletion"];
            text(&run, "threadId") == Some("parent")
                && text(&wake, "threadId") == Some("parent")
                && text(&wake, "runId") == text(&run, "id")
                && text(&wake, "id") == text(&run, "userMessageId")
                && text(parent, "threadId") == Some("parent")
                && text(&run, "id") != Some("P")
                && parent["delegatedCompletion"]["disposition"] == "open"
                && delivery["messageId"] == "wake"
                && delivery["generation"]
                    .as_u64()
                    .is_some_and(|generation| generation >= 1)
                && delivery["generation"] == ownership["generation"]
                && delivery["taskIds"] == ownership["taskIds"]
                && !ids.is_empty()
        });
        // Every task it carries is a claimed result of the cohort's run, or nothing is disposed.
        let all_claimed = ids.iter().all(|id| {
            store
                .tasks
                .iter()
                .any(|task| text(task, "id") == Some(id) && carries(task))
        });
        let Some(events) = disposed else {
            assert!(
                !(current && all_claimed),
                "case {case}: a current wake kept its tasks"
            );
            continue;
        };
        assert!(
            current && all_claimed,
            "case {case}: a stale wake disposed tasks"
        );
        let (last, tasks) = events.split_last().unwrap();
        assert_eq!(tasks.len(), ids.len(), "case {case}");
        for (event, id) in tasks.iter().zip(store.tasks.iter().filter_map(|task| {
            text(task, "id").filter(|id| ids.iter().any(|carried| carried == id))
        })) {
            assert_eq!(event.payload["id"], id, "case {case}");
            assert_eq!(state_of(event), Some("disposed"));
        }
        // The reservation is cleared; the cohort stays open at its next generation.
        assert_eq!(last.kind, "run.updated");
        assert_eq!(
            last.payload["delegatedCompletion"],
            json!({ "disposition": "open", "nextGeneration": 3, "delivery": null }),
            "case {case}"
        );
    }
}

#[test]
fn invariant_a_disposal_ends_only_the_cohorts_it_covers_and_disposes_only_unsettled_tasks() {
    const STATUSES: &[&str] = &["completed", "running", "queued", "waiting", "cancelled"];
    let mut draw = Draw::new(0x5EED_2505);
    for case in 0..CASES {
        let mut store = Parent::default();
        let ids: Vec<String> = (0..1 + draw.below(5))
            .map(|index| format!("R{index}"))
            .collect();
        let runs: Vec<Record> = ids
            .iter()
            .map(|id| {
                let mut run = record(json!({ "id": id, "status": *draw.pick(STATUSES) }));
                match draw.below(4) {
                    0 => {}
                    1 => {
                        run.insert("delegatedCompletion".into(), Value::Null);
                    }
                    _ => {
                        let delivery = (draw.below(2) == 0)
                            .then(|| json!({ "messageId": format!("wake:{id}") }));
                        run.insert(
                            "delegatedCompletion".into(),
                            json!({
                                "disposition": *draw.pick(&["open", "stopped", "disposed"]),
                                "nextGeneration": 1 + draw.below(4),
                                "delivery": delivery,
                            }),
                        );
                    }
                }
                run
            })
            .collect();
        for id in &ids {
            if draw.below(2) == 0 {
                store.messages.insert(
                    format!("wake:{id}"),
                    record(json!({ "id": format!("wake:{id}"), "runId": draw.pick(&ids) })),
                );
            }
        }
        store.tasks = (0..draw.below(6))
            .map(|index| {
                let run_id = if draw.below(6) == 0 {
                    "gone"
                } else {
                    draw.pick(&ids)
                };
                task(&format!("node:delegated-task:{index}"), run_id, &mut draw)
            })
            .collect();
        let disposal = match draw.below(4) {
            0 => Disposal::Stop,
            1 => Disposal::Interrupt {
                run_id: draw.pick(&ids),
                parent_run_id: draw.below(2).eq(&0).then(|| draw.pick(&ids).as_str()),
            },
            2 => Disposal::Archive,
            _ => Disposal::Delete,
        };
        let mut events = Vec::new();
        let mut cancelled = Vec::new();
        dispose_cohorts(
            &mut store,
            "parent",
            &runs,
            disposal,
            "now",
            &mut events,
            |run| {
                cancelled.push(text(run, "id").unwrap().to_owned());
                Ok(vec![Event {
                    kind: "run.cancelled",
                    payload: run.clone(),
                    ..Event::default()
                }])
            },
        )
        .unwrap();

        let stopping = matches!(disposal, Disposal::Stop | Disposal::Interrupt { .. });
        assert_eq!(store.asked.first(), Some(&Asked::Tasks), "case {case}");
        assert_eq!(
            store
                .asked
                .iter()
                .filter(|asked| **asked == Asked::Tasks)
                .count(),
            1
        );
        if !stopping {
            assert!(
                cancelled.is_empty() && store.asked.len() == 1,
                "case {case}"
            );
        }
        let run = |id: &str| runs.iter().find(|run| text(run, "id") == Some(id));
        let cohort = |id: &str| {
            run(id)
                .and_then(|run| run.get("delegatedCompletion"))
                .filter(|cohort| cohort.is_object())
        };
        let mine: Vec<&Record> = store
            .tasks
            .iter()
            .filter(|task| text(task, "origin") == Some("app_owned"))
            .collect();
        let settled = |task: &Record| {
            matches!(
                delivery_state(task),
                Some("acknowledged" | "delivered" | "disposed")
            )
        };
        let covers = |id: &str| {
            let held = mine.iter().any(|task| {
                text(task, "runId") == Some(id)
                    && match disposal {
                        Disposal::Stop | Disposal::Interrupt { .. } => !settled(task),
                        Disposal::Archive => {
                            !(matches!(
                                text(task, "status"),
                                Some("completed" | "failed" | "cancelled" | "interrupted")
                            ) && settled(task)
                                && !run(id).is_some_and(|run| {
                                    matches!(
                                        text(run, "status"),
                                        Some("queued" | "running" | "waiting")
                                    )
                                }))
                        }
                        Disposal::Delete => true,
                    }
            });
            let reserved =
                cohort(id).is_some_and(|cohort| !stopping || cohort["delivery"].is_object());
            let scoped = match disposal {
                Disposal::Interrupt {
                    run_id,
                    parent_run_id,
                } => id == run_id || Some(id) == parent_run_id,
                _ => true,
            };
            run(id).is_some() && (held || reserved) && scoped
        };
        let ended: Vec<&Event> = events
            .iter()
            .filter(|event| event.kind == "run.updated")
            .collect();
        let ended_ids: Vec<&str> = ended
            .iter()
            .map(|event| event.payload["id"].as_str().unwrap())
            .collect();
        let expected: HashSet<&str> = ids
            .iter()
            .map(String::as_str)
            .filter(|id| covers(id))
            .collect();
        assert_eq!(
            ended_ids.iter().copied().collect::<HashSet<_>>(),
            expected,
            "case {case}"
        );
        assert_eq!(
            ended_ids.len(),
            expected.len(),
            "case {case}: a cohort ended twice"
        );
        for event in &ended {
            let id = event.payload["id"].as_str().unwrap();
            let previous = cohort(id);
            let written = &event.payload["delegatedCompletion"];
            // A disposed cohort stays disposed; the rest end as the command says.
            let disposition = if previous.is_some_and(|cohort| cohort["disposition"] == "disposed")
            {
                "disposed"
            } else if stopping {
                "stopped"
            } else {
                "disposed"
            };
            assert_eq!(written["disposition"], disposition, "case {case}");
            assert!(written["delivery"].is_null());
            assert_eq!(
                written["nextGeneration"],
                previous.map_or(json!(1), |cohort| cohort["nextGeneration"].clone()),
                "case {case}"
            );
        }
        // A queued wake is cancelled only by a stop of the cohort that reserved it.
        for id in &cancelled {
            assert!(stopping, "case {case}");
            let wake = run(id).unwrap();
            assert_eq!(text(wake, "status"), Some("queued"));
            assert!(
                ended_ids.iter().any(|ended| {
                    cohort(ended)
                        .and_then(|cohort| cohort["delivery"]["messageId"].as_str())
                        .and_then(|message| store.messages.get(message))
                        .is_some_and(|message| message["runId"] == id.as_str())
                }),
                "case {case}: {id} reserved by no ended cohort"
            );
        }
        for task in &store.tasks {
            let id = task["id"].as_str().unwrap();
            let written = events
                .iter()
                .filter(|event| event.kind == "subagent.updated" && event.payload["id"] == id)
                .count();
            let expected = text(task, "origin") == Some("app_owned")
                && !settled(task)
                && text(task, "runId").is_some_and(|run| ended_ids.contains(&run));
            assert_eq!(written, usize::from(expected), "case {case}: {id}");
        }
        assert!(
            events
                .iter()
                .filter(|event| event.kind == "subagent.updated")
                .all(|event| state_of(event) == Some("disposed"))
        );
    }
}
