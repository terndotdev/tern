//! Invariants for `turns::rollback`: a repository rewinds to the first snapshot at or after the
//! target and never past a change nothing recorded, every repository a discarded run changed is
//! restored or named, a checkpoint rewinds with its files only from a snapshot, a rollback needs
//! the provider's rollback and its snapshot, the command records the request and queues one
//! effect, a failure shows only for the current request, a rewind goes back to a turn on its own
//! provider thread and hands the provider only the turns it keeps, a finished rewind rolls back
//! every discarded run and stales every later checkpoint, and a native session misses kept turns
//! only once it was replaced while the thread keeps a conversation. A file restore counts every
//! live thread but an idle side chat in its worktree that never worked, and a folder shares the
//! restore only inside or around one it reaches. A refusal names what stands in the way, a
//! rewind that was asked for files restores some or is refused, every folder it writes to is
//! checked, and a failure without a message of its own shows the generic one.

use std::collections::HashSet;
use std::path::PathBuf;

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::plan::Refusal;
use crate::turns::rollback::{
    Accepted, Checkout, Failed, ROLLBACK_FAILED_MESSAGE, Request, Restores, Sharing,
    any_repository_rewinds, capability_refusal, checkouts, checkpoint_refusal, discarded_ordinals,
    ensure_rollback, failed, kept_provider_turns, kept_turns_replaced, overlaps,
    provider_changed_message, provider_turn_target, repository_name, repository_rewind_checkpoint,
    requested, restorable, restores, rewind_repositories, rewinds_natively, rewound,
    rollback_input, rollback_session, rolled_thread, scope_refusal, sharing, stale_in_scope,
    target_turn, truncates_conversation, turn_refusal, turn_unavailable_message, unrestored,
    valid_target,
};

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
const ID: &str = "t1";
/// 2026-12-02T08:00:00.000Z, after the thread was created.
const BASE: i64 = 1_796_198_400_000;
const SNAPSHOTS: &[&str] = &["ready", "error", "missing", "pending"];
const ROLLBACK_KEYS: &[&str] = &[
    "rollbackRequestId",
    "rollbackFailure",
    "rollbackUnrestored",
    "updatedAt",
];

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn ordinal(checkpoint: &Map<String, Value>) -> i64 {
    checkpoint["ordinalWithinScope"].as_i64().unwrap_or(0)
}

fn has_run(checkpoint: &Map<String, Value>) -> bool {
    !checkpoint.get("runId").is_none_or(Value::is_null)
}

