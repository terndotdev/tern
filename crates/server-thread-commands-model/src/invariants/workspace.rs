//! Invariants for `threads::workspace`: a preparation records a workspace only on the thread it
//! expects and changes only its branch, worktree and time, its progress and failure change only
//! the preparing run's records, the project's setup script runs for an agent only in Full access
//! and fails the preparation only when it finished with another exit code than 0, and a task
//! folder is recorded only on an undecided thread still bound to its project while its run waits.

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::launch::Failure;
use crate::threads::plan::Refusal;
use crate::threads::workspace::{
    ErrorItem, Expected, Preparing, TaskFolderReads, asked_by_agent, asker, failed, failure_detail,
    may_run_project_commands, metadata_update, progress, resumes_task_folder, setup_failure,
    task_folder_refusal,
};
use crate::turns::intake::{INTERACTION_MODES, RUNTIME_MODES};

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
/// 2026-12-02T08:00:00.000Z, after the thread was created.
const BASE: i64 = 1_796_198_400_000;
const BRANCHES: &[Option<&str>] = &[None, Some("main"), Some("tern/0a1b2c3d"), Some("fix/build")];
const PATHS: &[Option<&str>] = &[None, Some("/w/t1"), Some("/w/t2")];

fn thread(draw: &mut Draw) -> Thread {
    let mut thread = Thread::decode(STORED).expect("the stored thread decodes");
    let text = |value: Option<&str>| value.map_or(Value::Null, |value| json!(value));
    thread.set("branch", text(*draw.pick(BRANCHES)));
    thread.set("worktreePath", text(*draw.pick(PATHS)));
    thread.set("projectId", json!(*draw.pick(&["p1", "p2"])));
    if draw.below(4) == 0 {
        thread.set("deletedAt", json!("2026-12-02T07:59:00.000Z"));
    }
    if draw.below(4) == 0 {
        thread.set("archivedAt", json!("2026-12-02T07:58:00.000Z"));
    }
    if draw.below(4) == 0 {
        thread.set("settledOverride", json!(*draw.pick(&["settled", "active"])));
    }
    thread
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[test]
fn invariant_a_workspace_is_recorded_only_on_the_thread_it_expects() {
    let mut draw = Draw::new(0x3070_0001);
    for _ in 0..CASES {
        let stored = match draw.below(8) {
            0 => None,
            1 => Some(Err(Unreadable)),
            _ => Some(Ok(thread(&mut draw))),
        };
        let expected = Expected {
            branch: (draw.below(2) == 0).then(|| *draw.pick(BRANCHES)),
            worktree_path: (draw.below(2) == 0).then(|| *draw.pick(PATHS)),
        };
        let branch = *draw.pick(BRANCHES);
        let path = *draw.pick(PATHS);
        let now = BASE + draw.below(1_000_000) as i64;
        let decided = metadata_update(stored.clone(), "t1", branch, path, &expected, now);
        let thread = match (stored, decided) {
            (None, decided) => {
                assert!(matches!(decided, Err(Refusal::Missing)));
                continue;
            }
            (Some(Err(_)), decided) => {
                assert!(matches!(decided, Err(Refusal::NotApplied(_))));
                continue;
            }
            (Some(Ok(thread)), decided) => (thread, decided),
        };
        let (thread, decided) = thread;
        let worktree_moved = expected
            .worktree_path
            .is_some_and(|path| path != thread.text("worktreePath"));
        let branch_moved = expected
            .branch
            .is_some_and(|branch| branch != thread.text("branch"));
        match decided {
            Err(Refusal::Dispatch(message)) => {
                if thread.deleted() {
                    assert_eq!(message, "Thread t1 is deleted.");
                } else if worktree_moved {
                    assert!(message.contains("worktree changed"), "{message}");
                } else {
                    assert!(
                        branch_moved && message.contains("branch changed"),
                        "{message}"
                    );
                }
            }
            Err(refusal) => panic!("{refusal:?}"),
            Ok(plan) => {
                assert!(!thread.deleted() && !worktree_moved && !branch_moved);
                let [event] = &plan.events[..] else {
                    panic!("one event: {:?}", plan.events);
                };
                assert_eq!(event.kind, "thread.metadata-updated");
                let mut expected = thread.clone();
                let text = |value: Option<&str>| value.map_or(Value::Null, |value| json!(value));
                expected.set("branch", text(branch));
                expected.set("worktreePath", text(path));
                expected.set("updatedAt", json!(iso(now)));
                assert_eq!(Some(&event.payload), expected.encode().ok().as_ref());
                assert_eq!(event.occurred_at, iso(now));
            }
        }
    }
}

fn preparing(draw: &mut Draw) -> Preparing {
    Preparing {
        run: map(json!({
            "id": "r1",
            "status": "preparing",
            "providerInstanceId": *draw.pick(&["codex", "claude"]),
        })),
        attempt: map(json!({ "id": "a1", "status": "running" })),
        node: map(json!({ "id": "n1", "status": "running" })),
        provider_thread: map(json!({ "id": "pt1", "driver": "codex" })),
        item: map(json!({ "id": "i1", "status": "inProgress", "title": "Preparing workspace" })),
    }
}

#[test]
fn invariant_a_preparations_progress_and_failure_change_only_its_runs_records() {
    let mut draw = Draw::new(0x3070_0002);
    for _ in 0..CASES {
        let state = preparing(&mut draw);
        let now = BASE + draw.below(1_000_000) as i64;
        let worktree = draw.below(2) == 0;
        let plan = progress(&state, "t1", worktree, now);
        let [event] = &plan.events[..] else {
            panic!("one event: {:?}", plan.events);
        };
        assert_eq!(event.kind, "turn-item.updated");
        let mut item = state.item.clone();
        item.insert(
            "title".into(),
            json!(if worktree {
                "Preparing worktree"
            } else {
                "Starting setup script"
            }),
        );
        item.insert("updatedAt".into(), json!(iso(now)));
        assert_eq!(event.payload, item);

        let ordinal = draw.below(50) as i64 + 1;
        let failure = json!({ "class": "validation_error", "message": "boom" });
        let plan = failed(
            &state,
            "t1",
            "r1",
            "boom",
            ErrorItem {
                id: "e1",
                ordinal,
                failure: failure.clone(),
            },
            now,
        );
        let kinds: Vec<_> = plan.events.iter().map(|event| event.kind).collect();
        assert_eq!(
            kinds,
            [
                "run-attempt.updated",
                "node.updated",
                "turn-item.updated",
                "turn-item.updated",
                "run.updated"
            ]
        );
        for event in plan.events.iter().chain(std::slice::from_ref(event)) {
            assert_eq!(event.thread_id, "t1");
            assert_eq!(event.run_id.as_deref(), Some("r1"));
            assert_eq!(event.node_id.as_deref(), Some("n1"));
            assert_eq!(
                event.provider_instance_id.as_deref(),
                state.run["providerInstanceId"].as_str()
            );
        }
        let [attempt, node, item, error, run] = &plan.events[..] else {
            panic!("five events");
        };
        for (event, before) in [(attempt, &state.attempt), (node, &state.node)] {
            let mut expected = before.clone();
            expected.insert("status".into(), json!("failed"));
            expected.insert("completedAt".into(), json!(iso(now)));
            assert_eq!(event.payload, expected);
        }
        assert_eq!(item.payload["status"], "failed");
        assert_eq!(item.payload["output"], "boom");
        assert_eq!(item.payload["exitCode"], 1);
        assert_eq!(error.payload["id"], "e1");
        assert_eq!(error.payload["ordinal"], ordinal);
        assert_eq!(error.payload["type"], "error");
        assert_eq!(error.payload["failure"], failure);
        assert_eq!(error.payload["providerThreadId"], "pt1");
        assert_eq!(run.payload["status"], "failed");
        assert_eq!(run.payload["failure"], failure);
    }
}

#[test]
fn invariant_a_failed_step_names_its_step_and_why() {
    let causes = [
        (
            json!("Project no longer exists."),
            "Project no longer exists.",
        ),
        (json!({ "message": "no such ref" }), "no such ref"),
        (json!({ "code": 1 }), r#"{"code":1}"#),
    ];
    for (cause, why) in causes {
        for operation in ["provision-worktree", "resolve-project", "run-setup-script"] {
            let detail = failure_detail(&Failure::new(operation, cause.clone()));
            assert_eq!(
                detail,
                format!(
                    "Workspace preparation failed during {}: {why}",
                    operation.replace('-', " ")
                )
            );
        }
    }
}

#[test]
fn invariant_the_projects_setup_script_runs_for_an_agent_only_in_full_access() {
    let mut draw = Draw::new(0x3070_0003);
    for _ in 0..CASES {
        let modes = (draw.below(6) != 0).then(|| {
            (
                (draw.below(6) != 0).then(|| *draw.pick(RUNTIME_MODES)),
                (draw.below(6) != 0).then(|| *draw.pick(INTERACTION_MODES)),
            )
        });
        assert_eq!(
            may_run_project_commands(modes),
            modes == Some((Some("full-access"), Some("default"))),
            "{modes:?}"
        );

        let creator = *draw.pick(&["user", "agent", "system"]);
        let sender = *draw.pick(&[None, Some("parent")]);
        let message = (draw.below(3) != 0).then_some((creator, sender));
        let created_by = *draw.pick(&["user", "agent"]);
        let asked = asked_by_agent(message, created_by);
        match message {
            Some((creator, sender)) => assert_eq!(
                asked,
                (creator == "agent").then(|| sender.map(str::to_owned))
            ),
            None => assert_eq!(asked, (created_by == "agent").then_some(None)),
        }
        let asked_from = asked.flatten();
        assert_eq!(
            asker(asked_from.as_deref(), "t1"),
            asked_from.as_deref().unwrap_or("t1")
        );
    }
}

#[test]
fn invariant_only_a_finished_setup_script_with_another_exit_code_fails_the_preparation() {
    let mut draw = Draw::new(0x3070_0004);
    for _ in 0..CASES {
        let mut ran = Map::new();
        let status = *draw.pick(&["started", "no-script", "already-running"]);
        ran.insert("status".into(), json!(status));
        let asynchronous = *draw.pick(&[None, Some(true), Some(false)]);
        if let Some(asynchronous) = asynchronous {
            ran.insert("async".into(), json!(asynchronous));
        }
        let code = draw
            .pick(&[
                None,
                Some(json!(0)),
                Some(json!(1)),
                Some(json!(127)),
                Some(Value::Null),
            ])
            .clone();
        if let Some(code) = &code {
            ran.insert("exitCode".into(), code.clone());
        }
        let ran = Value::Object(ran);
        let fails = status == "started"
            && asynchronous != Some(true)
            && code.as_ref().is_some_and(|code| *code != json!(0));
        let failure = setup_failure(&ran);
        assert_eq!(failure.is_some(), fails, "{ran}");
        if let (Some(failure), Some(code)) = (failure, code) {
            assert_eq!(failure.operation, "run-setup-script");
            let named = code
                .as_i64()
                .map_or_else(|| "no exit code".to_owned(), |code| code.to_string());
            assert_eq!(
                failure.cause,
                json!(format!("Setup script exited with {named}."))
            );
        }
    }
}

#[test]
fn invariant_a_task_folder_is_recorded_only_on_an_undecided_bound_thread_whose_run_waits() {
    let mut draw = Draw::new(0x3070_0005);
    for _ in 0..CASES {
        let thread = (draw.below(6) != 0).then(|| thread(&mut draw));
        let reads = TaskFolderReads {
            decided: draw.below(4) == 0,
            thread: thread.as_ref(),
            project_root: *draw.pick(&[None, Some("/p"), Some("/p"), Some("/q")]),
            run: *draw.pick(&[None, Some(("r1", true)), Some(("r1", false))]),
        };
        let bound = thread.as_ref().is_some_and(|thread| {
            thread.text("projectId") == Some("p1")
                && thread.get("archivedAt").is_none_or(Value::is_null)
                && thread.text("settledOverride") != Some("settled")
        }) && reads.project_root == Some("/p");
        let waits = reads.run.is_none_or(|(_, waits)| waits);
        let refusal = task_folder_refusal(&reads, "p1", "/p");
        assert_eq!(
            refusal.is_none(),
            !reads.decided && bound && waits,
            "{refusal:?}"
        );
        if reads.decided {
            assert_eq!(
                refusal.as_deref(),
                Some("The launch workspace was already decided.")
            );
        }

        let path = *draw.pick(&["/w/t1", "/w/t2"]);
        let task = json!({
            "projectId": *draw.pick(&["p1", "p2"]),
            "projectPath": *draw.pick(&["/w/t1", "/w/t2"]),
        });
        assert_eq!(
            resumes_task_folder(&task, "p1", path),
            task["projectId"] == "p1" && task["projectPath"] == path
        );
    }
}
