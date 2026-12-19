//! Invariants for what a cancel stops (`threads::delegation::cancel`): only the session still
//! bound to its thread's provider thread owns it, each delegate stops after the ones under it, a
//! tree it cannot stop whole is refused before anything stops, only the child's own Stop replays
//! a cancel, and only the task's own queued runs are removed.

use std::collections::HashSet;

use serde_json::{Value, json};
use tern_server_projection_model::thread::Thread;

use super::super::{CASES, Draw};
use super::commands::Store;
use super::{child, record, text};
use crate::threads::delegation::Record;
use crate::threads::delegation::cancel::{
    OwnerReads, Unstoppable, cancel_stops, cancelled_task, modes, owns, queued_cancels, replays,
    stop_command_id,
};
use crate::threads::work::BoundSession;
use crate::turns::intake::Limit;

/// The sessions and provider thread an ownership check reads, and what it asked, in order.
#[derive(Default)]
struct Owners {
    sessions: Vec<BoundSession>,
    provider: Option<Record>,
    asked: Vec<&'static str>,
}

impl OwnerReads for Owners {
    type Error = ();

    fn bound_sessions(&mut self, thread_id: &str) -> Result<Vec<BoundSession>, ()> {
        assert_eq!(thread_id, "P");
        self.asked.push("sessions");
        Ok(self.sessions.clone())
    }

    fn provider_thread(&mut self, id: &str) -> Result<Option<Record>, ()> {
        assert_eq!(id, "pt");
        self.asked.push("provider");
        Ok(self.provider.clone())
    }
}

#[test]
fn invariant_a_session_owns_its_thread_only_while_bound_to_its_provider_thread_reading_only_what_it_needs()
 {
    let mut draw = Draw::new(0x5EED_4006);
    for case in 0..CASES {
        let field = |draw: &mut Draw, value: &str| {
            if draw.below(8) == 0 {
                Value::Null
            } else {
                json!(value)
            }
        };
        let owner = Thread(record(json!({
            "id": "P",
            "activeProviderThreadId": field(&mut draw, "pt"),
            "providerInstanceId": *draw.pick(&["codex", "codex", "claude"]),
            "archivedAt": if draw.below(8) == 0 { json!("2026-12-01T00:00:00.000Z") } else { Value::Null },
            "deletedAt": if draw.below(8) == 0 { json!("2026-12-01T00:00:00.000Z") } else { Value::Null },
            "runtimeMode": field(&mut draw, "full-access"),
            "interactionMode": field(&mut draw, "default"),
        })));
        let mut store = Owners {
            sessions: (0..draw.below(3))
                .map(|_| BoundSession {
                    id: draw.pick(&["s", "s", "other"]).to_string(),
                    driver: "codex".into(),
                    provider_instance_id: draw.pick(&["codex", "codex", "claude"]).to_string(),
                    status: draw
                        .pick(&["running", "ready", "stopped", "error"])
                        .to_string(),
                    switches_runtime_mode: false,
                    hosts_many_threads: false,
                })
                .collect(),
            provider: (draw.below(6) != 0).then(|| {
                record(json!({
                    "appThreadId": *draw.pick(&["P", "P", "Q"]),
                    "providerInstanceId": *draw.pick(&["codex", "codex", "claude"]),
                    "providerSessionId": *draw.pick(&["s", "s", "other"]),
                }))
            }),
            asked: Vec::new(),
        };
        let owned = owns(&mut store, "P", &owner, "s", "codex").unwrap();
        let may = owner.text("activeProviderThreadId").is_some()
            && !owner.deleted()
            && !owner.archived()
            && owner.provider_instance_id() == Some("codex");
        let bound = store.sessions.iter().any(|binding| {
            binding.id == "s"
                && binding.provider_instance_id == "codex"
                && !matches!(binding.status.as_str(), "stopped" | "error")
        });
        let on_provider = store.provider.as_ref().is_some_and(|provider| {
            text(provider, "appThreadId") == Some("P")
                && text(provider, "providerInstanceId") == Some("codex")
                && text(provider, "providerSessionId") == Some("s")
        });
        assert_eq!(owned, may && bound && on_provider, "case {case}");
        let asked: &[&str] = match (may, bound) {
            (false, _) => &[],
            (true, false) => &["sessions"],
            (true, true) => &["sessions", "provider"],
        };
        assert_eq!(store.asked, asked, "case {case}");
        // The modes a cancel stays within are the owner's, both or none.
        let limit = modes(&owner);
        match (owner.text("runtimeMode"), owner.text("interactionMode")) {
            (Some(runtime), Some(interaction)) => {
                let limit = limit.unwrap();
                assert_eq!(
                    (limit.runtime_mode.as_str(), limit.interaction_mode.as_str()),
                    (runtime, interaction)
                );
            }
            _ => assert!(limit.is_none(), "case {case}"),
        }
    }
}