/// The thread's payload without what a rollback changes on it.
fn untouched(payload: &Map<String, Value>) -> Map<String, Value> {
    payload
        .iter()
        .filter(|(key, _)| !ROLLBACK_KEYS.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// A thread, maybe deleted, maybe left with an earlier rollback's request and outcome.
fn thread(draw: &mut Draw) -> Thread {
    let mut thread = Thread::decode(STORED).unwrap();
    if draw.below(2) == 0 {
        thread.set("rollbackRequestId", json!(*draw.pick(&["c0", "c1", "c2"])));
    }
    if draw.below(3) == 0 {
        thread.set(
            "rollbackFailure",
            json!({ "requestId": "c0", "message": "earlier" }),
        );
    }
    if draw.below(3) == 0 {
        thread.set(
            "rollbackUnrestored",
            json!({ "requestId": "c0", "repositories": ["web"] }),
        );
    }
    if draw.below(5) == 0 {
        thread.set("deletedAt", json!(iso(BASE)));
    }
    thread
}

/// A scope's checkpoints by ordinal, sparse, each a run's own or a baseline.
fn scope_checkpoints(draw: &mut Draw, scope: &str) -> Vec<Map<String, Value>> {
    let mut checkpoints = Vec::new();
    for ordinal in 0..8_i64 {
        if draw.below(3) == 0 {
            continue;
        }
        let run_id = if draw.below(2) == 0 {
            json!(format!("r{ordinal}"))
        } else {
            Value::Null
        };
        checkpoints.push(map(json!({
            "id": format!("{scope}:{ordinal}"),
            "scopeId": scope,
            "ordinalWithinScope": ordinal,
            "status": *draw.pick(SNAPSHOTS),
            "runId": run_id,
        })));
    }
    checkpoints
}

#[test]
fn invariant_a_repository_rewinds_to_the_first_snapshot_at_or_after_the_target() {
    let mut draw = Draw::new(0x2011_0001);
    for _ in 0..CASES {
        let checkpoints = scope_checkpoints(&mut draw, "s1");
        let target = draw.below(9) as i64;
        let ready_after: Vec<&Map<String, Value>> = checkpoints
            .iter()
            .filter(|checkpoint| {
                text(checkpoint, "status") == Some("ready") && ordinal(checkpoint) >= target
            })
            .collect();
        let first = ready_after
            .iter()
            .map(|checkpoint| ordinal(checkpoint))
            .min();
        match repository_rewind_checkpoint(checkpoints.iter(), target) {
            Some(chosen) => {
                assert_eq!(text(chosen, "status"), Some("ready"), "{checkpoints:?}");
                assert_eq!(Some(ordinal(chosen)), first, "{checkpoints:?}");
                // A later run's own snapshot holds its changes, not the state before them.
                assert!(
                    ordinal(chosen) == target || !has_run(chosen),
                    "{checkpoints:?}"
                );
                // No run in between changed the repository without a snapshot.
                assert!(
                    !checkpoints.iter().any(|checkpoint| {
                        has_run(checkpoint)
                            && matches!(text(checkpoint, "status"), Some("error" | "missing"))
                            && ordinal(checkpoint) > target
                            && ordinal(checkpoint) < ordinal(chosen)
                    }),
                    "{checkpoints:?}"
                );
            }
            None => {
                let Some(first) = first else {
                    continue;
                };
                let chosen = ready_after
                    .iter()
                    .find(|checkpoint| ordinal(checkpoint) == first)
                    .unwrap();
                let later_run = first != target && has_run(chosen);
                let unrecorded = checkpoints.iter().any(|checkpoint| {
                    has_run(checkpoint)
                        && matches!(text(checkpoint, "status"), Some("error" | "missing"))
                        && ordinal(checkpoint) > target
                        && ordinal(checkpoint) < first
                });
                assert!(later_run || unrecorded, "{checkpoints:?} {target}");
            }
        }
    }
}

#[test]
fn invariant_a_rewind_restores_or_names_every_repository_a_discarded_run_changed() {
    let mut draw = Draw::new(0x2011_0002);
    for _ in 0..CASES {
        let scopes: Vec<Map<String, Value>> = (0..draw.below(5))
            .map(|index| {
                let mut scope =
                    json!({ "id": format!("s{index}"), "cwd": format!("/work/repo{index}") });
                if draw.below(2) == 0 {
                    scope["label"] = json!(format!("label{index}"));
                }
                map(scope)
            })
            .collect();
        let recorded: Vec<Map<String, Value>> = scopes
            .iter()
            .flat_map(|scope| scope_checkpoints(&mut draw, text(scope, "id").unwrap()))
            .collect();
        let target = draw.below(9) as i64;
        let rewound = rewind_repositories(&scopes, &recorded, target);
        let of_scope = |scope: &Map<String, Value>| {
            recorded
                .iter()
                .filter(|checkpoint| text(checkpoint, "scopeId") == text(scope, "id"))
                .collect::<Vec<_>>()
        };
        let restored: HashSet<&str> = rewound
            .targets
            .iter()
            .map(|(scope, _)| text(scope, "id").unwrap())
            .collect();
        for (scope, checkpoint) in &rewound.targets {
            assert_eq!(
                text(checkpoint, "scopeId"),
                text(scope, "id"),
                "{recorded:?}"
            );
            assert_eq!(text(checkpoint, "status"), Some("ready"), "{recorded:?}");
            assert!(ordinal(checkpoint) >= target, "{recorded:?}");
        }
        for scope in &rewound.unrestorable {
            assert!(
                !restored.contains(text(scope, "id").unwrap()),
                "{recorded:?}"
            );
        }
        for scope in &scopes {
            let id = text(scope, "id").unwrap();
            let changed_later = of_scope(scope).iter().any(|checkpoint| {
                ordinal(checkpoint) > target
                    && (text(checkpoint, "status") == Some("ready") || has_run(checkpoint))
            });
            let named = rewound
                .unrestorable
                .iter()
                .any(|unrestorable| text(unrestorable, "id") == Some(id));
            // A repository a later run changed goes back or is named; one nothing changed is
            // left out of both.
            assert_eq!(
                named,
                changed_later && !restored.contains(id),
                "{recorded:?} {target}"
            );
        }
        // The command's check sees a restore exactly when the effect finds one.
        assert_eq!(
            any_repository_rewinds(&recorded, target),
            !rewound.targets.is_empty(),
            "{recorded:?} {target}"
        );
        for scope in &rewound.unrestorable {
            let name = repository_name(scope);
            match text(scope, "label") {
                Some(label) => assert_eq!(name, label),
                None => {
                    assert!(!name.contains('/') && text(scope, "cwd").unwrap().ends_with(&name))
                }
            }
        }
    }
}

#[test]
fn invariant_a_checkpoint_rewinds_with_its_files_only_from_a_snapshot() {
    for status in SNAPSHOTS {
        for restore_files in [true, false] {
            for missing_restores in [true, false] {
                let allowed = restorable(status, restore_files, missing_restores);
                if *status == "ready" {
                    assert!(allowed);
                } else if restore_files {
                    // Only a task folder's repositories restore what has no snapshot of its own.
                    assert_eq!(
                        allowed,
                        *status == "missing" && missing_restores,
                        "{status}"
                    );
                } else {
                    assert_eq!(allowed, *status != "pending", "{status}");
                }
            }
        }
    }
    let mut draw = Draw::new(0x2011_0003);
    for _ in 0..CASES {
        let status = *draw.pick(SNAPSHOTS);
        let (restore_files, linked) = (draw.below(2) == 0, draw.below(2) == 0);
        let provider_thread = map(json!({
            "providerSessionId": draw.pick(&[json!("ps1"), Value::Null]).clone(),
        }));
        let scope = map(json!({
            "id": *draw.pick(&["s1", "s2"]),
            "repositoryPath": draw.pick(&[Value::Null, json!("/work/repo")]).clone(),
        }));
        let checkpoint = map(json!({ "scopeId": *draw.pick(&["s1", "s2"]), "status": status }));
        let valid = valid_target(&provider_thread, &checkpoint, &scope, restore_files, linked);
        assert_eq!(
            valid,
            !provider_thread["providerSessionId"].is_null()
                && scope["repositoryPath"].is_null()
                && checkpoint["scopeId"] == scope["id"]
                && restorable(status, restore_files, linked),
            "{provider_thread:?} {scope:?} {checkpoint:?}"
        );
    }
}

#[test]
fn invariant_a_rollback_needs_the_providers_rollback_and_its_snapshot() {
    const VALUES: &[Option<Value>] = &[
        None,
        Some(Value::Bool(true)),
        Some(Value::Bool(false)),
        Some(Value::Null),
    ];
    let mut draw = Draw::new(0x2011_0004);
    for _ in 0..CASES {
        let mut capabilities = json!({ "threads": {}, "checkpointing": {}, "context": {} });
        for (group, key) in [
            ("threads", "canRollbackThread"),
            ("checkpointing", "providerCanRollbackConversation"),
            ("checkpointing", "providerRollbackReturnsSnapshot"),
            ("context", "canConsumeHandoffSummaries"),
        ] {
            if let Some(value) = draw.pick(VALUES) {
                capabilities[group][key] = value.clone();
            }
        }
        let can = |group: &str, key: &str| capabilities[group][key] == true;
        let rolls_back = can("threads", "canRollbackThread")
            && (can("checkpointing", "providerCanRollbackConversation")
                || can("context", "canConsumeHandoffSummaries"));
        match ensure_rollback(&capabilities) {
            None => assert!(
                rolls_back && can("checkpointing", "providerRollbackReturnsSnapshot"),
                "{capabilities}"
            ),
            Some(("rollback", _)) => assert!(!rolls_back, "{capabilities}"),
            Some(("rollback_snapshot", _)) => assert!(
                rolls_back && !can("checkpointing", "providerRollbackReturnsSnapshot"),
                "{capabilities}"
            ),
            Some(other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn invariant_a_requested_rollback_records_the_request_and_queues_one_effect() {
    let mut draw = Draw::new(0x2011_0005);
    for _ in 0..CASES {
        let thread = thread(&mut draw);
        let before = thread.encode().unwrap();
        let command_id = *draw.pick(&["c1", "c2"]);
        let restore_files = *draw.pick(&[None, Some(true), Some(false)]);
        let at = BASE + draw.below(10_000) as i64;
        let plan = requested(
            thread,
            ID,
            command_id,
            "codex".to_owned(),
            restore_files,
            "pt1",
            "s1",
            "cp1",
            at,
        )
        .unwrap();
        let now = iso(at);
        assert_eq!(plan.events.len(), 2);
        for event in &plan.events {
            assert_eq!(event.thread_id, ID);
            assert_eq!(event.occurred_at, now);
        }
        let metadata = &plan.events[0];
        assert_eq!(metadata.kind, "thread.metadata-updated");
        assert_eq!(metadata.payload["rollbackRequestId"], json!(command_id));
        assert_eq!(metadata.payload["rollbackFailure"], Value::Null);
        assert_eq!(metadata.payload["rollbackUnrestored"], Value::Null);
        assert_eq!(metadata.payload["updatedAt"], json!(now));
        assert_eq!(untouched(&metadata.payload), untouched(&before));
        let requested = &plan.events[1];
        assert_eq!(requested.kind, "checkpoint.rollback-requested");
        assert_eq!(
            Value::Object(requested.payload.clone()),
            json!({ "scopeId": "s1", "checkpointId": "cp1", "requestedAt": now })
        );
        assert_eq!(plan.effects.len(), 1);
        let effect = &plan.effects[0];
        assert_eq!(
            effect.id,
            format!("effect:{command_id}:provider-thread.rollback:pt1:cp1")
        );
        assert_eq!(effect.request["type"], "provider-thread.rollback");
        assert_eq!(
            effect.request.get("restoreFiles").and_then(Value::as_bool),
            restore_files
        );
        assert_eq!(effect.request["providerThreadId"], "pt1");
        assert_eq!(effect.request["checkpointId"], "cp1");
        assert_eq!(effect.request["scopeId"], "s1");
    }
}

#[test]
fn invariant_a_rollback_failure_shows_only_for_the_current_request() {
    let mut draw = Draw::new(0x2011_0006);
    for _ in 0..CASES {
        let thread = thread(&mut draw);
        let before = thread.clone();
        let request_id = *draw.pick(&["c1", "c2"]);
        match failed(thread, request_id, "it failed", BASE) {
            Ok(plan) if before.deleted() => {
                assert!(plan.events.is_empty() && plan.effects.is_empty());
            }
            Ok(plan) => {
                assert_eq!(before.text("rollbackRequestId"), Some(request_id));
                assert_eq!(plan.events.len(), 1);
                let event = &plan.events[0];
                assert_eq!(event.kind, "thread.metadata-updated");
                assert_eq!(event.payload["rollbackRequestId"], json!(request_id));
                assert_eq!(
                    event.payload["rollbackFailure"],
                    json!({ "requestId": request_id, "message": "it failed" })
                );
                assert_eq!(event.payload["updatedAt"], json!(iso(BASE)));
                // What the request left unrestored stays.
                assert_eq!(
                    event.payload.get("rollbackUnrestored"),
                    before.encode().unwrap().get("rollbackUnrestored")
                );
            }
            Err(Refusal::Dispatch(_)) => {
                assert!(!before.deleted());
                assert_ne!(before.text("rollbackRequestId"), Some(request_id));
            }
            Err(other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn invariant_a_rewind_goes_back_to_a_turn_on_its_own_provider_thread() {
    let mut draw = Draw::new(0x2011_0007);
    for _ in 0..CASES {
        let turns: Vec<Map<String, Value>> = (0..draw.below(8))
            .map(|index| {
                map(json!({
                    "id": format!("turn{index}"),
                    "providerThreadId": *draw.pick(&["pt1", "pt2"]),
                    "runAttemptId": draw.pick(&[json!("a1"), json!("a2"), Value::Null]).clone(),
                    "ordinal": draw.below(5),
                }))
            })
            .collect();
        let attempt_id = *draw.pick(&[None, Some("a1"), Some("a2")]);
        let attempt_turn_id = *draw.pick(&[None, Some("turn0"), Some("turn3")]);
        let chosen = target_turn(&turns, attempt_id, attempt_turn_id, "pt1");
        let of_attempt: Vec<&Map<String, Value>> = turns
            .iter()
            .filter(|turn| attempt_id.is_some() && text(turn, "runAttemptId") == attempt_id)
            .collect();
        if let Some(turn) = chosen {
            assert_eq!(text(turn, "providerThreadId"), Some("pt1"), "{turns:?}");
            assert!(
                (attempt_id.is_some() && text(turn, "runAttemptId") == attempt_id)
                    || (attempt_turn_id.is_some() && text(turn, "id") == attempt_turn_id),
                "{turns:?}"
            );
        }
        if !of_attempt.is_empty() {
            // The attempt's latest turn wins, and the named turn is no fallback for it.
            let latest = of_attempt
                .iter()
                .filter_map(|turn| turn["ordinal"].as_i64())
                .max();
            assert!(
                chosen.is_none_or(|turn| turn["ordinal"].as_i64() == latest),
                "{turns:?}"
            );
        }
        if let Some(turn) = chosen {
            let message = map(json!({
                "role": "user", "text": "hi", "attachments": [], "id": "m1", "runId": "r1",
            }));
            let with_message = draw.below(2) == 0;
            let target = provider_turn_target("cp1", 3, turn, with_message.then_some(&message));
            assert_eq!(target["type"], "provider_turn");
            assert_eq!(target["appRunOrdinal"], 3);
            assert_eq!(target["providerTurn"], Value::Object(turn.clone()));
            assert_eq!(
                target.get("message"),
                with_message
                    .then(|| json!({ "role": "user", "text": "hi", "attachments": [] }))
                    .as_ref()
            );
        }
        let rolled_back: Vec<String> = ["a1", "a2"]
            .iter()
            .filter(|_| draw.below(2) == 0)
            .map(|id| (*id).to_owned())
            .collect();
        let kept = kept_provider_turns(turns.clone(), "pt1", &rolled_back);
        let expected: Vec<Map<String, Value>> = turns
            .into_iter()
            .filter(|turn| {
                text(turn, "providerThreadId") == Some("pt1")
                    && text(turn, "runAttemptId")
                        .is_none_or(|id| !rolled_back.iter().any(|rolled| rolled == id))
            })
            .collect();
        assert_eq!(kept, expected);
    }
}

#[test]
fn invariant_the_command_refuses_another_scope_and_a_turn_off_its_provider_thread() {
    let mut draw = Draw::new(0x2011_0008);
    for _ in 0..CASES {
        let (target_scope_id, scope_id) = (*draw.pick(&["s1", "s2"]), *draw.pick(&["s1", "s2"]));
        let target_scope = map(json!({
            "repositoryPath": draw.pick(&[Value::Null, json!("/work/repo"), json!(1)]).clone(),
        }));
        let refusal = scope_refusal("cp1", target_scope_id, scope_id, &target_scope);
        assert_eq!(
            refusal.is_none(),
            target_scope_id == scope_id && !target_scope["repositoryPath"].is_string(),
            "{target_scope:?}"
        );
        let turn = map(json!({ "id": "turn1", "providerThreadId": *draw.pick(&["pt1", "pt2"]) }));
        let turn = (draw.below(4) != 0).then_some(&turn);
        assert_eq!(
            turn_refusal("cp1", "pt1", turn).is_none(),
            turn.is_some_and(|turn| text(turn, "providerThreadId") == Some("pt1"))
        );
    }
}

#[test]
fn invariant_a_rewind_asks_the_provider_only_for_runs_a_conversation_it_still_has_holds() {
    let discarded = [map(json!({ "id": "r1" }))];
    for status in ["idle", "active", "not_loaded", "error"] {
        let thread = map(json!({ "id": "pt1", "status": status }));
        assert!(!rewinds_natively(&thread, &[]));
        assert_eq!(rewinds_natively(&thread, &discarded), status != "error");
    }
}

#[test]
fn invariant_a_finished_rewind_rolls_back_every_discarded_run_and_stales_every_later_checkpoint() {
    let mut draw = Draw::new(0x2011_0009);
    for _ in 0..CASES {
        let target_ordinal = draw.below(3) as i64;
        let source = map(json!({
            "id": "pt1", "driver": "codex", "providerInstanceId": "codex", "lastRunOrdinal": 5,
        }));
        let returned = map(json!({ "id": "pt1", "status": "idle", "lastRunOrdinal": 5 }));
        let stale: Vec<Map<String, Value>> = (0..draw.below(4))
            .map(|index| {
                map(json!({
                    "id": format!("cp{index}"),
                    "scopeId": *draw.pick(&["s1", "s2"]),
                    "runId": format!("r{index}"),
                    "nodeId": format!("n{index}"),
                    "status": "ready",
                }))
            })
            .collect();
        let runs: Vec<Map<String, Value>> = (0..draw.below(4))
            .map(|index| {
                map(json!({
                    "id": format!("r{index}"),
                    "ordinal": target_ordinal + 1 + index as i64,
                    "rootNodeId": format!("n{index}"),
                    "providerInstanceId": "codex",
                    "status": *draw.pick(&["completed", "failed", "cancelled", "interrupted"]),
                }))
            })
            .collect();
        let root_nodes: Vec<Map<String, Value>> = runs
            .iter()
            .filter(|_| draw.below(3) != 0)
            .map(|run| map(json!({ "id": run["rootNodeId"], "status": "completed" })))
            .collect();
        let now = iso(BASE);
        let events = rewound(
            ID,
            &source,
            returned.clone(),
            target_ordinal,
            &stale,
            &runs,
            &root_nodes,
            &now,
        );
        assert_eq!(
            events.len(),
            1 + stale.len() + runs.len() + root_nodes.len(),
            "{runs:?}"
        );
        for event in &events {
            assert_eq!(event.thread_id, ID);
            assert_eq!(event.occurred_at, now);
        }
        let provider = &events[0];
        assert_eq!(provider.kind, "provider-thread.updated");
        assert_eq!(provider.driver.as_deref(), Some("codex"));
        assert_eq!(provider.payload["status"], "idle");
        assert_eq!(
            provider.payload["lastRunOrdinal"],
            if target_ordinal == 0 {
                Value::Null
            } else {
                json!(target_ordinal)
            }
        );
        assert_eq!(provider.payload["updatedAt"], json!(now));
        for (event, checkpoint) in events[1..].iter().zip(&stale) {
            assert_eq!(event.kind, "checkpoint.captured");
            assert_eq!(event.payload["status"], "stale");
            assert_eq!(event.run_id.as_deref(), text(checkpoint, "runId"));
            assert_eq!(event.node_id.as_deref(), text(checkpoint, "nodeId"));
            let mut unchanged = event.payload.clone();
            unchanged.insert("status".into(), json!("ready"));
            assert_eq!(&unchanged, checkpoint);
        }
        let mut rest = events[1 + stale.len()..].iter();
        for run in &runs {
            let event = rest.next().unwrap();
            assert_eq!(event.kind, "run.updated");
            assert_eq!(event.run_id.as_deref(), text(run, "id"));
            assert_eq!(event.payload["status"], "rolled_back");
            assert_eq!(event.payload["completedAt"], json!(now));
            assert_eq!(event.payload["ordinal"], run["ordinal"]);
            let root = root_nodes
                .iter()
                .find(|node| node["id"] == run["rootNodeId"]);
            assert_eq!(
                event.node_id.as_deref(),
                root.and_then(|root| text(root, "id"))
            );
            if root.is_some() {
                let node = rest.next().unwrap();
                assert_eq!(node.kind, "node.updated");
                assert_eq!(node.run_id.as_deref(), text(run, "id"));
                assert_eq!(node.payload["status"], "rolled_back");
                assert_eq!(node.payload["completedAt"], json!(now));
            }
        }
        assert!(rest.next().is_none());
        assert_eq!(
            discarded_ordinals(&runs),
            runs.iter()
                .map(|run| run["ordinal"].as_i64().unwrap())
                .collect::<Vec<_>>()
        );
        let scope = map(json!({ "id": "s1" }));
        let scoped = stale_in_scope(&stale, &scope);
        assert_eq!(
            scoped.len(),
            stale
                .iter()
                .filter(|stale| stale["scopeId"] == "s1")
                .count()
        );
        assert!(scoped.iter().all(|stale| stale["scopeId"] == "s1"));
    }
}

#[test]
fn invariant_unrestored_repositories_are_named_for_their_request() {
    let mut draw = Draw::new(0x2011_000A);
    for _ in 0..CASES {
        let thread = thread(&mut draw);
        let before = thread.encode().unwrap();
        let names: Vec<String> = (0..1 + draw.below(3))
            .map(|index| format!("repo{index}"))
            .collect();
        let event = unrestored(thread, ID, "c1", &names, &iso(BASE)).unwrap();
        assert_eq!(event.kind, "thread.metadata-updated");
        assert_eq!(event.thread_id, ID);
        assert_eq!(event.provider_instance_id.as_deref(), Some("codex"));
        assert_eq!(
            event.payload["rollbackUnrestored"],
            json!({ "requestId": "c1", "repositories": names })
        );
        assert_eq!(event.payload["updatedAt"], json!(iso(BASE)));
        assert_eq!(
            event.payload.get("rollbackFailure"),
            before.get("rollbackFailure")
        );
        assert_eq!(
            event.payload.get("rollbackRequestId"),
            before.get("rollbackRequestId")
        );
        assert_eq!(untouched(&event.payload), untouched(&before));
    }
}

#[test]
fn invariant_a_native_session_misses_kept_turns_only_once_replaced_with_a_kept_conversation() {
    let mut draw = Draw::new(0x2011_000B);
    for _ in 0..CASES {
        let accepted: Vec<Accepted> = (0..draw.below(6))
            .map(|index| {
                (
                    map(json!({
                        "id": format!("a{index}"),
                        "providerThreadId": *draw.pick(&["pt1", "pt2"]),
                        "nativeThreadId": draw.pick(&[json!("n1"), json!("n2"), Value::Null]).clone(),
                        "attemptOrdinal": draw.below(3),
                    })),
                    draw.below(5) as i64,
                    (*draw.pick(&["completed", "rolled_back", "failed"])).to_owned(),
                )
            })
            .collect();
        let run_ordinal = draw.below(6) as i64;
        let plain = map(json!({ "id": ID, "forkedFrom": null, "lineage": { "sideChat": false } }));
        let forked = map(json!({
            "id": ID, "forkedFrom": { "type": "run" }, "lineage": { "sideChat": false },
        }));
        let side_chat = map(json!({
            "id": ID, "forkedFrom": { "type": "run" }, "lineage": { "sideChat": true },
        }));
        let missing = kept_turns_replaced(&plain, "pt1", "n1", &accepted, run_ordinal);
        let newest = accepted
            .iter()
            .filter(|(attempt, ..)| attempt["providerThreadId"] == "pt1")
            .max_by_key(|(attempt, ordinal, _)| (*ordinal, attempt["attemptOrdinal"].as_i64()));
        if missing {
            let (attempt, _, status) = newest.expect("an attempt accepted on the provider thread");
            assert!(
                status == "rolled_back"
                    || attempt["nativeThreadId"]
                        .as_str()
                        .is_some_and(|id| id != "n1"),
                "{accepted:?}"
            );
            assert!(
                accepted
                    .iter()
                    .any(|(_, ordinal, status)| *ordinal < run_ordinal && status != "rolled_back"),
                "{accepted:?}"
            );
        }
        if newest.is_none() {
            assert!(!kept_turns_replaced(
                &forked,
                "pt1",
                "n1",
                &accepted,
                run_ordinal
            ));
        }
        // A fork from a run keeps a conversation; a side chat's fork does not count as one.
        assert!(!missing || kept_turns_replaced(&forked, "pt1", "n1", &accepted, run_ordinal));
        assert_eq!(
            kept_turns_replaced(&side_chat, "pt1", "n1", &accepted, run_ordinal),
            missing,
            "{accepted:?}"
        );
    }
}

#[test]
fn invariant_a_restore_counts_every_live_thread_but_an_idle_side_chat_that_never_worked() {
    let mut draw = Draw::new(0x2011_000C);
    for _ in 0..CASES {
        let deleted = draw.below(4) == 0;
        let side_chat = draw.below(2) == 0;
        let running = draw.below(3) == 0;
        let worktree = *draw.pick(&[None, Some("/w/a"), Some("/w/b")]);
        let mut other = map(json!({
            "id": "t2",
            "lineage": { "sideChat": side_chat },
            "worktreePath": worktree,
        }));
        if deleted {
            other.insert("deletedAt".into(), json!("2026-12-02T08:00:00.000Z"));
        } else if draw.below(2) == 0 {
            other.insert("deletedAt".into(), Value::Null);
        }
        if running {
            other.insert("activeRunId".into(), json!("r1"));
        } else if draw.below(2) == 0 {
            other.insert("activeRunId".into(), Value::Null);
        }
        let expected = if deleted {
            Sharing::Ignored
        } else if side_chat && !running && worktree == Some("/w/a") {
            Sharing::IfItWorked
        } else {
            Sharing::Counts
        };
        assert_eq!(sharing(&other, "/w/a"), expected, "{other:?}");
    }
}

#[test]
fn invariant_a_folder_overlaps_a_restore_only_inside_or_around_a_folder_it_reaches() {
    let mut draw = Draw::new(0x2011_000D);
    let path = |draw: &mut Draw| {
        let mut path = PathBuf::from("/w");
        for _ in 0..draw.below(4) {
            path.push(*draw.pick(&["a", "b", "ab"]));
        }
        path
    };
    for _ in 0..CASES {
        let restored: Vec<PathBuf> = (0..draw.below(4)).map(|_| path(&mut draw)).collect();
        let other = path(&mut draw);
        // Whole components only: `/w/ab` is neither inside nor around `/w/a`.
        let within = |inner: &PathBuf, outer: &PathBuf| {
            let inner: Vec<_> = inner.components().collect();
            let outer: Vec<_> = outer.components().collect();
            inner.len() >= outer.len() && inner[..outer.len()] == outer[..]
        };
        assert_eq!(
            overlaps(&restored, &other),
            restored
                .iter()
                .any(|folder| within(&other, folder) || within(folder, &other)),
            "{restored:?} {other:?}"
        );
        for folder in &restored {
            assert!(
                overlaps(std::slice::from_ref(&other), folder)
                    == overlaps(std::slice::from_ref(folder), &other)
            );
        }
        assert!(restored.is_empty() || overlaps(&restored, &restored[0]));
    }
}

#[test]
fn invariant_a_rollback_goes_back_only_on_a_provider_thread_with_a_session() {
    assert_eq!(
        rollback_session(None),
        Err("No active provider thread exists for rollback.".to_owned())
    );
    for session in [json!("s1"), Value::Null, json!(1)] {
        let provider_thread = map(json!({ "id": "pt1", "providerSessionId": session }));
        let expected = if session == "s1" {
            Ok(("pt1", "s1"))
        } else {
            Err("Provider thread pt1 has no provider session.".to_owned())
        };
        assert_eq!(rollback_session(Some(&provider_thread)), expected);
    }
}

#[test]
fn invariant_a_refusal_names_the_capability_or_the_snapshot_in_the_way() {
    let mut draw = Draw::new(0x2011_0050);
    for _ in 0..CASES {
        let flag = |draw: &mut Draw| draw.below(3) > 0;
        let truncates = flag(&mut draw);
        let capabilities = json!({
            "threads": { "canRollbackThread": flag(&mut draw) },
            "checkpointing": {
                "providerCanRollbackConversation": truncates,
                "providerRollbackReturnsSnapshot": flag(&mut draw),
            },
            "context": { "canConsumeHandoffSummaries": flag(&mut draw) },
        });
        assert_eq!(
            capability_refusal(&capabilities, "codex", "c1"),
            ensure_rollback(&capabilities).map(|(capability, detail)| format!(
                "codex cannot satisfy {capability} for command c1: {detail}"
            ))
        );
        assert_eq!(truncates_conversation(Some(&capabilities)), truncates);

        let status = *draw.pick(SNAPSHOTS);
        let (files, repositories) = (flag(&mut draw), flag(&mut draw));
        let checkpoint = map(json!({ "id": "k1", "status": status }));
        let refusal = checkpoint_refusal("k1", &checkpoint, files, repositories);
        if restorable(status, files, repositories) {
            assert_eq!(refusal, None);
        } else {
            assert_eq!(
                refusal,
                Some(format!("Checkpoint k1 is {status} and cannot be restored."))
            );
        }
    }
    // A session that left no record keeps its conversation; one that says nothing of it does not.
    assert!(truncates_conversation(None));
    assert!(!truncates_conversation(Some(&json!({}))));
    assert_eq!(
        provider_changed_message("k1", "t1"),
        "Active provider changed before rollback target k1 could execute on thread t1."
    );
    assert_eq!(
        turn_unavailable_message("k1", "pt1"),
        "Provider turn for rollback target k1 is unavailable on provider thread pt1."
    );
}

#[test]
fn invariant_a_request_restores_files_unless_it_says_not_to() {
    for restore_files in [
        None,
        Some(Value::Null),
        Some(json!(true)),
        Some(json!(false)),
    ] {
        let mut request = json!({
            "providerThreadId": "pt1", "checkpointId": "k1", "scopeId": "scope1",
        });
        if let Some(restore_files) = &restore_files {
            request["restoreFiles"] = restore_files.clone();
        }
        assert_eq!(
            Request::of(&request),
            Request {
                provider_thread_id: "pt1",
                checkpoint_id: "k1",
                scope_id: "scope1",
                restore_files: restore_files != Some(json!(false)),
            }
        );
    }
    let empty = json!({});
    let empty = Request::of(&empty);
    assert_eq!(
        [
            empty.provider_thread_id,
            empty.checkpoint_id,
            empty.scope_id
        ],
        ["", "", ""]
    );
}

#[test]
fn invariant_every_folder_a_restore_writes_to_is_checked_the_worktree_first() {
    let mut draw = Draw::new(0x2011_0051);
    for _ in 0..CASES {
        let repositories: Vec<String> = (0..draw.below(4))
            .map(|index| format!("/task/repo{index}"))
            .collect();
        let linked = draw.below(2) == 0;
        let checked = checkouts("/task", &repositories, linked);
        let paths: Vec<&str> = checked.iter().map(|checkout| checkout.path).collect();
        let expected: Vec<&str> = std::iter::once("/task")
            .chain(repositories.iter().map(String::as_str))
            .collect();
        assert_eq!(paths, expected);
        // Only a linked project's own folder may be without a repository.
        assert_eq!(
            checked[0],
            Checkout {
                path: "/task",
                repository: !linked,
            }
        );
        assert!(checked[1..].iter().all(|checkout| checkout.repository));
    }
}

#[test]
fn invariant_a_rewind_asked_for_files_restores_some_or_is_refused() {
    for status in SNAPSHOTS {
        let checkpoint = map(json!({ "status": status }));
        for task_folder in [false, true] {
            // A conversation rewind restores nothing and is never refused for it.
            assert_eq!(
                restores(false, &checkpoint, task_folder),
                Some(Restores {
                    files: false,
                    repositories: false,
                })
            );
            let files = *status == "ready";
            assert_eq!(
                restores(true, &checkpoint, task_folder),
                (files || task_folder).then_some(Restores {
                    files,
                    repositories: task_folder,
                })
            );
        }
    }
}

#[test]
fn invariant_a_rollback_sends_the_turns_it_keeps_and_takes_the_thread_it_gets_back() {
    let provider_thread = map(json!({ "id": "pt1", "nativeThreadRef": { "nativeId": "n1" } }));
    let target = json!({ "type": "provider_turn", "providerTurnId": "turn1" });
    let turns = [
        map(json!({ "id": "turn1", "ordinal": 1 })),
        map(json!({ "id": "turn2", "ordinal": 2 })),
    ];
    assert_eq!(
        rollback_input(&provider_thread, &target, &turns),
        json!({
            "providerThread": provider_thread,
            "target": target,
            "providerThreadTurns": turns,
        })
    );
    assert_eq!(
        rolled_thread(&json!({ "providerThread": provider_thread, "turns": [] })),
        provider_thread
    );
    assert!(rolled_thread(&json!({ "turns": [] })).is_empty());
}

#[test]
fn invariant_a_failure_shows_the_restores_message_or_the_generic_one() {
    let mut draw = Draw::new(0x2011_0052);
    for _ in 0..CASES {
        let cause = (draw.below(2) == 0).then(|| "index.lock exists".to_owned());
        let message = (draw.below(2) == 0).then(|| "Git is busy.".to_owned());
        let failed = Failed::restore(cause.clone(), message.clone());
        assert_eq!(
            failed.cause,
            cause.as_deref().unwrap_or("the restore failed")
        );
        assert_eq!(
            failed.message,
            message.as_deref().unwrap_or(ROLLBACK_FAILED_MESSAGE)
        );
    }
    // The cause of any other failure is logged, never shown.
    let failed = Failed::from("socket closed".to_owned());
    assert_eq!(failed.cause, "socket closed");
    assert_eq!(failed.message, ROLLBACK_FAILED_MESSAGE);
}
