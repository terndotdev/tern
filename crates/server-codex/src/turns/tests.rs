use super::*;

pub(crate) fn turn() -> Turn {
    Turn::new(
        TurnContext {
            native_thread_id: "native-thread".to_owned(),
            thread_id: "thread".to_owned(),
            run_id: "run".to_owned(),
            run_attempt_id: "attempt".to_owned(),
            root_node_id: "root".to_owned(),
            provider_thread_id: "provider-thread".to_owned(),
            run_ordinal: 1,
            provider_turn_ordinal: 1,
            access: Access::Asks,
        },
        &NativeTurn {
            id: "native-turn".to_owned(),
            status: "inProgress".to_owned(),
            started_at: Some(1_782_622_440),
            completed_at: None,
            error: None,
        },
    )
}

fn event(turn: &mut Turn, method: &str, mut params: Value) -> Vec<Value> {
    params["threadId"] = json!("native-thread");
    params["turnId"] = json!("native-turn");
    turn.handle(
        Event::Notification {
            method: method.to_owned(),
            params,
        },
        Timestamp::from_second(1_782_622_441).unwrap(),
    )
    .into_iter()
    .map(|event| event.encode())
    .collect()
}

#[test]
fn only_structured_async_questions_open_a_message_request() {
    let mut turn = turn();
    let item = json!({
        "type": "agentMessage", "id": "async-question", "phase": "final_answer",
        "delivery": "async", "text": "Pick a color\n- Blue\n- Green",
        "questions": [
            {"title": "Pick a color", "options": ["Blue", "Green"]},
            {"title": "Why?", "options": null}
        ]
    });
    assert!(event(&mut turn, "item/started", json!({"item": item})).is_empty());
    let events = event(&mut turn, "item/completed", json!({"item": item}));
    assert_eq!(events.len(), 3);
    assert_eq!(events[1]["turnItem"]["type"], "user_input_request");
    let questions = &events[1]["turnItem"]["questions"];
    assert_eq!(questions[0]["options"][1]["label"], "Green");
    assert_eq!(questions[1]["options"], json!([]));
    assert_eq!(
        events[1]["turnItem"]["requestId"],
        events[2]["runtimeRequest"]["id"]
    );
    assert_eq!(
        events[2]["runtimeRequest"]["responseCapability"]["type"],
        "message"
    );
    assert!(event(&mut turn, "item/completed", json!({"item": item})).is_empty());

    let mut plain = item;
    plain["id"] = json!("plain");
    plain["questions"] = Value::Null;
    let events = event(&mut turn, "item/completed", json!({"item": plain}));
    assert_eq!(
        events[1]["message"]["text"],
        "Pick a color\n- Blue\n- Green"
    );
    assert_eq!(events[2]["turnItem"]["type"], "assistant_message");
}

#[test]
fn final_text_replaces_deltas_and_prevents_a_late_update() {
    let mut turn = turn();
    let first = event(
        &mut turn,
        "item/agentMessage/delta",
        json!({"itemId":"answer","delta":"For "}),
    );
    let final_text = event(
        &mut turn,
        "item/completed",
        json!({"item": {
            "type":"agentMessage","id":"answer","text":"Final answer","phase":"final_answer"
        }}),
    );
    assert_eq!(first[1]["message"]["id"], final_text[1]["message"]["id"]);
    assert_eq!(
        first[2]["turnItem"]["ordinal"],
        final_text[2]["turnItem"]["ordinal"]
    );
    assert_eq!(final_text[1]["message"]["text"], "Final answer");
    assert_eq!(final_text[2]["turnItem"]["phase"], "final_answer");
    assert!(
        event(
            &mut turn,
            "item/agentMessage/delta",
            json!({"itemId":"answer","delta":"late"})
        )
        .is_empty()
    );
}

#[test]
fn reasoning_parts_keep_distinct_items_and_share_the_native_reference() {
    let mut turn = turn();
    let summary = event(
        &mut turn,
        "item/reasoning/summaryTextDelta",
        json!({"itemId":"reason","delta":"Summary","summaryIndex":0}),
    );
    let content = event(
        &mut turn,
        "item/reasoning/textDelta",
        json!({"itemId":"reason","delta":"Content","contentIndex":0}),
    );
    assert_ne!(summary[1]["turnItem"]["id"], content[1]["turnItem"]["id"]);
    assert_eq!(
        summary[1]["turnItem"]["nativeItemRef"],
        content[1]["turnItem"]["nativeItemRef"]
    );
    assert!(
        summary
            .iter()
            .all(|event| event["type"] != "message.updated")
    );
}

