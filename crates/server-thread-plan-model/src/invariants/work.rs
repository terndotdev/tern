//! Invariants for `threads::work`: detaching sessions ends only the background work that runs on
//! them or on no recorded session, and a settle looks for awaited background work only after the
//! latest run ended or waits, where any of it but an unawaited command holds, each piece once.

use std::collections::HashSet;

use serde_json::{Value, json};

use super::{CASES, Draw};
use crate::threads::work::{Awaited, Run, ends_background, may_await_background_work};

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

fn runs(draw: &mut Draw) -> Vec<Run> {
    (0..draw.below(5))
        .map(|n| Run {
            id: format!("r{n}"),
            ordinal: n as i64 + 1,
            status: (*draw.pick(RUN_STATUSES)).to_owned(),
            user_message_id: None,
            delegated_completion: false,
        })
        .collect()
}

#[test]
fn invariant_detaching_sessions_ends_background_work_only_on_them_or_on_no_recorded_session() {
    let mut draw = Draw::new(0x3011_0001);
    let ids = ["s1", "s2", "s3"];
    for case in 0..CASES {
        let running: Vec<Option<&str>> = (0..draw.below(4))
            .map(|_| (draw.below(4) != 0).then(|| *draw.pick(&ids)))
            .collect();
        let sessions: Vec<&str> = ids.iter().copied().filter(|_| draw.below(2) == 0).collect();
        let ends = ends_background(running.iter().copied(), &sessions);
        let on_them = running
            .iter()
            .any(|session| session.is_none_or(|session| sessions.contains(&session)));
        assert_eq!(ends, !sessions.is_empty() && on_them, "case {case}");
    }
}

#[test]
fn invariant_a_settle_looks_for_background_work_only_after_the_latest_run_ended_or_waits() {
    let mut draw = Draw::new(0x3011_0002);
    for case in 0..CASES {
        let runs = runs(&mut draw);
        let under_way = runs
            .iter()
            .any(|run| matches!(run.status.as_str(), "preparing" | "starting" | "running"));
        let latest = runs.iter().rev().find(|run| run.status != "queued");
        let expected = !under_way
            && latest.is_some_and(|run| {
                matches!(
                    run.status.as_str(),
                    "cancelled" | "completed" | "failed" | "interrupted" | "waiting"
                )
            });
        assert_eq!(may_await_background_work(&runs), expected, "case {case}");
    }
}

#[test]
fn invariant_background_work_holds_unless_an_unawaited_command_a_delegated_task_or_seen_before() {
    let mut draw = Draw::new(0x3011_0003);
    let task_kinds = [
        Value::Null,
        json!("command"),
        json!("monitor"),
        json!("subagent"),
        json!("other"),
    ];
    let item_kinds = ["command_execution", "dynamic_tool", "subagent"];
    for case in 0..CASES {
        let runs = runs(&mut draw);
        let tasks: Vec<Value> = (0..draw.below(4))
            .map(|_| {
                json!({
                    "taskId": *draw.pick(&["", "a", "b", "c"]),
                    "kind": draw.pick(&task_kinds).clone(),
                    "awaited": draw.below(3) == 0,
                })
            })
            .collect();
        let threads = vec![json!({ "pendingBackgroundTasks": tasks })];
        let items: Vec<Value> = (0..draw.below(4))
            .map(|_| {
                json!({
                    "type": *draw.pick(&item_kinds),
                    "id": *draw.pick(&["a", "b", "i1", "i2"]),
                    "nativeItemRef": { "nativeId": *draw.pick(&["", "c", "n1"]) },
                    "origin": *draw.pick(&["app_owned", "native"]),
                    "input": { "persistent": draw.below(3) == 0 },
                    "runId": format!("r{}", draw.below(5)),
                })
            })
            .collect();

        let mut listed = HashSet::new();
        let mut tasks_hold = false;
        for task in &tasks {
            let id = task["taskId"].as_str().unwrap_or_default();
            if id.is_empty() || !listed.insert(id.to_owned()) {
                continue;
            }
            let command = matches!(task["kind"].as_str(), Some("command" | "monitor"));
            if task["awaited"] == true || !command {
                tasks_hold = true;
                break;
            }
        }
        let mut awaited = Awaited::default();
        assert_eq!(awaited.tasks_hold(&threads), tasks_hold, "case {case}");
        if tasks_hold {
            continue;
        }
        let mut items_hold = false;
        for item in &items {
            let kind = item["type"].as_str().unwrap_or_default();
            let rolled_back = runs
                .iter()
                .any(|run| run.status == "rolled_back" && item["runId"] == run.id.as_str());
            if (kind == "subagent" && item["origin"] == "app_owned")
                || (kind == "dynamic_tool" && item["input"]["persistent"] == true)
                || rolled_back
            {
                continue;
            }
            let native = item["nativeItemRef"]["nativeId"]
                .as_str()
                .unwrap_or_default();
            let id = if native.is_empty() {
                item["id"].as_str().unwrap_or_default()
            } else {
                native
            };
            if !listed.insert(id.to_owned()) {
                continue;
            }
            if kind != "command_execution" {
                items_hold = true;
                break;
            }
        }
        assert_eq!(awaited.items_hold(&items, &runs), items_hold, "case {case}");
        // A command never holds from an item, awaited or not.
        if items.iter().all(|item| item["type"] == "command_execution") {
            assert!(!items_hold, "case {case}");
        }
    }
}
