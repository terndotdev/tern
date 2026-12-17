use super::*;
use tern_server_scheduled::agent::Access;
use tern_server_threads::turns::intake::Limit;

const SAVE: &str = "schedule_task";
const LIST: &str = "list_scheduled_tasks";
const DELETE: &str = "delete_scheduled_task";
const RUN: &str = "run_scheduled_task_now";
const MAIN: &str = "p-main";
const OTHER: &str = "p-other";

async fn agent(own: &Own, address: &str, id: &str, instance: &str) -> TestResult<McpClient> {
    let (token, _) = own.turns.mcp.issue(id, instance, false, false, false);
    let mut client = McpClient::new(port(address)?, &token);
    client.open().await?;
    Ok(client)
}

async fn start_caller(own: &Own, socket: &mut Socket, id: &str, mode: &str) -> TestResult {
    let mut create = thread(id, MAIN, id);
    create["runtimeMode"] = json!(mode);
    dispatch(socket, create).await?;
    let changes = own.db.changes();
    dispatch(socket, replay::message(id, 0)).await?;
    wait_for_shell(own, changes, id, |shell| {
        shell["activityRunStatus"] == "running"
    })
    .await?;
    Ok(())
}

fn new_task(key: &str) -> Value {
    json!({
        "prompt": "Synthetic scheduled prompt",
        "schedule": { "type": "interval", "everyMs": 60_000 },
        "enabled": false,
        "clientRequestId": key,
    })
}

fn stored(own: &Own, id: &Value) -> TestResult<Value> {
    let scheduled = own
        .scheduled_tasks
        .list()
        .map_err(|error| format!("read scheduled test tasks: {error:?}"))?;
    Ok(scheduled["tasks"]
        .as_array()
        .ok_or("scheduled task listing has no tasks array")?
        .iter()
        .find(|row| row["id"] == *id)
        .cloned()
        .ok_or_else(|| format!("scheduled test task {id} is missing"))?)
}

