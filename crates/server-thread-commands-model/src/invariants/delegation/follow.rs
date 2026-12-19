//! Invariants for what follows delegated tasks (`threads::delegation::follow`): a wake is
//! offered only while its cohort can still take it and was never dispatched, a restart finishes
//! only a wake whose run ended and offers one never dispatched, the run that read a result is the
//! latest under way on its instance, only a run's end or a child's own work syncs a child, only a
//! thread that settles or leaves the list sweeps every thread at once, a thread offers a wake for
//! each run whose cohort reserved one, in order, and Stop reaches each child of a thread's tasks
//! once, reading only what it needs.

use serde_json::{Value, json};
use tern_server_projection_model::thread::Thread;

use super::super::{CASES, Draw};
use super::commands::Store;
use super::{record, text, thread};
use crate::threads::delegation::Record;
use crate::threads::delegation::follow::{
    Due, Recovery, observed_run, offer_due, offered_runs, recover_wake, settles_soon,
    stopped_children, syncs_child, wake_ended,
};

const ENDED: &[&str] = &[
    "completed",
    "failed",
    "cancelled",
    "interrupted",
    "rolled_back",
];
const STATUSES: &[&str] = &[
    "completed",
    "failed",
    "cancelled",
    "interrupted",
    "rolled_back",
    "queued",
    "preparing",
    "starting",
    "running",
    "waiting",
];

/// The parent's run `P` with the cohort that may reserve a wake, and the wake message and run.
fn cohort_store(draw: &mut Draw) -> Store {
    let mut store = Store::default();
    if draw.below(8) != 0 {
        store
            .threads
            .insert("parent".into(), Ok(thread("parent", draw)));
    }
    let mut runs = Vec::new();
    if draw.below(6) != 0 {
        let delivery = match draw.below(5) {
            0 => Value::Null,
            1 => json!({ "generation": 2, "taskIds": ["A"] }),
            2 => json!({ "generation": 2, "messageId": "", "taskIds": ["A"] }),
            _ => json!({
                "generation": 2,
                "messageId": "wake",
                "taskIds": if draw.below(4) == 0 { json!([]) } else { json!(["A", "B"]) },
            }),
        };
        runs.push(record(json!({
            "id": "P",
            "providerThreadId": if draw.below(5) == 0 { Value::Null } else { json!("pt") },
            "delegatedCompletion": {
                "disposition": *draw.pick(&["open", "open", "stopped", "disposed"]),
                "delivery": delivery,
            },
        })));
    }
    if draw.below(2) == 0 {
        let run_id = *draw.pick(&["W", "W", "X"]);
        store.messages.insert(
            "wake".into(),
            record(json!({ "id": "wake", "runId": run_id })),
        );
        if draw.below(4) != 0 {
            let mut run = record(json!({ "id": "W", "status": *draw.pick(STATUSES) }));
            if draw.below(8) == 0 {
                run.remove("id");
            }
            runs.push(run);
        }
    }
    store.runs.insert("parent".into(), runs);
    store
}

fn wake_run(store: &Store) -> Option<Record> {
    let run_id = text(store.messages.get("wake")?, "runId")?;
    store.runs["parent"]
        .iter()
        .find(|run| text(run, "id") == Some(run_id))
        .cloned()
}

