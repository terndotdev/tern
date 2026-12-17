use super::*;

async fn write_model(runtime: &AcpRuntime, agent: &mut FakeAgent, id: &str, model: &str) {
    let write = tokio::spawn({
        let runtime = runtime.clone();
        let model = model.to_owned();
        async move { runtime.set_model(&model).await }
    });
    let request = agent.expect("session/set_config_option").await.unwrap();
    assert_eq!(request["params"]["configId"], id);
    assert_eq!(request["params"]["value"], model);
    let option = named_model(id, model);
    agent
        .answer(&request, json!({ "configOptions": [option] }))
        .await
        .unwrap();
    write.await.unwrap().unwrap();
}

fn named_model(id: &str, current: &str) -> Value {
    let mut option = model_option(current);
    option["id"] = json!(id);
    option
}

#[tokio::test]
async fn adoption_applies_only_the_selected_roots_metadata_before_model_writes() {
    let (runtime, mut events, mut agent) = started().await;
    for (method, id) in [("session/resume", "resumed"), ("session/fork", "forked")] {
        let root = runtime.started().unwrap().session_id;
        let activation = tokio::spawn({
            let runtime = runtime.clone();
            async move {
                if method == "session/resume" {
                    runtime.resume_session(id, None).await
                } else {
                    runtime.fork_session(&root, None, None).await
                }
            }
        });
        let request = agent.expect(method).await.unwrap();
        agent
            .update(
                id,
                json!({
                    "sessionUpdate": "config_option_update",
                    "configOptions": [
                        named_model("model-pushed", "a"),
                        { "id": "interaction", "category": "mode", "type": "select",
                          "currentValue": "auto", "options": [
                              { "name": "Auto", "value": "auto" },
                              { "name": "Manual", "value": "manual" }
                          ] }
                    ],
                }),
            )
            .await
            .unwrap();
        agent
            .update(
                id,
                json!({
                    "sessionUpdate": "current_mode_update", "currentModeId": "manual"
                }),
            )
            .await
            .unwrap();
        for (session, name) in [(id, "new-command"), ("unrelated", "ignored")] {
            agent
                .update(
                    session,
                    json!({
                        "sessionUpdate": "available_commands_update",
                        "availableCommands": [{ "name": name, "description": "Fixture" }],
                    }),
                )
                .await
                .unwrap();
        }
        agent
            .answer(
                &request,
                json!({
                    "sessionId": id, "configOptions": [named_model("model-from-setup", "a")]
                }),
            )
            .await
            .unwrap();
        assert_eq!(activation.await.unwrap().unwrap().session_id, id);
        assert_eq!(runtime.config_options()[0]["id"], "model-pushed");
        assert_eq!(runtime.config_options()[1]["currentValue"], "manual");
        let commands: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                RuntimeEvent::Parsed(Parsed::AvailableCommandsUpdated {
                    available_commands,
                    ..
                }) => Some(available_commands[0]["name"].clone()),
                _ => None,
            })
            .collect();
        assert_eq!(commands, [json!("new-command")]);
        write_model(&runtime, &mut agent, "model-pushed", "b").await;
    }
}

#[tokio::test]
async fn model_writes_follow_startup_and_later_option_ids() {
    let (runtime, _, mut agent) = runtime(options());
    let start = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.start().await }
    });
    let initialize = agent.expect("initialize").await.unwrap();
    agent
        .answer(&initialize, json!({ "protocolVersion": 1 }))
        .await
        .unwrap();
    let new = agent.expect("session/new").await.unwrap();
    agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "config_option_update",
                "configOptions": [named_model("from-startup", "a")],
            }),
        )
        .await
        .unwrap();
    agent
        .answer(&new, json!({ "sessionId": "s1" }))
        .await
        .unwrap();
    start.await.unwrap().unwrap();
    write_model(&runtime, &mut agent, "from-startup", "b").await;

    let mut options = runtime.config_option_changes();
    agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "config_option_update",
                "configOptions": [named_model("from-live-update", "b")],
            }),
        )
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        options.wait_for(|options| options[0]["id"] == "from-live-update"),
    )
    .await
    .unwrap()
    .unwrap();
    write_model(&runtime, &mut agent, "from-live-update", "c").await;
}

#[tokio::test]
async fn adopted_sessions_keep_assistant_items_unique_and_scope_tool_boundaries() {
    let (runtime, mut events, mut agent) = started().await;
    let mut all_ids = std::collections::HashSet::new();
    for (root, segments) in [("s1", 2), ("s2", 2), ("s1", 1)] {
        if runtime.started().unwrap().session_id != root {
            let resumed = tokio::spawn({
                let runtime = runtime.clone();
                async move { runtime.resume_session(root, None).await }
            });
            let request = agent.expect("session/resume").await.unwrap();
            agent.answer(&request, json!({})).await.unwrap();
            resumed.await.unwrap().unwrap();
        }
        let prompt = tokio::spawn({
            let runtime = runtime.clone();
            async move { runtime.prompt(Map::new(), PromptHooks::default()).await }
        });
        let request = agent.expect("session/prompt").await.unwrap();
        assert_eq!(request["params"]["sessionId"], root);
        let text = |text| {
            json!({
                "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text },
            })
        };
        agent.update(root, text("Before tool")).await.unwrap();
        agent
            .update(
                root,
                json!({
                    "sessionUpdate": "tool_call", "toolCallId": "shared-id", "status": "completed"
                }),
            )
            .await
            .unwrap();
        agent.update(root, text("After tool")).await.unwrap();
        agent
            .answer(&request, json!({ "stopReason": "end_turn" }))
            .await
            .unwrap();
        prompt.await.unwrap().unwrap();
        let mut seen = 0;
        while let Ok(event) = events.try_recv() {
            if let RuntimeEvent::Parsed(Parsed::AssistantItemStarted { item_id }) = event {
                assert!(
                    all_ids.insert(item_id),
                    "item identity reused after adopting {root}"
                );
                seen += 1;
            }
        }
        assert_eq!(seen, segments, "assistant segments on {root}");
    }
}

#[tokio::test]
async fn aborting_an_adoption_drops_its_pending_metadata() {
    let (runtime, mut events, mut agent) = started().await;
    let abandoned = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.resume_session("s2", None).await }
    });
    let first = agent.expect("session/resume").await.unwrap();
    agent
        .update(
            "s2",
            json!({
                "sessionUpdate": "available_commands_update",
                "availableCommands": [{ "name": "stale", "description": "Fixture" }],
            }),
        )
        .await
        .unwrap();
    // A root update after the buffered command proves the first notification was handled.
    agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "config_option_update", "configOptions": [model_option("b")]
            }),
        )
        .await
        .unwrap();
    assert!(matches!(
        events.recv().await,
        Some(RuntimeEvent::Parsed(Parsed::ConfigOptionsUpdated { .. }))
    ));
    abandoned.abort();
    assert!(abandoned.await.unwrap_err().is_cancelled());
    agent.answer(&first, json!({})).await.unwrap();
    assert_eq!(runtime.started().unwrap().session_id, "s1");

    let resumed = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.resume_session("s2", None).await }
    });
    let second = agent.expect("session/resume").await.unwrap();
    agent.answer(&second, json!({})).await.unwrap();
    assert_eq!(resumed.await.unwrap().unwrap().session_id, "s2");
    assert!(events.try_recv().is_err());
}