#[test]
fn snapshots_reuse_the_plan_and_a_turn_settles_once() {
    let mut turn = turn();
    let plan = json!({"plan":[{"step":"Run tests","status":"inProgress"}]});
    let first = event(&mut turn, "turn/plan/updated", plan.clone());
    let second = event(&mut turn, "turn/plan/updated", plan);
    assert_eq!(first[1]["plan"]["id"], second[1]["plan"]["id"]);
    assert_eq!(second[1]["plan"]["steps"][0]["status"], "running");
    let draft = event(
        &mut turn,
        "item/plan/delta",
        json!({"itemId":"proposal","delta":"# Plan"}),
    );
    let proposal = event(
        &mut turn,
        "item/completed",
        json!({"item":{"type":"plan","id":"proposal","text":"# Final plan"}}),
    );
    assert_ne!(first[1]["plan"]["id"], draft[1]["plan"]["id"]);
    assert_eq!(draft[1]["plan"]["id"], proposal[1]["plan"]["id"]);
    assert_eq!(proposal[2]["turnItem"]["markdown"], "# Final plan");
    let terminal =
        json!({"turn":{"id":"native-turn","status":"completed","completedAt":1782622442}});
    assert_eq!(
        event(&mut turn, "turn/completed", terminal.clone())[1]["type"],
        "turn.terminal"
    );
    assert!(event(&mut turn, "turn/completed", terminal).is_empty());
}

#[test]
fn a_failed_turn_preserves_the_native_error_message() {
    for (error, class, message) in [
        (
            json!({"message": "The requested model is unavailable."}),
            "provider_error",
            "The requested model is unavailable.",
        ),
        (
            Value::Null,
            "unknown",
            "The turn failed without an error message.",
        ),
        (
            json!({"message": "  "}),
            "unknown",
            "The turn failed without an error message.",
        ),
    ] {
        let events = event(
            &mut turn(),
            "turn/completed",
            json!({"turn": {"id": "native-turn", "status": "failed", "error": error}}),
        );
        assert_eq!(events[1]["type"], "turn.terminal");
        assert_eq!(events[1]["failure"]["class"], class);
        assert_eq!(events[1]["failure"]["message"], message);
    }
}

#[test]
fn a_background_command_keeps_its_item_id_after_settlement() {
    let mut turn = turn();
    let started = event(
        &mut turn,
        "item/started",
        json!({"item":{"type":"commandExecution","id":"command","status":"inProgress","command":"git status --short"}}),
    );
    let item = &started[1]["turnItem"];
    assert_eq!(item["type"], "command_execution");
    assert_eq!(item["status"], "running");
    let _ = event(
        &mut turn,
        "turn/completed",
        json!({"turn":{"id":"native-turn","status":"completed"}}),
    );
    let output = event(
        &mut turn,
        "item/commandExecution/outputDelta",
        json!({"itemId":"command","delta":" M files\n"}),
    );
    assert_eq!(output[0]["type"], "command_output.delta");
    assert_eq!(output[0]["itemId"], item["id"]);
    let completed = event(
        &mut turn,
        "item/completed",
        json!({"item":{"type":"commandExecution","id":"command","status":"completed","command":"git status --short","exitCode":0}}),
    );
    assert_eq!(completed[1]["turnItem"]["id"], item["id"]);
    assert_eq!(completed[1]["turnItem"]["exitCode"], 0);
}

#[test]
fn file_changes_keep_both_paths_of_a_move() {
    let mut turn = turn();
    let events = event(
        &mut turn,
        "item/completed",
        json!({"item":{"type":"fileChange","id":"edits","status":"completed","changes":[
            {"path":"old.txt","kind":{"type":"update","move_path":"new.txt"},"diff":"@@ -1 +1 @@\n-old\n+new\n"},
            {"path":"add.txt","kind":{"type":"add"},"diff":"new file"}
        ]}}),
    );
    let item = &events[1]["turnItem"];
    assert_eq!(item["changes"][0]["oldPath"], "old.txt");
    assert_eq!(item["changes"][0]["path"], "new.txt");
    assert!(
        item["diffStr"]
            .as_str()
            .unwrap()
            .contains("+new file\n\\ No newline at end of file\n")
    );
}

