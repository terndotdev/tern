//! The scheduled tasks' tests that open `Own`, so they run beside it rather than in
//! `tern-server-scheduled`.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::own::{Own, identity};
use tern_server_scheduled::workflows::engine::{Template, Templates};
use tern_server_scheduled::workflows::plan::{
    Ask, Choice, End, Ending, Plan, PlanStep, Source, Target, Transition,
};
use tern_server_scheduled::workflows::triggers::Configuration;
use tern_server_scheduled::*;
use tern_server_wire::Answer;

struct Fixture {
    _dir: tempfile::TempDir,
    own: Arc<Own>,
}

async fn fixture() -> Fixture {
    fixture_with(Templates::builtin()).await
}

async fn fixture_with(templates: Templates) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base");
    let folder = dir.path().join("main");
    std::fs::create_dir_all(&folder).unwrap();
    let tools = identity::Tools::system();
    let own = Own::open_with_workflows(&base, &base, tools, templates).unwrap();
    let created = own
        .projects
        .mutate(&json!({
            "type": "project.create", "commandId": "c-p", "projectId": "p",
            "title": "Main", "workspaceRoot": folder,
        }))
        .await;
    assert!(created.is_ok(), "{created:?}");
    for (thread, archived) in [("t-bound", false), ("t-archived", true)] {
        let answer = own
            .threads
            .dispatch(&json!({
                "type": "thread.create", "commandId": format!("c-{thread}"), "threadId": thread,
                "projectId": "p", "title": "Bound", "createdBy": "user", "creationSource": "web",
                "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
                "runtimeMode": "full-access", "interactionMode": "default",
                "branch": null, "worktreePath": null,
            }))
            .await;
        assert!(matches!(answer, Answer::Exit(Ok(_))), "{answer:?}");
        if archived {
            let answer = own
                .threads
                .dispatch(&json!({
                    "type": "thread.archive", "commandId": format!("c-archive-{thread}"),
                    "threadId": thread,
                }))
                .await;
            assert!(matches!(answer, Answer::Exit(Ok(_))), "{answer:?}");
        }
    }
    Fixture { _dir: dir, own }
}

fn task_input(fields: Value) -> Value {
    let mut input = json!({
        "commandId": "c-task",
        "title": " Daily summary ",
        "prompt": "Summarize the day",
        "enabled": true,
        "schedule": { "type": "interval", "everyMs": 3_600_000 },
        "projectId": "p",
        "workspaceStrategy": { "type": "root" },
        "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
    });
    for (key, value) in fields.as_object().unwrap() {
        input[key] = value.clone();
    }
    input
}

async fn save(own: &Own, fields: Value) -> Result<Value, Value> {
    match own.scheduled_tasks.upsert(&task_input(fields)).await {
        Answer::Exit(Ok(answer)) => Ok(answer["task"].clone()),
        Answer::Exit(Err(error)) => Err(error),
        Answer::Defect(defect) => panic!("{defect}"),
    }
}

fn query(own: &Own, sql: &str) -> Value {
    own.db
        .read(|transaction| {
            transaction.query_row(sql, [], |row| {
                Ok(match row.get_ref(0)? {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    rusqlite::types::ValueRef::Integer(value) => json!(value),
                    rusqlite::types::ValueRef::Text(text) => {
                        json!(String::from_utf8_lossy(text))
                    }
                    other => json!(format!("{other:?}")),
                })
            })
        })
        .unwrap()
}

#[tokio::test]
async fn an_edit_keeps_the_next_run_unless_its_schedule_or_switch_changes() {
    let Fixture { own, .. } = fixture().await;
    let created = save(&own, json!({})).await.unwrap();
    assert_eq!(created["id"], "scheduled-task:c-task");
    assert_eq!(created["title"], "Daily summary");
    assert_eq!(created["threadMode"], "new_thread");
    let next = created["nextRunAt"].clone();
    assert!(next.is_string());

    tokio::time::sleep(Duration::from_millis(5)).await;
    let renamed = save(&own, json!({ "title": "Renamed", "requireExisting": true }))
        .await
        .unwrap();
    assert_eq!(renamed["nextRunAt"], next, "a new title leaves the due run");
    assert_eq!(renamed["createdAt"], created["createdAt"]);

    let rescheduled = save(
        &own,
        json!({ "schedule": { "type": "interval", "everyMs": 7_200_000 } }),
    )
    .await
    .unwrap();
    assert_ne!(rescheduled["nextRunAt"], next);

    let paused = save(&own, json!({ "enabled": false })).await.unwrap();
    assert_eq!(paused["nextRunAt"], Value::Null);

    let gone = save(
        &own,
        json!({ "id": "scheduled-task:gone", "requireExisting": true }),
    )
    .await;
    assert_eq!(gone.unwrap_err()["message"], "Schedule task not found.");
}

