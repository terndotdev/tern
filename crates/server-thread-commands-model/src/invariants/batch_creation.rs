//! Invariants for `threads::batch_creation`: an entry names the same thread and commands on every
//! retry and no other entry's, only the caller's own active run creates threads, a caller that
//! changed since is refused, only the entry's own receipt is taken for its creation, and a
//! created thread shares its caller's project and checkout and never exceeds its modes.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::{CASES, Draw, limit, within, writable};
use crate::threads::batch_creation::{
    BatchEntry, BatchSelection, answer, caller_limit, check_modes, create, creation_record,
    own_receipt, owning_run, resolved_from,
};

const NOW: &str = "2026-12-02T08:00:00.000Z";
/// Names that join into one another where the parts are not kept apart.
const NAMES: &[&str] = &[
    "a",
    "a:b",
    "b",
    "b:b",
    "a%3Ab",
    "",
    "a:create-thread:b",
    "b:create-thread:b",
];

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn entry(draw: &mut Draw) -> BatchEntry {
    let modes = limit(draw);
    BatchEntry {
        namespace: (*draw.pick(NAMES)).to_owned(),
        request_key: (*draw.pick(NAMES)).to_owned(),
        index: draw.below(3),
        caller: json!({ "id": "t1", "activeRunId": "r2" }),
        caller_provider: "codex".into(),
        title: "New".into(),
        explicit_title: draw.below(2) == 0,
        prompt: (draw.below(2) == 0).then(|| "Go".to_owned()),
        selection: (draw.below(4) != 0).then(|| BatchSelection {
            model: json!({ "instanceId": "claude", "model": "opus" }),
            runtime_mode: modes.runtime_mode,
            interaction_mode: modes.interaction_mode,
        }),
    }
}

#[test]
fn invariant_an_entry_names_the_same_ids_on_a_retry_and_no_other_entrys() {
    let mut ids = HashSet::new();
    let mut draw = Draw::new(0x5EED_4631);
    let sample = entry(&mut draw);
    for namespace in NAMES {
        for request_key in NAMES {
            for index in 0..3 {
                let named = || {
                    let entry = BatchEntry {
                        namespace: (*namespace).to_owned(),
                        request_key: (*request_key).to_owned(),
                        index,
                        prompt: Some("Go".into()),
                        ..sample.clone()
                    };
                    let message = entry.message_input("t1").unwrap();
                    [
                        entry.thread_id(),
                        entry.command("create-thread"),
                        entry.command("dispatch-thread"),
                        message["messageId"].as_str().unwrap().to_owned(),
                    ]
                };
                assert_eq!(named(), named());
                for id in named() {
                    assert!(ids.insert(id.clone()), "{id} names two things");
                }
            }
        }
    }
}

#[test]
fn invariant_only_the_callers_own_active_run_creates_threads() {
    let mut draw = Draw::new(0x5EED_4632);
    let mut owned = 0;
    for _ in 0..CASES {
        let mut parent = writable(&mut draw);
        let archived = draw.below(5) == 0;
        if archived {
            parent.set("archivedAt", json!(NOW));
        }
        let runs: Vec<Map<String, Value>> = (1..=1 + draw.below(3))
            .map(|ordinal| {
                map(json!({
                    "id": format!("r{ordinal}"),
                    "status": draw.pick(&["queued", "running", "waiting", "completed", "cancelled"]),
                    "providerInstanceId": draw.pick(&["codex", "codex", "claude"]),
                    "rootNodeId": draw.pick(&[json!("n"), json!("n"), Value::Null]),
                }))
            })
            .collect();
        let active = runs
            .iter()
            .rfind(|run| run["status"] == "running" || run["status"] == "waiting");
        let expected = active.filter(|run| {
            !archived
                && run["id"] == "r2"
                && run["providerInstanceId"] == "codex"
                && run["rootNodeId"] == "n"
        });
        let found = owning_run(&parent, &runs, &entry(&mut draw));
        assert_eq!(found.as_ref().ok().copied(), expected, "{runs:?}");
        owned += usize::from(expected.is_some());
    }
    assert!(owned > 0, "no run owned a request");
}