#[test]
fn invariant_a_wake_is_offered_only_while_its_cohort_names_and_can_take_it_and_was_never_dispatched()
 {
    let mut draw = Draw::new(0x5EED_2811);
    for case in 0..CASES {
        let mut store = cohort_store(&mut draw);
        let due = offer_due(&mut store, "parent", "P").unwrap();
        let Some(Ok(parent)) = store.threads.get("parent").cloned() else {
            assert!(
                due.is_none() && store.asked == ["thread:parent"],
                "case {case}"
            );
            continue;
        };
        let Some(run) = store.runs["parent"]
            .iter()
            .find(|run| text(run, "id") == Some("P"))
            .cloned()
        else {
            assert!(due.is_none(), "case {case}");
            assert_eq!(store.asked, ["thread:parent", "runs:parent"]);
            continue;
        };
        let cohort = &run["delegatedCompletion"];
        let delivery = &cohort["delivery"];
        let carries = delivery["taskIds"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty());
        let message_id = delivery["messageId"].as_str().unwrap_or_default();
        // A delivery that names no wake message is offered nothing.
        let open = !parent.archived()
            && !parent.deleted()
            && cohort["disposition"] == "open"
            && !message_id.is_empty()
            && carries
            && !run["providerThreadId"].is_null();
        // The wake message is read only when nothing else rules the wake out.
        let asked_message = store.asked.len() == 3;
        assert_eq!(asked_message, open, "case {case}");
        let dispatched = open && store.messages.contains_key(message_id);
        match due {
            Some(Due {
                message_id: id,
                generation,
                task_ids,
            }) => {
                assert!(open && !dispatched, "case {case}");
                assert_eq!(id, message_id);
                assert_eq!(generation, delivery["generation"]);
                assert_eq!(json!(task_ids), delivery["taskIds"]);
            }
            None => assert!(!open || dispatched, "case {case}"),
        }
    }
}

/// The behavior change of #464's Part 29: a delivery whose wake message id is missing or empty is
/// offered nothing, as upstream offers nothing without a delivery, and no message is looked up
/// under an empty id.
#[test]
fn invariant_a_delivery_that_names_no_wake_message_is_offered_nothing() {
    for message_id in [None, Some("")] {
        let mut store = Store::default();
        store.threads.insert(
            "parent".into(),
            Ok(Thread(record(json!({ "id": "parent" })))),
        );
        let mut delivery = json!({ "generation": 2, "taskIds": ["A"] });
        if let Some(message_id) = message_id {
            delivery["messageId"] = json!(message_id);
        }
        store.runs.insert(
            "parent".into(),
            vec![record(json!({
                "id": "P",
                "providerThreadId": "pt",
                "delegatedCompletion": { "disposition": "open", "delivery": delivery },
            }))],
        );
        assert_eq!(offer_due(&mut store, "parent", "P").unwrap(), None);
        assert_eq!(
            store.asked,
            ["thread:parent", "runs:parent"],
            "{message_id:?}"
        );
    }
}

#[test]
fn invariant_a_restart_finishes_only_an_ended_wake_and_offers_one_never_dispatched() {
    let mut draw = Draw::new(0x5EED_2812);
    for case in 0..CASES {
        let mut store = cohort_store(&mut draw);
        let recovery = recover_wake(&mut store, "parent", "P").unwrap();
        let message_id = store.runs["parent"]
            .iter()
            .find(|run| text(run, "id") == Some("P"))
            .and_then(|run| run["delegatedCompletion"]["delivery"]["messageId"].as_str());
        let Some(message_id) = message_id else {
            assert_eq!(recovery, Recovery::Offer, "case {case}");
            assert_eq!(store.asked, ["runs:parent"], "case {case}");
            continue;
        };
        assert_eq!(
            store.asked,
            [
                String::from("runs:parent"),
                format!("message:parent:{message_id}")
            ],
            "case {case}"
        );
        // Only the message the cohort names can be its wake.
        let wake = (message_id == "wake").then(|| wake_run(&store)).flatten();
        match (wake, recovery) {
            (None, Recovery::Offer) => {}
            (Some(run), Recovery::Finish(id)) => {
                assert_eq!(text(&run, "id"), Some(id.as_str()));
                assert!(
                    ENDED.contains(&text(&run, "status").unwrap()),
                    "case {case}"
                );
            }
            (Some(run), Recovery::Wait) => {
                let ended = text(&run, "status").is_some_and(|status| ENDED.contains(&status));
                assert!(!ended || text(&run, "id").is_none(), "case {case}");
            }
            (run, recovery) => panic!("case {case}: {run:?} gave {recovery:?}"),
        }
    }
}