#[tokio::test(flavor = "multi_thread")]
async fn schedules_discover_create_edit_run_and_delete_on_the_native_service() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), MAIN, "Scheduler fixture").await?;
    project(&mut socket, base.path(), OTHER, "Other project").await?;
    start_caller(&own, &mut socket, "scheduler", "full-access").await?;
    let mut caller = agent(&own, &address, "scheduler", fake_provider::INSTANCE).await?;
    let proxy = [("tern-tool-exposure", "deferred-proxy")];
    for name in [SAVE, LIST, DELETE, RUN] {
        let found = caller
            .invoke("tool_search", json!({"query": name}), &proxy)
            .await?;
        assert_eq!(success(&found)["tools"][0]["name"], name);
    }
    let capabilities = caller
        .invoke("orchestrator_capabilities", json!({}), &[])
        .await?;
    assert_eq!(success(&capabilities)["features"]["scheduledTasks"], true);

    let mut request = new_task("shared-key");
    request["schedule"] = json!(r#"{"type":"interval","everyMs":60000}"#);
    let created = caller
        .invoke(
            "tool_call",
            json!({"name": SAVE, "arguments": request}),
            &proxy,
        )
        .await?;
    let task = success(&created);
    let id = &task["scheduledTaskId"];
    assert_eq!(task["title"], "Synthetic scheduled prompt");
    assert_eq!(task["projectId"], MAIN);
    assert_eq!(task["boundThreadId"], "scheduler");
    assert_eq!(task["nextRunAt"], Value::Null);
    let row = stored(&own, id)?;
    assert_eq!(row["runtimeMode"], "full-access");
    assert_eq!(row["interactionMode"], "default");
    assert_eq!(row["createdBy"], "agent");
    assert_eq!(row["creationSource"], "mcp");
    assert_eq!(row["workspaceStrategy"], json!({"type": "root"}));

    let update = caller.invoke(
        SAVE, json!({"scheduledTaskId": id, "title": "  Revised title\nSecond line", "freshSession": true}), &[],
    ).await?;
    assert_eq!(success(&update)["title"], "Revised title");
    assert_eq!(success(&update)["freshSession"], true);
    assert_eq!(success(&update)["prompt"], task["prompt"]);
    assert_eq!(success(&update)["schedule"], task["schedule"]);
    assert_eq!(stored(&own, id)?["threadMode"], "fresh_session");
    let retried = caller.invoke(SAVE, request, &[]).await?;
    assert_eq!(success(&retried), success(&update));

    let mut other = new_task("other-project");
    other["projectId"] = json!(OTHER);
    let other = caller.invoke(SAVE, other, &[]).await?;
    let other = success(&other);
    assert_eq!(other["boundThreadId"], Value::Null);
    assert_eq!(other["projectId"], OTHER);
    let list = caller.invoke(LIST, json!({}), &[]).await?;
    assert_eq!(success(&list)["tasks"], json!([success(&update)]));
    let list = caller
        .invoke(
            LIST,
            json!({"projectId": OTHER, "scheduledTaskId": other["scheduledTaskId"]}),
            &[],
        )
        .await?;
    assert_eq!(success(&list)["tasks"], json!([other]));
    let mut outside = read_only_client(&own, port(&address)?)?;
    outside.open().await?;
    let list = outside.invoke(LIST, json!({}), &[]).await?;
    assert_eq!(success(&list)["tasks"].as_array().unwrap().len(), 2);

    let ran = caller
        .invoke(RUN, json!({"taskId": other["scheduledTaskId"]}), &[])
        .await?;
    let ran = success(&ran);
    assert_eq!(ran["taskId"], other["scheduledTaskId"]);
    assert_eq!(ran["lastRunStatus"], "succeeded", "{ran}");
    assert_eq!(ran["runCount"], 1);
    assert!(ran["link"].as_str().unwrap().contains("tern-thread:"));
    let run_thread = own
        .shell
        .thread_shell(ran["threadId"].as_str().unwrap())
        .unwrap();
    assert_eq!(run_thread["projectId"], OTHER);
    assert_eq!(run_thread["runtimeMode"], "full-access");
    assert_eq!(stored(&own, &other["scheduledTaskId"])?["runCount"], 1);

    let delete = json!({"scheduledTaskId": id});
    let removed = caller.invoke(DELETE, delete.clone(), &[]).await?;
    assert_eq!(
        success(&removed),
        &json!({"scheduledTaskId": id, "deleted": true})
    );
    let repeated = caller.invoke(DELETE, delete, &[]).await?;
    assert_eq!(refusal(&repeated)?["code"], "task_not_found");
    let missing = caller.invoke(RUN, json!({"taskId": id}), &[]).await?;
    assert_eq!(refusal(&missing)?["code"], "invalid_request");
    let list = caller.invoke(LIST, json!({}), &[]).await?;
    assert_eq!(success(&list)["tasks"], json!([]));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn schedules_refuse_unauthorized_mutations_and_scope_concurrent_create_keys() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    project(
        &mut socket,
        base.path(),
        MAIN,
        "Scheduler permission fixture",
    )
    .await?;
    project(&mut socket, base.path(), OTHER, "Other project").await?;
    start_caller(&own, &mut socket, "broad", "full-access").await?;
    start_caller(&own, &mut socket, "limited", "approval-required").await?;
    let (token, _) = own
        .turns
        .mcp
        .issue("broad", fake_provider::INSTANCE, false, false, false);
    let mut broad = McpClient::new(port(&address)?, &token);
    let mut concurrent = McpClient::new(port(&address)?, &token);
    broad.open().await?;
    concurrent.open().await?;
    let (created, repeated) = tokio::join!(
        broad.invoke(SAVE, new_task("same-key"), &[]),
        concurrent.invoke(SAVE, new_task("same-key"), &[]),
    );
    let created = created?;
    let repeated = repeated?;
    let id = &success(&created)["scheduledTaskId"];
    assert_eq!(success(&repeated)["scheduledTaskId"], *id);
    assert_eq!(
        own.scheduled_tasks.list().unwrap()["tasks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let mut limited = agent(&own, &address, "limited", fake_provider::INSTANCE).await?;
    let distinct = limited.invoke(SAVE, new_task("same-key"), &[]).await?;
    let limited_id = &success(&distinct)["scheduledTaskId"];
    assert_ne!(limited_id, id);
    let before = own.scheduled_tasks.list().unwrap();
    assert_eq!(
        stored(&own, limited_id)?["runtimeMode"],
        "approval-required"
    );

    let mut read_only = read_only_client(&own, port(&address)?)?;
    read_only.open().await?;
    let mut wrong_provider = agent(&own, &address, "limited", "fake-unowned-instance").await?;
    for (name, arguments) in [
        (SAVE, new_task("denied")),
        (
            SAVE,
            json!({"scheduledTaskId": id, "prompt": "Denied update"}),
        ),
        (DELETE, json!({"scheduledTaskId": id})),
        (RUN, json!({"taskId": id})),
    ] {
        let denied = read_only.invoke(name, arguments.clone(), &[]).await?;
        assert_eq!(refusal(&denied)?["code"], "capability_denied");
        let denied = wrong_provider.invoke(name, arguments, &[]).await?;
        assert_eq!(refusal(&denied)?["code"], "parent_not_active");
    }

    for (name, arguments) in [
        (SAVE, json!({"scheduledTaskId": id, "enabled": true})),
        (DELETE, json!({"scheduledTaskId": id})),
    ] {
        let denied = limited.invoke(name, arguments, &[]).await?;
        assert_eq!(refusal(&denied)?["code"], "runtime_mode_escalation_denied");
    }
    let denied = limited
        .invoke(RUN, json!({"taskId": limited_id}), &[])
        .await?;
    assert_eq!(refusal(&denied)?["code"], "capability_denied");
    let mut narrowed = client_with_scope(&own, port(&address)?, "orchestration:operate")?;
    narrowed.open().await?;
    // Outside clients set up before #910 send the second.
    for header in ["tern-mode-limit", "t3-mode-limit"] {
        let denied = narrowed
            .invoke(
                DELETE,
                json!({"scheduledTaskId": limited_id}),
                &[(header, "approval-required/plan")],
            )
            .await?;
        assert_eq!(
            refusal(&denied)?["code"],
            "interaction_mode_escalation_denied",
            "{header}"
        );
    }
    let denied = limited
        .invoke(
            SAVE,
            json!({"scheduledTaskId": "missing", "enabled": true}),
            &[],
        )
        .await?;
    assert_eq!(refusal(&denied)?["code"], "task_not_found");
    let mut cross_project = new_task("cross-project");
    cross_project["projectId"] = json!(OTHER);
    cross_project["bindToCurrentThread"] = json!(true);
    let denied = broad.invoke(SAVE, cross_project, &[]).await?;
    assert_eq!(refusal(&denied)?["code"], "invalid_request");
    let invalid = broad
        .invoke(
            SAVE,
            json!({"prompt": "No webhook", "schedule": {"type": "webhook"}}),
            &[],
        )
        .await?;
    assert_eq!(invalid["error"]["code"], -32602);
    assert_eq!(own.scheduled_tasks.list().unwrap(), before);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn scheduled_task_writes_recheck_task_and_caller_at_the_transaction() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    project(
        &mut socket,
        base.path(),
        MAIN,
        "Scheduler transaction fixture",
    )
    .await?;
    start_caller(&own, &mut socket, "writer", "full-access").await?;
    let (token, owner) =
        own.turns
            .mcp
            .issue("writer", fake_provider::INSTANCE, false, false, false);
    let mut writer = McpClient::new(port(&address)?, &token);
    writer.open().await?;
    let mut request = new_task("edit-conflict");
    request["bindToCurrentThread"] = json!(false);
    let created = writer.invoke(SAVE, request, &[]).await?;
    let id = success(&created)["scheduledTaskId"].as_str().unwrap();
    let scheduler = &own.scheduled_tasks;
    let snapshot = scheduler.agent_task(id.to_owned()).await.unwrap().unwrap();
    let access = || Access {
        caller: Some(owner.clone()),
        limit: Limit {
            runtime_mode: "full-access".to_owned(),
            interaction_mode: "default".to_owned(),
        },
    };
    let mut stale_update = snapshot.encode();
    stale_update["title"] = json!("Stale title");
    stale_update["requireExisting"] = json!(true);

    let newer = writer
        .invoke(
            SAVE,
            json!({"scheduledTaskId": id, "title": "Newer title"}),
            &[],
        )
        .await?;
    assert_eq!(success(&newer)["title"], "Newer title");
    let stale = scheduler
        .save_agent_task(&stale_update, access(), Some(snapshot))
        .await
        .unwrap_err();
    assert_eq!(
        stale.message,
        "The scheduled task changed. Read it and retry."
    );
    let current = stored(&own, &json!(id))?;
    assert_eq!(current["title"], "Newer title");

    dispatch(
        &mut socket,
        json!({
            "type": "thread.archive", "commandId": "archive-scheduler-caller", "threadId": "writer",
        }),
    )
    .await?;
    let denied = scheduler
        .delete_agent_task(id.to_owned(), access())
        .await
        .unwrap_err();
    assert_eq!(
        denied.message,
        "The calling provider no longer owns an active thread run."
    );
    assert_eq!(stored(&own, &json!(id))?, current);
    Ok(())
}
