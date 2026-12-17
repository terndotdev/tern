use super::*;

const TOOL: &str = "tern_background_wait";
const LIST: &str = "tools/list";

async fn lists_wait(client: &mut McpClient, headers: &[(&str, &str)]) -> bool {
    let request = json!({ "jsonrpc": "2.0", "id": 4, "method": LIST });
    let (status, response) = client.post(&request, headers).await;
    assert_eq!(status, 200, "{response}");
    response["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| {
            if tool["name"] == TOOL {
                assert_eq!(tool["annotations"]["readOnlyHint"], true);
                return true;
            }
            false
        })
}

async fn wait_for_shell(own: &Own, id: &str, check: impl Fn(&Value) -> bool) -> Value {
    let mut changes = own.db.changes();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let shell = own.shell.thread_shell(id).unwrap();
            if check(&shell) {
                return shell;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("the synthetic provider's state reaches the shell")
}

#[tokio::test]
async fn background_wait_marks_and_clears_only_the_live_callers_work_in_plan_mode() -> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_with_background_wait(&own);
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "wait-project", "Wait fixture").await?;
    for id in ["agent", "other"] {
        let mut create = thread(id, "wait-project", id);
        create["interactionMode"] = json!("plan");
        dispatch(&mut socket, create).await?;
        dispatch(&mut socket, replay::message(id, 1)).await?;
        let shell = wait_for_shell(&own, id, |shell| shell["status"] == "completed").await;
        assert!(shell["activeRunId"].is_null(), "{shell}");
        assert_eq!(shell["interactionMode"], "plan");
    }

    let prepared = own.turns.mcp.session("agent").unwrap();
    assert!(
        prepared
            .capabilities
            .iter()
            .any(|cap| cap == "background-wait")
    );
    let token = prepared
        .authorization_header
        .strip_prefix("Bearer ")
        .unwrap();
    let mut agent = McpClient::new(port(&address), token);
    agent.open().await;
    assert!(lists_wait(&mut agent, &[]).await);

    let proxy = [("tern-tool-exposure", "deferred-proxy")];
    let search = agent
        .invoke("tool_search", json!({"query": TOOL}), &proxy)
        .await;
    assert_eq!(success(&search)["tools"][0]["name"], TOOL);
    let marked = agent
        .invoke(
            "tool_call",
            json!({"name": TOOL, "arguments": {
                "taskIds": [" agent-checks ", "other-checks", "agent-checks", "gone"],
            }}),
            &proxy,
        )
        .await;
    assert_eq!(
        success(&marked),
        &json!({"matched": ["agent-checks"], "unmatched": ["other-checks", "gone"]}),
    );
    wait_for_shell(&own, "agent", |shell| {
        shell["pendingBackgroundTasks"][0]["awaited"] == true
    })
    .await;
    assert_eq!(
        own.shell.thread_shell("other").unwrap()["pendingBackgroundTasks"],
        json!([]),
    );

    let wait = json!({"threadId": "agent", "timeoutMs": 5, "untilDelegatedWorkSettled": true});
    let held = agent.invoke("tern_thread_wait", wait.clone(), &[]).await;
    assert_eq!(success(&held)["timedOut"], true);
    assert!(success(&held).get("resultRun").is_none());

    let unmatched = agent
        .invoke(TOOL, json!({"taskIds": ["other-checks"]}), &[])
        .await;
    assert_eq!(refusal(&unmatched)["code"], "invalid_request");
    let cleared = agent
        .invoke(
            TOOL,
            json!({"taskIds": ["agent-checks"], "waiting": false}),
            &[],
        )
        .await;
    assert_eq!(
        success(&cleared),
        &json!({"matched": ["agent-checks"], "unmatched": []})
    );
    wait_for_shell(&own, "agent", |shell| {
        shell["pendingBackgroundTasks"][0]["taskId"] == "agent-checks"
            && shell["pendingBackgroundTasks"][0]["awaited"] != true
    })
    .await;
    let released = agent.invoke("tern_thread_wait", wait, &[]).await;
    let result = success(&released);
    assert_eq!(result["timedOut"], false);
    assert_eq!(
        result["resultRun"],
        json!({"runId": result["runId"], "status": "completed"})
    );

    let gone = agent
        .invoke(TOOL, json!({"taskIds": ["gone"], "waiting": false}), &[])
        .await;
    assert_eq!(
        success(&gone),
        &json!({"matched": [], "unmatched": ["gone"]})
    );
    let marked_again = agent
        .invoke(
            TOOL,
            json!({"taskIds": ["agent-checks"], "waiting": null}),
            &[],
        )
        .await;
    assert_eq!(success(&marked_again)["matched"], json!(["agent-checks"]));

    for invalid in [
        json!({"taskIds": []}),
        json!({"taskIds": [" \u{feff}"]}),
        json!({"taskIds": vec!["agent-checks"; 21]}),
        json!({"taskIds": ["agent-checks"], "waiting": "true"}),
        json!({"taskIds": ["other-checks"], "threadId": "other"}),
    ] {
        assert_eq!(
            agent.invoke(TOOL, invalid, &[]).await["error"]["code"],
            -32602
        );
    }

    let sessions = own.turns.thread_sessions("agent").unwrap();
    own.turns
        .release_session(sessions[0]["id"].as_str().unwrap())
        .await;
    let list = json!({ "jsonrpc": "2.0", "id": 5, "method": LIST });
    assert_eq!(agent.post(&list, &[]).await.0, 401);
    Ok(())
}