#[tokio::test]
async fn a_one_time_run_must_be_ahead_and_webhook_tasks_are_refused() {
    let Fixture { own, .. } = fixture().await;
    let past = save(
        &own,
        json!({ "schedule": { "type": "once", "runAt": "2020-01-01T00:00:00Z" } }),
    )
    .await;
    assert_eq!(
        past.unwrap_err()["message"],
        "The run time has passed. Pick a time in the future."
    );
    // Off, it can be saved, and stays without a next run.
    let off = save(
        &own,
        json!({ "enabled": false, "schedule": { "type": "once", "runAt": "2020-01-01T00:00:00Z" } }),
    )
    .await
    .unwrap();
    assert_eq!(off["nextRunAt"], Value::Null);

    let webhook = save(
        &own,
        json!({ "commandId": "c-hook", "schedule": { "type": "webhook" } }),
    )
    .await;
    assert_eq!(webhook.unwrap_err()["message"], WEBHOOK_REFUSAL);
    assert_eq!(
        query(
            &own,
            "SELECT COUNT(*) FROM scheduled_tasks WHERE task_id = 'scheduled-task:c-hook'"
        ),
        json!(0)
    );
}

#[tokio::test]
async fn a_webhook_task_from_t3_code_is_listed_but_never_turned_on() {
    let Fixture { own, .. } = fixture().await;
    own.db
        .write(|transaction| {
            transaction.execute(
                "INSERT INTO scheduled_tasks (task_id, title, prompt, enabled, schedule_json, \
                 project_id, thread_id, workspace_strategy_json, model_selection_json, \
                 runtime_mode, interaction_mode, created_by, creation_source, created_at, \
                 updated_at, next_run_at, last_run_at, last_run_status, last_run_error, \
                 run_count, webhook_token, webhook_secret, thread_mode) VALUES ('hook', 'Hook', \
                 'On push', 0, '{\"type\":\"webhook\",\"signature\":null}', 'p', NULL, \
                 '{\"type\":\"root\"}', '{\"instanceId\":\"codex\",\"model\":\"gpt-5.5\"}', \
                 'full-access', 'default', 'user', 'web', '2026-12-01T00:00:00.000Z', \
                 '2026-12-01T00:00:00.000Z', NULL, NULL, 'never', NULL, 0, 'secret-token', \
                 NULL, 'new_thread')",
                [],
            )
        })
        .unwrap();
    let list = own.scheduled_tasks.list().unwrap();
    assert_eq!(
        list["tasks"][0]["webhook"],
        json!({ "path": "/api/hooks/hook/secret-token", "url": null, "hasSecret": false })
    );
    let answer = own
        .scheduled_tasks
        .set_enabled(&json!({ "id": "hook", "enabled": true }))
        .await;
    let Answer::Exit(Err(error)) = answer else {
        panic!("{answer:?}")
    };
    assert_eq!(error["message"], WEBHOOK_REFUSAL);
    let answer = own.scheduled_tasks.run_now(&json!({ "id": "hook" })).await;
    let Answer::Exit(Err(error)) = answer else {
        panic!("{answer:?}")
    };
    assert_eq!(
        error["message"],
        "Webhook tasks run when their URL receives a request."
    );
}

