use super::*;
use tern_server_threads::{threads::metadata::TitleUpdate, turns::intake::Limit};

const UPDATE: &str = "tern_thread_update";
const PROJECT: &str = "p-main";

async fn start_run(own: &Own, socket: &mut Socket, id: &str) -> TestResult {
    let mut changes = own.db.changes();
    dispatch(socket, replay::message(id, 0)).await?;
    tokio::time::timeout(Duration::from_secs(15), async {
        while own.shell.thread_shell(id).unwrap()["activityRunStatus"] != "running" {
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("the fake provider starts a run");
    Ok(())
}

fn operator(own: &Own, port: u16) -> McpClient {
    let issued = own
        .access
        .issue(
            &Issue {
                subject: tern_server::auth::MCP_CLIENT_SUBJECT,
                scopes: &["orchestration:operate".to_owned()],
                method: "bearer-access-token",
                ttl_ms: SESSION_TTL_MS,
                renewal_window_ms: None,
                proof_key: None,
                client: &AuthClient::default(),
            },
            jiff::Timestamp::now().as_millisecond(),
        )
        .unwrap();
    McpClient::new(port, &issued.token)
}

fn desktop_rename(thread_id: &str, title: &str) -> Value {
    json!({
        "type": "thread.metadata.update", "commandId": "desktop-rename",
        "threadId": thread_id, "title": title,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn title_updates_are_persisted_and_retries_do_not_restore_stale_titles() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), PROJECT, "Metadata fixture").await?;
    dispatch(&mut socket, thread("agent", PROJECT, "Original")).await?;
    dispatch(&mut socket, thread("other", PROJECT, "Other")).await?;
    start_run(&own, &mut socket, "agent").await?;
    let (token, _) = own
        .turns
        .mcp
        .issue("agent", fake_provider::INSTANCE, false, false, false);
    let mut agent = McpClient::new(port(&address), &token);
    agent.open().await;

    let proxy = [("tern-tool-exposure", "deferred-proxy")];
    let discovered = agent
        .invoke("tool_search", json!({"query": UPDATE}), &proxy)
        .await;
    assert_eq!(success(&discovered)["tools"][0]["name"], UPDATE);
    let rename = json!({
        "action": "rename", "title": "   \r\n  Updated title  \u{2028}Second line  ",
        "clientRequestId": " retry:한글/1 ",
    });
    let renamed = agent
        .invoke(
            "tool_call",
            json!({"name": UPDATE, "arguments": rename}),
            &proxy,
        )
        .await;
    let renamed = success(&renamed);
    assert_eq!(renamed["threadId"], "agent");
    assert_eq!(renamed["action"], "rename");
    assert_eq!(renamed["title"], "Updated title");
    assert_eq!(renamed["titleRegeneration"], Value::Null);
    assert_eq!(renamed["linkedPullRequest"], Value::Null);
    assert!(renamed["sequence"].as_u64().unwrap() > 0);
    assert!(
        renamed["updatedAt"]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .is_ok()
    );
    let command = renamed["commandId"].as_str().unwrap();
    assert!(command.ends_with(":thread-update:agent:rename:retry%3A%ED%95%9C%EA%B8%80%2F1"));
    assert_eq!(
        own.shell.thread_shell("agent").unwrap()["title"],
        "Updated title"
    );

    let regenerate = json!({"action": "regenerate_title", "clientRequestId": "retry:한글/1"});
    let regen = agent.invoke(UPDATE, regenerate.clone(), &[]).await;
    let regen = success(&regen);
    assert_eq!(regen["action"], "regenerate_title");
    assert_eq!(regen["title"], "Updated title");
    assert_eq!(regen["titleRegeneration"]["requestId"], regen["commandId"]);
    assert_eq!(regen["titleRegeneration"]["startedAt"], regen["updatedAt"]);
    assert_ne!(regen["commandId"], renamed["commandId"]);

    dispatch(&mut socket, desktop_rename("agent", "Newer desktop title")).await?;
    for (request, original) in [(rename, renamed), (regenerate, regen)] {
        let retry = agent.invoke(UPDATE, request, &[]).await;
        assert_eq!(success(&retry), original);
    }
    let other = agent
        .invoke(
            UPDATE,
            json!({
                "threadId": " other ", "action": "rename", "title": "Another title",
                "clientRequestId": "retry:한글/1",
            }),
            &[],
        )
        .await;
    assert_eq!(success(&other)["title"], "Another title");
    assert_ne!(success(&other)["commandId"], renamed["commandId"]);
    replay::effects_done(own.db.path(), "agent").await;

    let reopened = rusqlite::Connection::open_with_flags(
        own.db.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let (title, regeneration, events, generations): (String, Option<String>, i64, i64) = reopened
        .query_row(
            "SELECT title, json_extract(payload_json, '$.titleRegeneration'),
                    (SELECT COUNT(*) FROM orchestration_events
                       WHERE command_id = ?1 AND event_type = 'thread.metadata-updated'),
                    (SELECT COUNT(*) FROM orchestration_v2_effect_outbox
                       WHERE effect_id = ?2)
             FROM orchestration_v2_projection_threads WHERE thread_id = 'agent'",
            rusqlite::params![
                command,
                format!(
                    "effect:{}:thread-title.generate",
                    regen["commandId"].as_str().unwrap()
                )
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(title, "Newer desktop title");
    assert_eq!(regeneration, None);
    assert_eq!((events, generations), (1, 1));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn title_updates_validate_inputs_and_require_live_write_access() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), PROJECT, "Metadata permissions").await?;
    for id in [
        "plan",
        "default",
        "privileged",
        "deleted",
        "local",
        "same-link",
    ] {
        let mut create = thread(id, PROJECT, id);
        if id != "default" {
            create["interactionMode"] = json!("plan");
        }
        if id == "privileged" {
            create["runtimeMode"] = json!("full-access");
        }
        dispatch(&mut socket, create).await?;
    }
    dispatch(
        &mut socket,
        json!({
            "type": "thread.delete", "commandId": "delete-target", "threadId": "deleted",
        }),
    )
    .await?;
    let port = port(&address);
    let rename = |id| json!({"threadId": id, "action": "rename", "title": "Rename"});
    let mut readonly = read_only_client(&own, port);
    readonly.open().await;
    assert_eq!(
        refusal(&readonly.invoke(UPDATE, rename("plan"), &[]).await)["code"],
        "capability_denied"
    );
    let (token, _) = own
        .turns
        .mcp
        .issue("plan", fake_provider::INSTANCE, false, false, false);
    let mut agent = McpClient::new(port, &token);
    agent.open().await;
    assert_eq!(
        refusal(&agent.invoke(UPDATE, rename("plan"), &[]).await)["code"],
        "parent_not_active"
    );
    start_run(&own, &mut socket, "plan").await?;
    let (token, _) = own
        .turns
        .mcp
        .issue("plan", fake_provider::INSTANCE, false, false, false);
    let mut agent = McpClient::new(port, &token);
    agent.open().await;
    let (token, _) = own
        .turns
        .mcp
        .issue("plan", "other-provider", false, false, false);
    let mut wrong_provider = McpClient::new(port, &token);
    wrong_provider.open().await;
    assert_eq!(
        refusal(&wrong_provider.invoke(UPDATE, rename("plan"), &[]).await)["code"],
        "parent_not_active"
    );
    for (id, code) in [
        ("default", "interaction_mode_escalation_denied"),
        ("privileged", "runtime_mode_escalation_denied"),
        ("deleted", "thread_not_found"),
    ] {
        assert_eq!(
            refusal(&agent.invoke(UPDATE, rename(id), &[]).await)["code"],
            code
        );
    }
    for invalid in [
        json!({"action": "rename"}),
        json!({"action": "regenerate_title", "title": "Unexpected"}),
        json!({"action": "rename", "title": " \u{feff} "}),
        json!({"action": "rename", "title": "😀".repeat(257)}),
        json!({"action": "rename", "title": "Valid", "clientRequestId": "😀".repeat(129)}),
        json!({"action": "rename", "title": "Valid", "branch": "main"}),
        json!({"action": "rename", "title": "Valid", "worktreePath": "/fixture"}),
        json!({"action": "rename", "title": "Valid", "threadId": ""}),
    ] {
        let response = agent.invoke(UPDATE, invalid, &[]).await;
        assert_eq!(response["error"]["code"], -32602, "{response}");
    }
    assert_eq!(own.shell.thread_shell("plan").unwrap()["title"], "plan");
    assert_eq!(
        own.shell.thread_shell("default").unwrap()["title"],
        "default"
    );
    assert_eq!(
        own.shell.thread_shell("privileged").unwrap()["title"],
        "privileged"
    );

    let mut outside = operator(&own, port);
    outside.open().await;
    let omitted = outside
        .invoke(UPDATE, json!({"action": "regenerate_title"}), &[])
        .await;
    assert_eq!(refusal(&omitted)["code"], "target_required");
    let narrowed = outside
        .invoke(
            UPDATE,
            rename("default"),
            &[("tern-mode-limit", "approval-required/plan")],
        )
        .await;
    assert_eq!(
        refusal(&narrowed)["code"],
        "interaction_mode_escalation_denied"
    );
    let mut remote = rename("default");
    remote["environmentId"] = json!("elsewhere");
    assert_eq!(
        outside.invoke(UPDATE, remote, &[]).await["result"]["isError"],
        true
    );
    let allowed = outside.invoke(UPDATE, rename("default"), &[]).await;
    assert_eq!(success(&allowed)["title"], "Rename");

    // Exercise a link origin retained in an existing database. New peer sessions are unavailable.
    own.db
        .write(|transaction| {
            transaction.execute(
                "UPDATE orchestration_v2_projection_threads
                 SET payload_json = json_set(payload_json, '$.linkOrigin', json(?1))
                 WHERE thread_id IN ('plan', 'same-link')",
                [r#"{"sessionId":"synthetic-link","label":"Fixture"}"#],
            )
        })
        .unwrap();
    let fenced = agent.invoke(UPDATE, rename("local"), &[]).await;
    assert_eq!(refusal(&fenced)["code"], "capability_denied");
    assert_eq!(own.shell.thread_shell("local").unwrap()["title"], "local");
    let same_link = agent.invoke(UPDATE, rename("same-link"), &[]).await;
    assert_eq!(success(&same_link)["title"], "Rename");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn title_write_transaction_rechecks_modes_and_caller_ownership() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_paused(&own);
    let mut socket = open(&address).await?;
    project(
        &mut socket,
        base.path(),
        PROJECT,
        "Metadata stale authorization",
    )
    .await?;
    dispatch(&mut socket, thread("agent", PROJECT, "Agent")).await?;
    dispatch(&mut socket, thread("target", PROJECT, "Target")).await?;
    start_run(&own, &mut socket, "agent").await?;
    let (_, caller) = own
        .turns
        .mcp
        .issue("agent", fake_provider::INSTANCE, false, false, false);
    let limit = Limit {
        runtime_mode: "approval-required".to_owned(),
        interaction_mode: "default".to_owned(),
    };
    let write = |command: &str| {
        own.threads.update_title(
            "target",
            command.to_owned(),
            TitleUpdate::Rename("Stale write".to_owned()),
            limit.clone(),
            Some(caller.clone()),
        )
    };

    write("prior-update").await.unwrap();
    dispatch(&mut socket, desktop_rename("target", "Target")).await?;

    // The snapshots passed the MCP boundary before the desktop changed the target's mode.
    dispatch(
        &mut socket,
        json!({
            "type": "thread.runtime-mode.set", "commandId": "raise-target",
            "threadId": "target", "runtimeMode": "full-access",
        }),
    )
    .await?;
    for command in ["stale-mode", "prior-update"] {
        let error = write(command).await.unwrap_err();
        assert_eq!(error.code, "runtime_mode_escalation_denied");
    }
    dispatch(
        &mut socket,
        json!({
            "type": "thread.runtime-mode.set", "commandId": "lower-target",
            "threadId": "target", "runtimeMode": "approval-required",
        }),
    )
    .await?;
    dispatch(
        &mut socket,
        json!({
            "type": "thread.interaction-mode.set", "commandId": "narrow-caller",
            "threadId": "agent", "interactionMode": "plan",
        }),
    )
    .await?;
    let error = write("stale-limit").await.unwrap_err();
    assert_eq!(error.code, "interaction_mode_escalation_denied");
    dispatch(
        &mut socket,
        json!({
            "type": "thread.archive", "commandId": "archive-caller", "threadId": "agent",
        }),
    )
    .await?;
    let error = write("stale-caller").await.unwrap_err();
    assert_eq!(error.code, "parent_not_active");
    assert_eq!(own.shell.thread_shell("target").unwrap()["title"], "Target");
    Ok(())
}