#[tokio::test]
async fn background_wait_is_hidden_from_other_clients_and_refuses_a_replaced_credential()
-> TestResult {
    let base = tempfile::tempdir().unwrap();
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach_with_background_wait(&own);
    let port = port(&address);
    let mut outside = read_only_client(&own, port);
    outside.open().await;
    assert!(!lists_wait(&mut outside, &[]).await);
    let args = json!({"taskIds": ["agent-checks"]});
    assert_eq!(
        outside.invoke(TOOL, args.clone(), &[]).await["error"]["code"],
        -32602
    );

    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "wait-project", "Wait fixture").await?;
    dispatch(&mut socket, thread("agent", "wait-project", "Agent")).await?;
    dispatch(&mut socket, replay::message("agent", 1)).await?;
    wait_for_shell(&own, "agent", |shell| shell["status"] == "completed").await;

    let (token, _) = own
        .turns
        .mcp
        .issue("agent", fake_provider::INSTANCE, false, false, false);
    let mut unsupported = McpClient::new(port, &token);
    unsupported.open().await;
    assert!(!lists_wait(&mut unsupported, &[]).await);
    let proxy = [("tern-tool-exposure", "deferred-proxy")];
    let search = unsupported
        .invoke("tool_search", json!({"query": TOOL}), &proxy)
        .await;
    assert_eq!(success(&search)["tools"], json!([]));
    let denied = unsupported
        .invoke(
            "tool_call",
            json!({"name": TOOL, "arguments": args}),
            &proxy,
        )
        .await;
    assert_eq!(denied["error"]["code"], -32602);

    let replacement = own
        .turns
        .mcp
        .prepare(&tern_server_mcp::Prepare {
            thread_id: "agent",
            provider_instance_id: fake_provider::INSTANCE,
            subagent: false,
            background_wait: true,
            device: false,
            mac_app: false,
        })
        .unwrap();
    let token = replacement
        .authorization_header
        .strip_prefix("Bearer ")
        .unwrap();
    let mut replacement = McpClient::new(port, token);
    replacement.open().await;
    assert!(lists_wait(&mut replacement, &[]).await);
    let refused = replacement.invoke(TOOL, args, &[]).await;
    assert_eq!(refusal(&refused)["code"], "orchestration_error");
    assert_eq!(
        refusal(&refused)["message"],
        "This thread has no live provider session."
    );
    Ok(())
}
