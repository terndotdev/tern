use super::*;

fn turn() -> Turn {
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
    for (error, expected) in [
        (
            json!({"message": "The requested model is unavailable."}),
            "The requested model is unavailable.",
        ),
        (Value::Null, "Codex turn failed."),
        (json!({"message": "  "}), "Codex turn failed."),
    ] {
        let events = event(
            &mut turn(),
            "turn/completed",
            json!({"turn": {"id": "native-turn", "status": "failed", "error": error}}),
        );
        assert_eq!(events[1]["type"], "turn.terminal");
        assert_eq!(events[1]["failure"]["message"], expected);
    }
}