#[test]
fn invariant_the_run_that_read_a_result_is_the_latest_under_way_on_its_instance() {
    let mut draw = Draw::new(0x5EED_2813);
    for case in 0..CASES {
        let runs: Vec<Record> = (0..draw.below(6))
            .map(|index| {
                record(json!({
                    "id": format!("r{index}"),
                    "ordinal": draw.below(10),
                    "status": *draw.pick(STATUSES),
                    "providerInstanceId": *draw.pick(&["codex", "claude"]),
                }))
            })
            .collect();
        let observed = observed_run(&runs, "codex");
        let under_way = |run: &&Record| {
            matches!(
                text(run, "status"),
                Some("preparing" | "starting" | "running" | "waiting")
            ) && text(run, "providerInstanceId") == Some("codex")
        };
        let latest = runs
            .iter()
            .filter(under_way)
            .map(|run| run["ordinal"].as_i64().unwrap())
            .max();
        match observed {
            None => assert!(latest.is_none(), "case {case}"),
            Some(id) => {
                let run = runs
                    .iter()
                    .find(|run| text(run, "id") == Some(&id))
                    .unwrap();
                assert!(under_way(&run), "case {case}");
                assert_eq!(run["ordinal"].as_i64(), latest, "case {case}");
            }
        }
    }
}

#[test]
fn invariant_only_a_runs_end_or_a_childs_own_work_syncs_a_child() {
    const KINDS: &[&str] = &[
        "run.updated",
        "provider-thread.updated",
        "subagent.updated",
        "provider-session.updated",
        "thread.settled",
    ];
    for kind in KINDS {
        for status in STATUSES.iter().map(|status| Some(*status)).chain([None]) {
            let ended = wake_ended(kind, status);
            assert_eq!(
                ended,
                *kind == "run.updated" && status.is_some_and(|status| ENDED.contains(&status)),
                "{kind} {status:?}"
            );
            assert!(!syncs_child(kind, false, ended, status));
            assert_eq!(
                syncs_child(kind, true, ended, status),
                ended
                    || status == Some("waiting")
                    || matches!(*kind, "provider-thread.updated" | "subagent.updated"),
                "{kind} {status:?}"
            );
        }
    }
}

#[test]
fn invariant_only_a_thread_that_settles_or_leaves_the_list_sweeps_every_thread_at_once() {
    const LEAVES: &[&str] = &["thread.settled", "thread.archived", "thread.deleted"];
    for kind in [
        "run.updated",
        "provider-thread.updated",
        "subagent.updated",
        "provider-session.updated",
        "provider-session.detached",
        "run.background-work-cancelled",
        "thread.settled",
        "thread.archived",
        "thread.deleted",
        "thread.unarchived",
        "thread.created",
    ] {
        assert_eq!(settles_soon(kind), LEAVES.contains(&kind), "{kind}");
    }
}

#[test]
fn invariant_a_thread_offers_a_wake_for_each_run_that_reserved_one_in_order() {
    let mut draw = Draw::new(0x5EED_2815);
    for case in 0..CASES {
        let runs: Vec<Record> = (0..draw.below(5))
            .map(|index| {
                let mut run = record(json!({
                    "id": format!("r{index}"),
                    "delegatedCompletion": match draw.below(5) {
                        0 => Value::Null,
                        1 => json!({ "disposition": "open" }),
                        2 => json!({ "disposition": "open", "delivery": null }),
                        3 => json!({ "disposition": "open", "delivery": "wake" }),
                        _ => json!({
                            "disposition": *draw.pick(&["open", "stopped", "disposed"]),
                            "delivery": { "messageId": "wake" },
                        }),
                    },
                }));
                if draw.below(8) == 0 {
                    run.remove("id");
                }
                run
            })
            .collect();
        let reserved: Vec<&str> = runs
            .iter()
            .filter(|run| run["delegatedCompletion"]["delivery"].is_object())
            .filter_map(|run| text(run, "id"))
            .collect();
        // Every reserved delivery is offered, whatever its cohort's disposition: `offer_due`
        // decides whether it still can be.
        assert_eq!(offered_runs(&runs), reserved, "case {case}");
    }
}