#[tokio::test]
async fn a_task_binds_only_a_live_thread_of_its_project() {
    let Fixture { own, .. } = fixture().await;
    let missing = save(&own, json!({ "threadId": "t-missing" })).await;
    assert_eq!(
        missing.unwrap_err()["message"],
        "That thread no longer exists."
    );
    let archived = save(&own, json!({ "threadId": "t-archived" })).await;
    assert_eq!(
        archived.unwrap_err()["message"],
        "That thread is archived. Unarchive it or pick another destination."
    );
    // A thread given to a task that had no mode continues it.
    let bound = save(&own, json!({ "threadId": "t-bound" })).await.unwrap();
    assert_eq!(bound["threadId"], "t-bound");
    assert_eq!(bound["threadMode"], "continue");
    // An edit that sends no thread keeps the one bound.
    let kept = save(&own, json!({ "title": "Edited" })).await.unwrap();
    assert_eq!(kept["threadId"], "t-bound");
    let unbound = save(&own, json!({ "unbindThread": true })).await.unwrap();
    assert_eq!(unbound["threadId"], Value::Null);
    // A new-thread task forgets its thread.
    let fresh = save(
        &own,
        json!({ "threadId": "t-bound", "threadMode": "new_thread" }),
    )
    .await
    .unwrap();
    assert_eq!(fresh["threadId"], Value::Null);
}

#[tokio::test]
async fn a_restart_records_runs_it_cut_as_interrupted() {
    let Fixture { own, .. } = fixture().await;
    save(&own, json!({})).await.unwrap();
    own.db
        .write(|transaction| {
            transaction.execute(
                "UPDATE scheduled_tasks SET last_run_status = 'running', \
                 last_run_at = '2026-12-01T00:00:00.000Z'",
                [],
            )
        })
        .unwrap();
    own.scheduled_tasks.recover_interrupted();
    let list = own.scheduled_tasks.list().unwrap();
    let task = &list["tasks"][0];
    assert_eq!(task["lastRunStatus"], "failed");
    assert_eq!(task["lastRunError"], INTERRUPTED_ERROR);
    assert_eq!(task["runCount"], 1);
    assert!(task["nextRunAt"].is_string());
}

#[tokio::test]
async fn a_late_fixed_time_run_is_skipped_and_said_to_be_missed() {
    let Fixture { own, .. } = fixture().await;
    save(
        &own,
        json!({ "schedule": { "type": "fixed_time", "timeOfDay": "09:30" } }),
    )
    .await
    .unwrap();
    own.db
        .write(|transaction| {
            transaction.execute(
                "UPDATE scheduled_tasks SET next_run_at = '2026-12-01T00:30:00.000Z'",
                [],
            )
        })
        .unwrap();
    own.scheduled_tasks.run_due().await;
    let list = own.scheduled_tasks.list().unwrap();
    let task = &list["tasks"][0];
    assert_eq!(task["lastRunStatus"], "failed");
    assert_eq!(task["lastRunError"], MISSED_RUN_ERROR);
    assert_eq!(task["runCount"], 0);
    assert_ne!(task["nextRunAt"], "2026-12-01T00:30:00.000Z");
}

#[tokio::test]
async fn a_run_own_mode_refuses_records_why_and_moves_on() {
    let Fixture { own, .. } = fixture().await;
    let saved = save(&own, json!({ "threadMode": "continue" }))
        .await
        .unwrap();
    // Without a provider bridge own mode runs no turn, so the launch is refused.
    let ran = own
        .scheduled_tasks
        .run_now_task("scheduled-task:c-task")
        .await
        .unwrap();
    assert_eq!(ran.thread_id, None);
    assert_eq!(ran.task.last_run_status, "failed");
    assert!(
        ran.task
            .last_run_error
            .as_deref()
            .is_some_and(|error| error.starts_with("tern-server does not apply")),
        "{:?}",
        ran.task.last_run_error
    );
    assert_eq!(ran.task.run_count, 1);
    assert!(ran.task.next_run_at.is_some());
    assert_ne!(
        ran.task.next_run_at,
        saved["nextRunAt"].as_str().map(str::to_owned)
    );
    // Nothing was bound, and no thread was made.
    assert_eq!(
        query(&own, "SELECT thread_id FROM scheduled_tasks"),
        Value::Null
    );
    assert_eq!(
        query(
            &own,
            "SELECT COUNT(*) FROM orchestration_v2_projection_threads"
        ),
        json!(2)
    );
}