#[test]
fn invariant_a_cancel_takes_only_the_parents_own_task_and_replays_only_the_childs_accepted_stop() {
    let mut draw = Draw::new(0x5EED_4007);
    for case in 0..CASES {
        let tasks: Vec<Record> = (0..draw.below(4))
            .map(|index| {
                record(json!({
                    "id": *draw.pick(&["A", "B"]),
                    "origin": *draw.pick(&["app_owned", "app_owned", "provider"]),
                    "childThreadId": *draw.pick(&["c", "c", "d"]),
                    "index": index,
                }))
            })
            .collect();
        let found = cancelled_task(tasks.clone(), "A", "c");
        let first = tasks.iter().find(|task| {
            text(task, "id") == Some("A")
                && text(task, "origin") == Some("app_owned")
                && text(task, "childThreadId") == Some("c")
        });
        assert_eq!(found.as_ref(), first, "case {case}");

        let thread = *draw.pick(&["c", "c", "P"]);
        let status = *draw.pick(&["accepted", "accepted", "rejected"]);
        let command = *draw.pick(&["thread.stop", "thread.stop", "message.dispatch"]);
        assert_eq!(
            replays(thread, status, command, "c"),
            thread == "c" && status == "accepted" && command == "thread.stop",
            "case {case}"
        );
    }
    // The child's Stop carries the cancel's own id; each delegate under it gets its own.
    assert_eq!(stop_command_id("cancel", "c", "c"), "cancel");
    let delegates: HashSet<_> = ["d", "e"]
        .into_iter()
        .map(|target| stop_command_id("cancel", target, "c"))
        .collect();
    assert_eq!(delegates.len(), 2);
    assert!(delegates.iter().all(|id| id.starts_with("cancel:stop:")));
}

const CEILING: &str = "plan";