#[test]
fn invariant_stop_reaches_each_child_once_and_reads_only_what_it_needs() {
    let mut draw = Draw::new(0x5EED_2814);
    for case in 0..CASES {
        let mut store = Store::default();
        let children = ["c0", "c1", "c2"];
        let tasks: Vec<Record> = (0..draw.below(6))
            .map(|_| {
                record(json!({
                    "origin": *draw.pick(&["app_owned", "app_owned", "provider"]),
                    "childThreadId": *draw.pick(&children),
                    "status": *draw.pick(&["pending", "running", "waiting", "completed", "failed"]),
                }))
            })
            .collect();
        store.tasks.insert("parent".into(), tasks.clone());
        for child in children {
            if draw.below(5) != 0 {
                let deleted = draw.below(5) == 0;
                store.threads.insert(
                    child.into(),
                    Ok(Thread(record(json!({
                        "id": child,
                        "deletedAt": deleted.then_some("2026-12-18T00:00:00.000Z"),
                    })))),
                );
            }
            let runs: Vec<Record> = (0..draw.below(3))
                .map(|_| {
                    let mut run = record(json!({ "status": *draw.pick(STATUSES) }));
                    if draw.below(6) == 0 {
                        run.insert(
                            "delegatedCompletion".into(),
                            json!({ "delivery": { "messageId": "m" } }),
                        );
                    }
                    run
                })
                .collect();
            store.runs.insert(child.into(), runs);
            if draw.below(3) == 0 {
                store.background.insert(child.into());
            }
            if draw.below(2) == 0 {
                store.tasks.insert(
                    child.into(),
                    vec![record(
                        json!({ "origin": *draw.pick(&["app_owned", "provider"]) }),
                    )],
                );
            }
        }
        let reached = stopped_children(&mut store, "parent").unwrap();
        let named: Vec<&str> = tasks
            .iter()
            .filter(|task| text(task, "origin") == Some("app_owned"))
            .filter_map(|task| text(task, "childThreadId"))
            .collect();
        let mut order: Vec<&str> = Vec::new();
        for child in &named {
            if !order.contains(child) {
                order.push(child);
            }
        }
        let readable: Vec<&str> = order
            .iter()
            .copied()
            .filter(|child| store.threads.contains_key(*child))
            .collect();
        let ids: Vec<&str> = reached.iter().map(|(id, _, _)| id.as_str()).collect();
        assert_eq!(ids, readable, "case {case}");
        for child in order {
            // A child is read once, its provider threads only when none of its runs works.
            let asked = |what: &str| {
                store
                    .asked
                    .iter()
                    .filter(|asked| **asked == format!("{what}:{child}"))
                    .count()
            };
            // A child that cannot be read is tried again for each task that names it.
            let Some(Ok(thread)) = store.threads.get(child) else {
                let tries = named.iter().filter(|named| **named == child).count();
                assert_eq!(asked("thread"), tries, "case {case}");
                assert_eq!(asked("runs") + asked("tasks") + asked("background"), 0);
                continue;
            };
            assert_eq!(asked("thread"), 1, "case {case}");
            let runs = &store.runs[child];
            let running = runs.iter().any(|run| {
                matches!(
                    text(run, "status"),
                    Some("preparing" | "starting" | "running" | "queued")
                ) || run
                    .get("delegatedCompletion")
                    .is_some_and(|cohort| cohort["delivery"].is_object())
            });
            let pending = !thread.deleted() && !running;
            assert_eq!(asked("background"), usize::from(pending), "case {case}");
            let works = !thread.deleted() && (running || store.background.contains(child));
            let active = tasks.iter().any(|task| {
                text(task, "origin") == Some("app_owned")
                    && text(task, "childThreadId") == Some(child)
                    && matches!(
                        text(task, "status"),
                        Some("pending" | "running" | "waiting")
                    )
            });
            let delegates = store.tasks.get(child).is_some_and(|tasks| {
                tasks
                    .iter()
                    .any(|task| text(task, "origin") == Some("app_owned"))
            });
            let entry = reached.iter().find(|(id, _, _)| id == child).unwrap();
            assert_eq!(entry.1, active || works, "case {case}");
            assert_eq!(entry.2, delegates, "case {case}");
        }
    }
}
