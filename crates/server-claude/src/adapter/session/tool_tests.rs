//! Tool calls on a scripted SDK: the rows Claude's calls show as and how they end.

use serde_json::{Value, json};

use super::tests::harness;
use super::turn_tests::{of_type, prompt, success, turn_input, until_terminal};

fn tool_use(id: &str, name: &str, input: Value) -> Value {
    json!({
        "type": "assistant",
        "uuid": format!("assistant-{id}"),
        "parent_tool_use_id": null,
        "message": { "id": format!("msg-{id}"), "model": "claude-opus-5-5", "content": [
            { "type": "tool_use", "id": id, "name": name, "input": input },
        ] },
    })
}

fn tool_result(id: &str, content: Value, is_error: bool, structured: Option<Value>) -> Value {
    let mut frame = json!({
        "type": "user",
        "parent_tool_use_id": null,
        "message": { "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": id, "content": content, "is_error": is_error },
        ] },
    });
    if let Some(structured) = structured {
        frame["tool_use_result"] = structured;
    }
    frame
}

/// The last update of each tool item, by its native id.
fn tool_items(events: &[Value]) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    for event in of_type(events, "turn_item.updated") {
        let item = &event["turnItem"];
        if !matches!(
            item["type"].as_str(),
            Some("command_execution" | "file_change" | "dynamic_tool" | "web_search")
        ) {
            continue;
        }
        items.retain(|known| known["id"] != item["id"]);
        items.push(item.clone());
    }
    items
}

#[tokio::test]
async fn a_command_runs_and_completes_with_its_output() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "build"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(tool_use(
            "tool-1",
            "Bash",
            json!({ "command": "cargo build" }),
        ))
        .unwrap();
    query
        .emit(tool_result(
            "tool-1",
            json!("Finished"),
            false,
            Some(json!({ "stdout": "Finished", "stderr": "" })),
        ))
        .unwrap();
    query.emit(success("Built.")).unwrap();
    let events = until_terminal(&mut harness.events).await;

    let started = of_type(&events, "turn_item.updated")
        .into_iter()
        .find(|event| event["turnItem"]["type"] == "command_execution")
        .unwrap();
    assert_eq!(started["turnItem"]["status"], "running");
    assert_eq!(started["turnItem"]["input"], "cargo build");
    let items = tool_items(&events);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["status"], "completed");
    assert_eq!(items[0]["output"], "Finished");
    assert_eq!(items[0]["ordinal"], 101);
}

#[tokio::test]
async fn a_read_is_titled_by_its_file_and_a_failed_call_fails() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "read"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(tool_use(
            "tool-1",
            "Read",
            json!({ "file_path": "/work/src/main.rs" }),
        ))
        .unwrap();
    query
        .emit(tool_result("tool-1", json!("No such file"), true, None))
        .unwrap();
    query.emit(success("It is missing.")).unwrap();
    let events = until_terminal(&mut harness.events).await;
    let items = tool_items(&events);
    assert_eq!(items[0]["type"], "dynamic_tool");
    assert_eq!(items[0]["title"], "Read /work/src/main.rs");
    assert_eq!(items[0]["status"], "failed");
}

#[tokio::test]
async fn calls_a_turn_leaves_open_end_with_it() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "go"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(tool_use(
            "tool-1",
            "Edit",
            json!({ "file_path": "/work/a.rs" }),
        ))
        .unwrap();
    query.emit(success("Done.")).unwrap();
    let events = until_terminal(&mut harness.events).await;
    let items = tool_items(&events);
    assert_eq!(items[0]["type"], "file_change");
    assert_eq!(items[0]["fileName"], "/work/a.rs");
    // Never answered by a completed turn, so it failed.
    assert_eq!(items[0]["status"], "failed");
}

#[tokio::test]
async fn a_call_refused_by_a_stop_is_interrupted() {
    let mut harness = harness();
    harness
        .session
        .start_turn(turn_input("a1", "go"))
        .await
        .unwrap();
    prompt(&harness, 0).await;
    let query = harness.sdk.query(0).unwrap();
    query
        .emit(tool_use(
            "tool-1",
            "Bash",
            json!({ "command": "sleep 100" }),
        ))
        .unwrap();
    // Wait for the call to start before stopping.
    while harness
        .session
        .lock()
        .active_turn
        .as_ref()
        .is_none_or(|turn| turn.tool_calls.is_empty())
    {
        tokio::task::yield_now().await;
    }
    harness
        .session
        .lock()
        .active_turn
        .as_mut()
        .unwrap()
        .interrupted = true;
    let mut refused = tool_result(
        "tool-1",
        json!("The user doesn't want to proceed with this tool use."),
        true,
        None,
    );
    refused["tool_result_meta"] =
        json!([{ "id": "tool-1", "non_execution_kind": "user-rejected" }]);
    query.emit(refused).unwrap();
    query.emit(json!({ "type": "result", "subtype": "error_during_execution", "errors": ["interrupted"], "uuid": "r" })).unwrap();
    let events = until_terminal(&mut harness.events).await;
    let items = tool_items(&events);
    assert_eq!(items[0]["status"], "interrupted");
    assert_eq!(items[0]["toolNonExecutionKind"], "user-rejected");
    assert_eq!(events.last().unwrap()["status"], "interrupted");
}
