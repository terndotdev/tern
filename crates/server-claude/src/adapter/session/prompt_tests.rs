//! What a prompt carries to Claude, on a scripted SDK: its images within the session's
//! attachment budget, the app notes Claude has not seen, and the skill it names.

use serde_json::{Value, json};

use super::tests::harness;
use super::turn_tests::{of_type, prompt, success, turn_input, until_terminal};

/// A one-pixel PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0,
    1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89,
];

fn content(prompt: &Value) -> &Value {
    &prompt["message"]["content"]
}

#[tokio::test]
async fn an_image_goes_to_claude_and_the_thread_records_what_it_keeps() {
    let mut harness = harness();
    let attachments = harness.home.path().join("attachments");
    std::fs::create_dir_all(&attachments).unwrap();
    std::fs::write(attachments.join("image-1"), PNG).unwrap();
    let mut input = turn_input("a1", "What is this?");
    input["message"]["attachments"] = json!([{
        "type": "image", "id": "image-1", "name": "dot.png", "mimeType": "image/jpeg", "sizeBytes": PNG.len(),
    }]);
    harness.session.start_turn(input).await.unwrap();
    let sent = prompt(&harness, 0).await;
    let blocks = content(&sent).as_array().unwrap();
    // The image's own bytes say what it is.
    assert_eq!(blocks[0]["type"], "image");
    assert_eq!(blocks[0]["source"]["media_type"], "image/png");
    let text = blocks[1]["text"].as_str().unwrap();
    assert!(text.starts_with("What is this?\n\n[Attached image \"dot.png\" is saved at: "));

    harness
        .sdk
        .query(0)
        .unwrap()
        .emit(success("A dot."))
        .unwrap();
    let events = until_terminal(&mut harness.events).await;
    let threads = of_type(&events, "provider_thread.updated");
    let budget =
        &threads.last().unwrap()["providerThread"]["nativeMetadata"]["claudeAttachmentBudget"];
    assert_eq!(budget["pagesUsed"], 0);
    assert!(budget["bytesUsed"].as_i64().unwrap() > PNG.len() as i64);
}

#[tokio::test]
async fn the_budget_is_recorded_before_anything_claude_answers() {
    let mut harness = harness();
    // Node has not answered the send yet when Claude's reply comes in.
    harness.sdk.hold_inputs().unwrap();
    let session = harness.session.clone();
    let sending = tokio::spawn(async move { session.start_turn(turn_input("a1", "hi")).await });
    harness.sdk.wait_started(1).await.unwrap();
    prompt(&harness, 0).await;
    harness
        .sdk
        .query(0)
        .unwrap()
        .emit(success("Hello."))
        .unwrap();
    let events = until_terminal(&mut harness.events).await;

    let recorded = events
        .iter()
        .position(|event| {
            event["type"] == "provider_thread.updated"
                && event["providerThread"]["nativeMetadata"]["claudeAttachmentBudget"].is_object()
        })
        .expect("the budget is recorded before the turn ends");
    let answered = events
        .iter()
        .position(|event| {
            event["type"] == "provider_turn.updated" && event["providerTurn"]["status"] != "running"
        })
        .expect("the reply ends the provider turn");
    assert!(
        recorded < answered,
        "recorded at {recorded}, answered at {answered}"
    );
    assert_eq!(
        events[recorded]["providerThread"]["status"], "active",
        "recorded while the turn runs"
    );

    // Once the send is answered, the budget is not recorded again over what the turn left.
    harness.sdk.answer_inputs().unwrap();
    sending.await.unwrap().unwrap();
    while let Ok(Some(event)) =
        tokio::time::timeout(std::time::Duration::from_millis(200), harness.events.recv()).await
    {
        if let tern_server_provider::event::SessionEvent::Event { event, .. } = event {
            assert_ne!(event["type"], "provider_thread.updated", "{event}");
        }
    }
}

#[tokio::test]
async fn app_notes_go_once_until_they_change() {
    let mut harness = harness();
    let mut first = turn_input("a1", "hi");
    first["appContext"] = json!([{ "key": "board", "text": "3 open cards" }]);
    harness.session.start_turn(first.clone()).await.unwrap();
    let sent = prompt(&harness, 0).await;
    assert_eq!(
        content(&sent),
        &json!([
            { "type": "text", "text": "<external_board>3 open cards</external_board>" },
            { "type": "text", "text": "hi" },
        ])
    );
    harness
        .sdk
        .query(0)
        .unwrap()
        .emit(success("Hello."))
        .unwrap();
    until_terminal(&mut harness.events).await;

    // Claude holds the note now; the same note is not sent again.
    let mut second = first.clone();
    second["attemptId"] = json!("a2");
    second["runId"] = json!("run-a2");
    second["providerTurnOrdinal"] = json!(2);
    second["message"]["text"] = json!("again");
    harness.session.start_turn(second.clone()).await.unwrap();
    let sent = harness.sdk.query(0).unwrap().wait_sent(2).await.unwrap();
    let crate::pipe::fake::Sent::Input(again) = &sent[1] else {
        panic!("a prompt");
    };
    assert_eq!(content(again), "again");
    harness
        .sdk
        .query(0)
        .unwrap()
        .emit(success("Hello again."))
        .unwrap();
    until_terminal(&mut harness.events).await;

    // A changed note goes again.
    let mut third = second;
    third["attemptId"] = json!("a3");
    third["runId"] = json!("run-a3");
    third["providerTurnOrdinal"] = json!(3);
    third["appContext"] = json!([{ "key": "board", "text": "4 open cards" }]);
    harness.session.start_turn(third).await.unwrap();
    let sent = harness.sdk.query(0).unwrap().wait_sent(3).await.unwrap();
    let crate::pipe::fake::Sent::Input(changed) = &sent[2] else {
        panic!("a prompt");
    };
    assert_eq!(
        content(changed)[0]["text"],
        "<external_board>4 open cards</external_board>"
    );
}

#[tokio::test]
async fn a_named_skill_runs_from_the_last_text_block() {
    let harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "Please $review the parser"))
        .await
        .unwrap();
    let sent = prompt(&harness, 0).await;
    assert_eq!(
        content(&sent),
        &json!([
            { "type": "text", "text": "Please /review the parser" },
            { "type": "text", "text": "/review the parser" },
        ])
    );
}