#[test]
fn mcp_sign_in_notice_belongs_to_the_current_thread_and_run() {
    let mut turn = turn();
    let now = Timestamp::from_second(1_782_622_441).unwrap();
    let notice = turn
        .mcp_startup_notice("example", McpStartupFailure::SignIn, now)
        .encode();
    let item = &notice["turnItem"];
    assert_eq!(item["type"], "system_notice");
    assert_eq!(item["threadId"], "thread");
    assert_eq!(item["runId"], "run");
    assert_eq!(item["nodeId"], "root");
    assert_eq!(item["mcpSignIn"]["server"], "example");
    let general = turn
        .mcp_startup_notice("elsewhere", McpStartupFailure::Other, now)
        .encode();
    assert!(general["turnItem"].get("mcpSignIn").is_none());
    // Each notice names its server and kind, which the user can hide it by.
    assert_eq!(item["mcpStartup"]["server"], "example");
    assert_eq!(item["mcpStartup"]["failure"], "signIn");
    assert_eq!(general["turnItem"]["mcpStartup"]["failure"], "other");
}

fn limited(message: &str) -> Value {
    json!({ "message": message, "codexErrorInfo": {
        "responseTooManyFailedAttempts": { "httpStatusCode": 429 },
    }})
}

#[test]
fn a_retried_request_keeps_one_row_until_the_turn_fails_with_its_limit() {
    let mut turn = turn();
    let notice = |message: &str| json!({ "willRetry": true, "error": limited(message) });
    let first = event(&mut turn, "error", notice("Reconnecting... 1/5"));
    let second = event(&mut turn, "error", notice("Reconnecting... 2/5"));
    let row = &second[0]["turnItem"];
    assert_eq!(row["id"], first[0]["turnItem"]["id"]);
    assert_eq!(row["status"], "running");
    assert_eq!(row["failure"]["class"], "usage_limit");
    assert_eq!(
        (&row["retry"]["attempt"], &row["retry"]["maxAttempts"]),
        (&json!(2), &json!(5))
    );
    let ended = event(
        &mut turn,
        "turn/completed",
        json!({"turn": {"id": "native-turn", "status": "failed", "error": limited("Giving up.")}}),
    );
    let terminal = &ended[1];
    assert_eq!(terminal["type"], "turn.terminal");
    assert_eq!(terminal["failure"]["class"], "usage_limit");
    assert_eq!(terminal["failureItemOrdinal"], row["ordinal"]);
    assert_eq!(terminal["retry"], row["retry"]);
    assert_eq!(terminal["retryStartedAt"], row["startedAt"]);
}

#[test]
fn a_retry_recovers_once_the_model_answers_and_stops_with_the_turn() {
    let mut turn = turn();
    let notice = json!({ "willRetry": true, "error": {
        "message": "Reconnecting...",
        "codexErrorInfo": { "responseStreamDisconnected": { "httpStatusCode": null } },
    }});
    let retrying = event(&mut turn, "error", notice.clone());
    assert_eq!(
        retrying[0]["turnItem"]["failure"]["class"],
        "transport_error"
    );
    // A command that ends while Codex retries is local, and proves nothing.
    let command = json!({"item": {"type": "commandExecution", "id": "c", "status": "completed"}});
    let local = event(&mut turn, "item/completed", command);
    assert!(
        local
            .iter()
            .all(|event| event["turnItem"]["type"] != "error")
    );
    let answered = event(
        &mut turn,
        "item/agentMessage/delta",
        json!({"itemId": "answer", "delta": "Hi"}),
    );
    assert_eq!(answered[0]["turnItem"]["status"], "completed");
    assert_eq!(answered[0]["turnItem"]["id"], retrying[0]["turnItem"]["id"]);

    // The next retry gets a row of its own, which the person's stop ends.
    let again = event(&mut turn, "error", notice);
    assert_ne!(again[0]["turnItem"]["id"], retrying[0]["turnItem"]["id"]);
    let stopped = event(
        &mut turn,
        "turn/completed",
        json!({"turn": {"id": "native-turn", "status": "interrupted"}}),
    );
    assert_eq!(stopped[1]["turnItem"]["id"], again[0]["turnItem"]["id"]);
    assert_eq!(stopped[1]["turnItem"]["status"], "interrupted");
    assert!(stopped[2]["failure"].is_null());
}