/// A delegation tree under `c0`: each delegate's parent, whether its task is still active, and
/// whether it still works, with at most one fault: a task back to the caller or to a thread
/// already reached, a missing thread, one with no modes, one above the ceiling, or a deleted
/// thread above it, which is not checked. Only one of the two ceilings is that strict, so each
/// must be checked.
#[test]
fn invariant_a_cancel_stops_each_delegate_after_the_ones_under_it_or_refuses_the_whole_tree() {
    let mut draw = Draw::new(0x5EED_2804);
    let ceiling = Limit {
        runtime_mode: "full-access".into(),
        interaction_mode: CEILING.into(),
    };
    let loose = Limit {
        runtime_mode: "full-access".into(),
        interaction_mode: "default".into(),
    };
    for case in 0..CASES {
        let count = 1 + draw.below(6);
        let mut store = Store::default();
        let mut parents = vec![None];
        let mut stopped = vec![true];
        let mut active_tasks = vec![true];
        for index in 1..count {
            let parent = draw.below(index);
            let active = draw.below(2) == 0;
            let works = draw.below(3) == 0;
            let mut tasks = vec![record(json!({
                "origin": "app_owned",
                "childThreadId": format!("c{index}"),
                "status": if active { "running" } else { "completed" },
            }))];
            if draw.below(4) == 0 {
                tasks.push(record(json!({
                    "origin": "app_owned",
                    "childThreadId": format!("c{index}"),
                    "status": "completed",
                })));
            }
            store
                .tasks
                .entry(format!("c{parent}"))
                .or_default()
                .extend(tasks);
            if works {
                store.runs.insert(
                    format!("c{index}"),
                    vec![record(
                        json!({ "id": format!("r{index}"), "status": "running" }),
                    )],
                );
            }
            parents.push(Some(parent));
            stopped.push(active || works);
            active_tasks.push(active);
        }
        for index in 0..count {
            store.threads.insert(
                format!("c{index}"),
                Ok(Thread(record(json!({
                    "id": format!("c{index}"),
                    "runtimeMode": "full-access",
                    "interactionMode": CEILING,
                })))),
            );
        }
        let faulty = format!("c{}", draw.below(count));
        let fault = draw.below(7);
        match fault {
            0 => {
                let back = *draw.pick(&["caller", "c0"]);
                store.tasks.entry(faulty.clone()).or_default().push(record(
                    json!({ "origin": "app_owned", "childThreadId": back, "status": "running" }),
                ));
                store.threads.insert(
                    "caller".into(),
                    Ok(Thread(record(json!({ "id": "caller" })))),
                );
            }
            1 => {
                store.threads.remove(&faulty);
            }
            2 => {
                store.threads.insert(
                    faulty.clone(),
                    Ok(Thread(record(
                        json!({ "id": faulty, "runtimeMode": "full-access" }),
                    ))),
                );
            }
            3 | 4 => {
                let deleted = fault == 4;
                store.threads.insert(
                    faulty.clone(),
                    Ok(Thread(record(json!({
                        "id": faulty,
                        "runtimeMode": "full-access",
                        "interactionMode": "default",
                        "deletedAt": deleted.then_some("2026-12-18T00:00:00.000Z"),
                    })))),
                );
            }
            _ => {}
        }
        let ceilings = if draw.below(2) == 0 {
            [&ceiling, &loose]
        } else {
            [&loose, &ceiling]
        };
        let stops = cancel_stops(&mut store, "caller", "c0", ceilings).unwrap();
        let index_of = |id: &str| id[1..].parse::<usize>().unwrap();
        let under = |index: usize, top: usize| {
            let mut at = Some(index);
            while let Some(node) = at {
                if node == top {
                    return true;
                }
                at = parents[node];
            }
            false
        };
        // A missing delegate is skipped with the tree under it; only a missing child refuses.
        let skipped =
            |index: usize| fault == 1 && faulty != "c0" && under(index, index_of(&faulty));
        match (fault, stops) {
            (0, Err(Unstoppable::Changed)) | (2, Err(Unstoppable::Denied)) => {}
            (1, Err(Unstoppable::Unavailable)) if faulty == "c0" => {}
            (
                3,
                Err(Unstoppable::Escalated {
                    thread_id, mode, ..
                }),
            ) => {
                assert_eq!(thread_id, faulty, "case {case}");
                assert_eq!(mode, "interaction");
            }
            (1 | 4.., Ok(stops)) => {
                // Each thread is visited once, and stops after every stopped thread under it.
                for index in 0..count {
                    let visits = store
                        .asked
                        .iter()
                        .filter(|asked| **asked == format!("thread:c{index}"))
                        .count();
                    assert!(visits <= 2, "case {case}");
                }
                // A deleted delegate no longer works, but its active task still stops it.
                let deleted = |index: usize| fault == 4 && faulty == format!("c{index}");
                let expected: HashSet<String> = (0..count)
                    .filter(|index| !skipped(*index))
                    .filter(|index| {
                        *index == 0
                            || (stopped[*index] && !(deleted(*index) && !active_tasks[*index]))
                    })
                    .map(|index| format!("c{index}"))
                    .collect();
                assert_eq!(stops.iter().cloned().collect::<HashSet<_>>(), expected);
                assert_eq!(stops.len(), expected.len(), "case {case}");
                assert_eq!(stops.last().map(String::as_str), Some("c0"));
                for (position, id) in stops.iter().enumerate() {
                    let mut above = parents[index_of(id)];
                    while let Some(parent) = above {
                        if let Some(at) = stops.iter().position(|s| *s == format!("c{parent}")) {
                            assert!(at > position, "case {case}: {stops:?}");
                        }
                        above = parents[parent];
                    }
                }
            }
            (fault, stops) => panic!("case {case}: fault {fault} gave {stops:?}"),
        }
    }
}

#[test]
fn invariant_a_cancel_removes_only_the_tasks_queued_runs() {
    let mut draw = Draw::new(0x5EED_2805);
    for case in 0..CASES {
        let mut child = child(&mut draw);
        for (index, run) in child.runs.iter_mut().enumerate() {
            run.insert("userMessageId".into(), json!(format!("m{index}")));
            if draw.below(2) == 0 {
                child.messages.push(record(json!({
                    "id": format!("m{index}"),
                    "senderThreadId": *draw.pick(&["parent", "other"]),
                })));
            }
        }
        let named = format!("r{}", draw.below(8));
        let removed = queued_cancels(&child, "parent", &named);
        for run in &child.runs {
            let id = text(run, "id").unwrap();
            let sent = child.messages.iter().any(|message| {
                message.get("id") == run.get("userMessageId")
                    && text(message, "senderThreadId") == Some("parent")
            });
            let owned = run.contains_key("delegatedTaskId") || id == named || sent;
            let expected = text(run, "status") == Some("queued") && owned;
            assert_eq!(removed.iter().any(|r| r == id), expected, "case {case}");
        }
        // In the runs' order, each once.
        let order: Vec<&str> = child
            .runs
            .iter()
            .filter_map(|run| text(run, "id"))
            .filter(|id| removed.iter().any(|r| r == id))
            .collect();
        assert_eq!(removed, order, "case {case}");
    }
}
