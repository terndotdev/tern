//! The schedules that start workflows over the connection: how a client saves, follows, edits and
//! deletes one, and what it is refused.

use tern_protocol::scheduled_task::Schedule;
use tern_protocol::workflow::{
    MAX_WORKFLOW_INTERVAL_MS, WorkflowSkipReason, WorkflowTrigger, WorkflowTriggersSnapshot,
};

use super::*;

const SAVE: &str = "workflows.saveTrigger";
const SWITCH: &str = "workflows.setTriggerEnabled";
const DELETE: &str = "workflows.deleteTrigger";
const FOLLOW: &str = "workflows.subscribeTriggers";

/// Posts something where others see it, once a person says so.
fn announce(_: &Value) -> Result<Plan, String> {
    let post = decide("Post it?").publishes();
    Ok(Plan::new(Target::step("decide"), vec![post]))
}

fn with_announce() -> Templates {
    let mut all = offered();
    all.push(Template {
        workflow: "announce",
        version: 1,
        parameters: &[],
        plan: announce,
    });
    Templates::new(all)
}

/// A new schedule of the draft workflow each day at `09:00`, with `more` in place of its fields.
fn daily(id: &str, more: Value) -> Value {
    let mut input = json!({
        "triggerId": id, "workflow": "draft", "version": 1, "input": draft_input(),
        "schedule": { "type": "fixed_time", "timeOfDay": "09:00" }, "enabled": true,
    });
    for (key, value) in more.as_object().into_iter().flatten() {
        input[key] = value.clone();
    }
    input
}

