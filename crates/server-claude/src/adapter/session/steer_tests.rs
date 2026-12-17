//! Steering and the prompt echo on a scripted SDK.

use serde_json::{Value, json};
use tern_server_provider::ids;

use super::tests::harness;
use super::turn_tests::{of_type, prompt, turn_input, until_terminal};
use crate::pipe::fake::Sent;

fn steer_input(message_id: &str, text: &str) -> Value {
    json!({
        "providerThread": { "id": "provider-thread-1" },
        "providerTurnId": ids::provider_turn("claudeAgent", "turn:a1"),
        "message": { "messageId": message_id, "text": text, "attachments": [] },
    })
}

fn result(uuid: &str, echoes: &[&str], output_tokens: u64) -> Value {
    json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": "",
        "uuid": uuid,
        "user_message_uuids": echoes,
        "usage": { "input_tokens": 1, "output_tokens": output_tokens },
    })
}

fn steer_statuses(events: &[Value]) -> Vec<String> {
    of_type(events, "steer.updated")
        .iter()
        .map(|event| event["status"].as_str().unwrap().to_owned())
        .collect()
}

/// The tokens the turn ended with, which tell the results that ended it apart.
fn final_usage(events: &[Value]) -> (Option<u64>, Option<u64>) {
    let turns = of_type(events, "provider_turn.updated");
    let usage = &turns.last().expect("the turn's end")["providerTurn"]["turnTokenUsage"];
    (
        usage["inputTokens"].as_u64(),
        usage["outputTokens"].as_u64(),
    )
}

#[tokio::test]
async fn a_steer_read_after_a_result_continues_the_turn_to_its_own_result() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    let first = prompt(&harness, 0).await;
    let prompt_uuid = first["uuid"].as_str().unwrap().to_owned();
    harness
        .session
        .steer_turn(steer_input("m2", "also this"))
        .await
        .unwrap();
    let sent = harness.sdk.query(0).unwrap().wait_sent(2).await.unwrap();
    let Sent::Input(steer) = &sent[1] else {
        panic!("a steer");
    };
    assert_eq!(steer["priority"], "next");
    let steer_uuid = steer["uuid"].as_str().unwrap().to_owned();

    let query = harness.sdk.query(0).unwrap();
    // Claude finishes the prompt's native turn with the steer still unread: the turn goes on.
    query.emit(result("r1", &[&prompt_uuid], 5)).unwrap();
    // Then it starts on the steer, and its result ends the turn.
    query
        .emit(
            json!({ "type": "command_lifecycle", "command_uuid": steer_uuid, "state": "started" }),
        )
        .unwrap();
    query.emit(result("r2", &[&steer_uuid], 7)).unwrap();
    let events = until_terminal(&mut harness.events).await;
    assert_eq!(steer_statuses(&events), ["pending", "completed"]);
    // Both results count, so the turn did not end on the first one.
    assert_eq!(final_usage(&events), (Some(2), Some(12)));
    assert_eq!(events.last().unwrap()["status"], "completed");
}

#[tokio::test]
async fn a_result_for_another_turn_does_not_end_this_one() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    let first = prompt(&harness, 0).await;
    let prompt_uuid = first["uuid"].as_str().unwrap().to_owned();
    let query = harness.sdk.query(0).unwrap();
    // A wake Claude was answering before the prompt went in.
    query
        .emit(json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": "the wake's reply",
            "uuid": "r-wake",
            "num_turns": 1,
            "user_message_uuids": ["someone-else"],
            "usage": { "input_tokens": 20, "output_tokens": 30 },
        }))
        .unwrap();
    query.emit(result("r1", &[&prompt_uuid], 3)).unwrap();
    let events = until_terminal(&mut harness.events).await;
    // The prompt's own result ended the turn, not the wake's.
    assert_eq!(final_usage(&events), (Some(1), Some(3)));
    let messages = of_type(&events, "message.updated");
    assert!(
        messages
            .iter()
            .all(|message| message["message"]["text"] != "the wake's reply")
    );
}

#[tokio::test]
async fn a_stop_cancels_an_unread_steer_and_says_so() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "one"))
        .await
        .unwrap();
    let first = prompt(&harness, 0).await;
    let prompt_uuid = first["uuid"].as_str().unwrap().to_owned();
    let query = harness.sdk.query(0).unwrap();
    // An early echo shows this CLI echoes prompts.
    query
        .emit(json!({
            "type": "stream_event",
            "parent_tool_use_id": null,
            "user_message_uuid": prompt_uuid,
            "event": { "type": "message_start", "message": { "id": "msg-1", "usage": {} } },
        }))
        .unwrap();
    harness
        .session
        .steer_turn(steer_input("m2", "wait"))
        .await
        .unwrap();
    harness
        .session
        .interrupt_turn(json!({
            "providerThread": { "id": "provider-thread-1" },
            "providerTurnId": ids::provider_turn("claudeAgent", "turn:a1"),
        }))
        .await
        .unwrap();
    let events = until_terminal(&mut harness.events).await;
    assert_eq!(steer_statuses(&events), ["pending", "cancelled"]);
    let notice = of_type(&events, "turn_item.updated")
        .into_iter()
        .find(|event| event["turnItem"]["title"] == "Steer delivery not confirmed")
        .expect("the notice");
    assert!(
        notice["turnItem"]["message"]
            .as_str()
            .unwrap()
            .ends_with("\"wait\"")
    );
    assert_eq!(events.last().unwrap()["status"], "interrupted");
}