/// Turns workflows on or off in the settings, as a person does.
fn set_workflows(own: &Own, on: bool) {
    let path = own.settings.path().to_owned();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, json!({ "workflowsEnabled": on }).to_string()).unwrap();
    own.settings.reload();
}

/// Waits until the workflow runner is on or off.
async fn workflows_turn(own: &Own, on: bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while own.workflows.enabled() != on {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the workflow runner did not turn {}",
            if on { "on" } else { "off" }
        )
    });
}

#[tokio::test]
async fn the_workflow_runner_starts_beside_the_tasks_and_follows_its_setting() {
    let fixture = fixture().await;
    let own = &fixture.own;
    own.run_scheduled_tasks();
    // Off until a client turns it on, as upstream's `workflowsEnabled` is.
    assert!(!own.workflows.enabled());
    for on in [true, false] {
        let patch = json!({ "patch": { "workflowsEnabled": on } });
        let settings = own.settings.update(&patch).await.unwrap();
        assert_eq!(settings["workflowsEnabled"], on);
        workflows_turn(own, on).await;
    }
    // An edit of the settings file counts too, as on a machine without the app.
    set_workflows(own, true);
    workflows_turn(own, true).await;
}

#[tokio::test]
async fn the_workflow_runner_has_as_many_agents_at_work_as_the_settings_say() {
    let fixture = fixture().await;
    let own = &fixture.own;
    // Set before the runner starts, as when a server starts again.
    let patch = json!({ "patch": { "workflowAgentLimit": 5 } });
    own.settings.update(&patch).await.unwrap();
    own.run_scheduled_tasks();
    assert_eq!(own.workflows.agent_limit(), 5);
    let patch = json!({ "patch": { "workflowAgentLimit": 3 } });
    own.settings.update(&patch).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while own.workflows.agent_limit() != 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the workflow runner did not take the new limit");
}

/// Only a question, so a run waits for a person as soon as it starts.
fn approval(_: &Value) -> Result<Plan, String> {
    let end = |ending| Target::End(End::new(ending));
    let ask = Ask::new(Source::Value(json!("Go on?")), vec![Choice::new("yes")]);
    let choices = Transition::choices(vec![("yes", end(Ending::Completed))], end(Ending::Skipped));
    Ok(Plan::new(
        Target::step("decide"),
        vec![PlanStep::ask("decide", ask).then(choices)],
    ))
}

#[tokio::test]
async fn a_workflow_schedule_starts_its_run_and_leaves_the_tasks_alone() {
    let fixture = fixture_with(Templates::new(vec![Template::new(
        "approval",
        1,
        &[],
        approval,
    )]))
    .await;
    let own = &fixture.own;
    save(own, json!({})).await.unwrap();
    let tasks = own.scheduled_tasks.list().unwrap();
    let configuration = Configuration {
        workflow: "approval".to_owned(),
        template_version: 1,
        title: "Hourly check".to_owned(),
        input: json!({}),
        subject: None,
        schedule: json!({ "type": "interval", "everyMs": 3_600_000 }),
        github: None,
        enabled: true,
    };
    let saved = own
        .workflows
        .save_trigger("check", None, configuration)
        .await
        .unwrap();
    // Its time came while the server was down.
    own.db
        .write(|transaction| {
            transaction.execute(
                "UPDATE workflow_triggers SET next_at = '2026-12-01T00:30:00.000Z'",
                [],
            )
        })
        .unwrap();
    set_workflows(own, true);
    own.run_scheduled_tasks();

    let mut changes = own.workflows.store().changes();
    let run = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let run = own.workflows.store().runs(None, 10).unwrap().pop();
            if let Some(run) = run {
                return run;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("the schedule starts its run");
    assert_eq!(run.title, "Hourly check");
    assert_eq!(
        run.idempotency_key,
        "trigger:check:2026-12-01T00:30:00.000Z"
    );
    let after = own.workflows.triggers().await.unwrap().remove(0);
    assert_eq!(after.last_run.unwrap().run_id, run.id);
    assert!(after.next_at >= saved.next_at);
    assert_eq!(own.scheduled_tasks.list().unwrap(), tasks);
}