fn only(snapshot: &WorkflowTriggersSnapshot) -> Option<&WorkflowTrigger> {
    match snapshot.triggers.as_slice() {
        [trigger] => Some(trigger),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_is_saved_followed_edited_and_deleted_over_the_connection() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut server = Server::start(root.path(), templates(), true).await?;
    let (mut desk, _) = server.client("Desk", &[READ, OPERATE]).await?;
    let (mut phone, _) = server.client("Phone", &[READ]).await?;
    let mut seen = Streamed::default();
    start_stream(&mut phone, 1, FOLLOW, &json!({})).await?;
    let none: WorkflowTriggersSnapshot = follow(&mut phone, 1, &mut seen, |_| true).await?;
    assert!(none.triggers.is_empty() && !none.time_zone.is_empty());

    // Sent twice, as after a lost connection, it is one schedule.
    let input = daily("t", json!({ "title": "  " }));
    let made: WorkflowTrigger = success(&call(&mut desk, 1, SAVE, &input).await?)?;
    let again: WorkflowTrigger = success(&call(&mut desk, 2, SAVE, &input).await?)?;
    assert_eq!(made, again);
    let shown: WorkflowTriggersSnapshot =
        follow(&mut phone, 1, &mut seen, |now| only(now).is_some()).await?;
    assert_eq!(shown.triggers, std::slice::from_ref(&made));
    assert!(supersedes(shown.revision, Some(none.revision)));
    // Everything the form that edits it shows is there.
    assert_eq!((made.workflow.as_str(), made.version), ("draft", 1));
    assert_eq!(Value::Object(made.input.clone()), draft_input());
    assert_eq!(
        made.schedule,
        serde_json::from_value(input["schedule"].clone())?
    );
    assert_eq!(made.title, "Project", "named after what its runs are about");
    let subject = made.subject.as_ref().ok_or("no subject")?;
    assert_eq!(subject.key, "p");
    assert!(made.enabled && !made.retired && made.next_at.is_some());

    // The phone's owner turned it off since the desk read it, so the desk's edit is out of date.
    let switch = |enabled: bool| json!({ "triggerId": "t", "enabled": enabled });
    let off: WorkflowTrigger = success(&call(&mut desk, 3, SWITCH, &switch(false)).await?)?;
    assert!(!off.enabled && off.next_at.is_none());
    let edit = |version: u32| {
        let long = "x".repeat(300);
        daily(
            "t",
            json!({
                "configurationVersion": version, "title": long,
                "schedule": { "type": "interval", "everyMs": 3_600_000 },
            }),
        )
    };
    let exit = call(&mut desk, 4, SAVE, &edit(made.configuration_version)).await?;
    assert_eq!(failure(&exit)?.reason, WorkflowErrorReason::Stale);
    let exit = call(&mut desk, 5, SAVE, &edit(off.configuration_version)).await?;
    let edited: WorkflowTrigger = success(&exit)?;
    assert!(edited.configuration_version > off.configuration_version);
    assert_eq!(edited.title, "x".repeat(200));
    let hourly = Schedule::Interval {
        every_ms: 3_600_000,
    };
    assert_eq!(edited.schedule, hourly);

    // Its time comes, and it starts the run it names.
    server.own.db.write(|transaction| {
        transaction.execute(
            "UPDATE workflow_triggers SET next_at = '2026-12-01T00:30:00.000Z'",
            [],
        )
    })?;
    server.own.workflows.sweep().await?;
    let started = |now: &WorkflowTriggersSnapshot| {
        only(now).is_some_and(|trigger| trigger.last_run.is_some())
    };
    let after: WorkflowTriggersSnapshot = follow(&mut phone, 1, &mut seen, started).await?;
    let last = after.triggers[0].last_run.clone().ok_or("no run")?;
    assert_eq!(last.due_at, "2026-12-01T00:30:00.000Z");
    server.turn().await?.answer("Here is the draft.").await?;

    // Deleted, it leaves its run, and deleting it again is no failure.
    let gone = json!({ "triggerId": "t" });
    for id in [6, 7] {
        success::<Value>(&call(&mut desk, id, DELETE, &gone).await?)?;
    }
    follow(
        &mut phone,
        1,
        &mut seen,
        |now: &WorkflowTriggersSnapshot| now.triggers.is_empty(),
    )
    .await?;
    let mut run = Streamed::default();
    let reference = json!({ "runId": last.run_id });
    start_stream(&mut phone, 2, "workflows.subscribeRun", &reference).await?;
    let detail: WorkflowRunDetail = follow(&mut phone, 2, &mut run, |_| true).await?;
    assert_eq!(detail.run.title, edited.title);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_the_server_cannot_stand_behind_is_not_saved() -> TestResult {
    let root = tempfile::tempdir()?;
    let server = Server::start(root.path(), with_announce(), true).await?;
    let (mut client, _) = server.client("Desk", &[READ, OPERATE]).await?;

    for (id, (method, payload)) in (1..).zip([
        (SAVE, json!({ "triggerId": "t" })),
        (SAVE, daily("t", json!({ "schedule": "0 9 * * *" }))),
        (SAVE, daily("t", json!({ "enabled": null }))),
        (SAVE, daily("t", json!({ "configurationVersion": "1" }))),
        (SWITCH, json!({ "triggerId": "t" })),
        (DELETE, json!({ "triggerId": 7 })),
    ]) {
        let exit = call(&mut client, id, method, &payload).await?;
        let defect = format!("{method} payload does not match its schema");
        assert_eq!(exit["cause"][0]["defect"], defect.as_str(), "{exit}");
    }

    let with = |key: &str, value: Value| {
        let mut input = draft_input();
        input[key] = value;
        daily("t", json!({ "input": input }))
    };
    let every = |ms: u64| {
        daily(
            "t",
            json!({ "schedule": { "type": "interval", "everyMs": ms } }),
        )
    };
    let once = json!({ "type": "once", "runAt": "2030-01-01T00:00:00Z" });
    let announce = json!({ "workflow": "announce", "input": {} });
    let long = "x".repeat(5_000);
    use WorkflowErrorReason::{Invalid, NotFound};
    let refused = [
        (
            daily("t", json!({ "workflow": "unknown" })),
            NotFound,
            "unknown",
        ),
        (daily("t", json!({ "version": 9 })), NotFound, "version 9"),
        (daily("t", announce), Invalid, "publishes"),
        // The same inputs a start is refused.
        (with("command", json!("rm -rf /")), Invalid, "\"command\""),
        (with("project", json!("deleted")), NotFound, "deleted"),
        (with("model", json!("gpt-5.4")), Invalid, "model"),
        (with("request", json!(long)), Invalid, "at most 40"),
        (every(59_999), Invalid, "interval"),
        (every(MAX_WORKFLOW_INTERVAL_MS + 1), Invalid, "interval"),
        (every(u64::MAX), Invalid, "interval"),
        (daily("t", json!({ "schedule": once })), Invalid, "interval"),
        (
            daily("t", json!({ "schedule": { "type": "webhook" } })),
            Invalid,
            "interval",
        ),
        (
            daily(
                "t",
                json!({ "schedule": { "type": "fixed_time", "timeOfDay": "25:00" } }),
            ),
            Invalid,
            "time of day",
        ),
        (daily(" ", json!({})), Invalid, "id"),
        (daily(&long, json!({})), Invalid, "id"),
        (
            daily("t", json!({ "configurationVersion": 1 })),
            NotFound,
            "t.",
        ),
    ];
    for (id, (input, reason, about)) in (100..).zip(refused) {
        let exit = call(&mut client, id, SAVE, &input).await?;
        let error = failure(&exit).map_err(|error| format!("{input}: {error}"))?;
        assert_eq!(error.reason, reason, "{input}: {error:?}");
        assert!(error.message.contains(about), "{about}: {error:?}");
        assert!(error.message.len() <= 1_000, "an input came back whole");
    }
    let switch = json!({ "triggerId": "t", "enabled": true });
    let exit = call(&mut client, 200, SWITCH, &switch).await?;
    assert_eq!(failure(&exit)?.reason, NotFound);
    let mut seen = Streamed::default();
    start_stream(&mut client, 201, FOLLOW, &json!({})).await?;
    let none: WorkflowTriggersSnapshot = follow(&mut client, 201, &mut seen, |_| true).await?;
    assert!(none.triggers.is_empty(), "a refused save made a schedule");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_whose_project_is_gone_is_turned_off_and_not_on() -> TestResult {
    let root = tempfile::tempdir()?;
    // It is kept while workflows are off, and waits for them.
    let server = Server::start(root.path(), templates(), false).await?;
    let (mut client, _) = server.client("Desk", &[READ, OPERATE]).await?;
    let saved: WorkflowTrigger =
        success(&call(&mut client, 1, SAVE, &daily("t", json!({}))).await?)?;
    assert!(saved.enabled && saved.next_at.is_some());
    let gone = json!({ "type": "project.delete", "commandId": "later", "projectId": "p" });
    let deleted = server.own.projects.mutate(&gone).await;
    deleted.map_err(|error| error.to_string())?;

    server.own.workflows.set_enabled(true);
    server.own.db.write(|transaction| {
        transaction.execute(
            "UPDATE workflow_triggers SET next_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')",
            [],
        )
    })?;
    server.own.workflows.sweep().await?;
    let mut seen = Streamed::default();
    start_stream(&mut client, 2, FOLLOW, &json!({})).await?;
    let skipped = |now: &WorkflowTriggersSnapshot| {
        only(now).is_some_and(|trigger| !trigger.skipped.is_empty())
    };
    let now: WorkflowTriggersSnapshot = follow(&mut client, 2, &mut seen, skipped).await?;
    let [skip] = now.triggers[0].skipped.as_slice() else {
        return Err(format!("it skipped {:?}", now.triggers[0].skipped).into());
    };
    assert_eq!(skip.reason, WorkflowSkipReason::Refused);
    assert!(skip.detail.contains("was deleted"), "{}", skip.detail);
    assert!(now.triggers[0].last_run.is_none());
    drop(client);

    let (mut client, _) = server.client("Desk", &[READ, OPERATE]).await?;
    let switch = |enabled: bool| json!({ "triggerId": "t", "enabled": enabled });
    let off: WorkflowTrigger = success(&call(&mut client, 1, SWITCH, &switch(false)).await?)?;
    assert!(!off.enabled);
    let error = failure(&call(&mut client, 2, SWITCH, &switch(true)).await?)?;
    assert_eq!(error.reason, WorkflowErrorReason::NotFound);
    assert!(error.message.contains("project p"), "{}", error.message);
    let mut seen = Streamed::default();
    start_stream(&mut client, 3, FOLLOW, &json!({})).await?;
    let left: WorkflowTriggersSnapshot = follow(&mut client, 3, &mut seen, |_| true).await?;
    assert_eq!(left.triggers, [off]);
    Ok(())
}