#[test]
fn invariant_a_caller_that_changed_since_is_refused_and_its_other_fields_do_not_matter() {
    let mut draw = Draw::new(0x5EED_4633);
    for _ in 0..CASES {
        let parent = writable(&mut draw);
        let mut entry = entry(&mut draw);
        entry.caller = Value::Object(parent.0.clone());
        let resolved = resolved_from(&parent, &entry).ok();
        assert_eq!(resolved, entry.selection.as_ref());
        for field in [
            "modelSelection",
            "runtimeMode",
            "interactionMode",
            "projectId",
            "branch",
            "worktreePath",
        ] {
            let mut changed = parent.clone();
            changed.set(field, json!("another"));
            let refused = resolved_from(&changed, &entry).unwrap_err();
            assert_eq!(refused.code, "invalid_request", "{field}");
        }
        let mut renamed = parent.clone();
        renamed.set("title", json!("another"));
        assert_eq!(resolved_from(&renamed, &entry).ok(), resolved);
    }
}

#[test]
fn invariant_only_the_entrys_own_accepted_creation_is_taken_for_it() {
    for status in ["accepted", "rejected"] {
        for command in ["thread.create", "message.dispatch"] {
            for thread in ["t2", "t3"] {
                assert_eq!(
                    own_receipt(status, command, thread, "t2").is_ok(),
                    (status, command, thread) == ("accepted", "thread.create", "t2")
                );
            }
        }
    }
}

#[test]
fn invariant_a_created_thread_shares_its_callers_checkout_and_never_exceeds_its_modes() {
    let mut draw = Draw::new(0x5EED_4634);
    for _ in 0..CASES {
        let mut parent = writable(&mut draw);
        parent.set("branch", draw.pick(&[Value::Null, json!("feat")]).clone());
        parent.set(
            "worktreePath",
            draw.pick(&[Value::Null, json!("/w")]).clone(),
        );
        if draw.below(2) == 0 {
            parent.set("linkOrigin", json!({ "sessionId": "s1" }));
        }
        let entry = entry(&mut draw);
        let Some(selection) = &entry.selection else {
            continue;
        };
        let modes = (&*selection.runtime_mode, &*selection.interaction_mode);
        let allowed = caller_limit(&parent);
        assert_eq!(
            check_modes(&allowed, modes.0, modes.1).is_ok(),
            within(&allowed, Some(modes.0), Some(modes.1)),
            "{allowed:?} {modes:?}"
        );
        let created = create(&entry, selection, &parent);
        assert_eq!(Some(&*created.project_id), parent.text("projectId"));
        assert_eq!(Some(&created.branch), parent.get("branch"));
        assert_eq!(Some(&created.worktree_path), parent.get("worktreePath"));
        assert_eq!(created.link_origin.as_ref(), parent.get("linkOrigin"));
        assert_eq!((&*created.runtime_mode, &*created.interaction_mode), modes);
        assert_eq!(created.title_renamed.is_some(), entry.explicit_title);
    }
}

#[test]
fn invariant_the_callers_timeline_and_the_answer_name_the_created_thread_and_its_run() {
    let mut draw = Draw::new(0x5EED_4635);
    let run = map(json!({
        "id": "r2", "rootNodeId": "n2", "providerThreadId": "pt", "providerInstanceId": "codex",
    }));
    for _ in 0..CASES {
        let mut target = writable(&mut draw);
        target.set("id", json!("t2"));
        let first = map(json!({ "id": "r9", "status": "queued" }));
        let first = (draw.below(2) == 0).then_some(&first);
        let turn = map(json!({ "id": "turn" }));
        let turn = (draw.below(2) == 0).then_some(&turn);
        let event = creation_record("i1", &run, turn, "t1", &target, first, NOW);
        let said = answer("t2", &target, first);
        let run_id = first.map_or(Value::Null, |_| json!("r9"));
        assert_eq!(
            (&*event.thread_id, event.run_id.as_deref()),
            ("t1", Some("r2"))
        );
        assert_eq!(event.payload["threadId"], "t1");
        assert_eq!(event.payload["targetThreadId"], "t2");
        assert_eq!(event.payload["targetRunId"], run_id);
        assert_eq!(event.payload["providerTurnId"].is_null(), turn.is_none());
        assert_eq!((&said["threadId"], &said["runId"]), (&json!("t2"), &run_id));
        assert_eq!(
            said["status"],
            if first.is_some() { "queued" } else { "idle" }
        );
    }
}
