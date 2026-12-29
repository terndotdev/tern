//! A message with a context link and a text the Markdown parser panics on: the agent gets it, and
//! its turn ends. The panic once ended the start of the turn, so the message was lost and its
//! thread stayed at running (#1689).

use std::time::Duration;

use serde_json::json;
use tern_server_wire::Answer;

use crate::common::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const THREAD: &str = "open-code";
/// The server parses it to find the code block, and panics on the line under the link's address.
const NOTES: &str = "```\ncargo test\n```\n\n[docs]: https://x.dev\n===\nNotes\n---";

#[tokio::test(flavor = "multi_thread")]
async fn a_message_the_markdown_parser_panics_on_reaches_the_agent() -> TestResult {
    let (_scratch, home) = scratch()?;
    let work = home.join("work");
    std::fs::create_dir_all(&work)?;
    let (own, address) = start_own(&home).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    let project = json!({
        "type": "project.create", "commandId": "c-p", "projectId": "p-main", "title": "Work",
        "workspaceRoot": work,
    });
    let mut thread = replay::create_thread(THREAD, "");
    thread["modelSelection"] = fake_provider::selection();
    let mut message = replay::message(THREAD, 0);
    message["text"] = json!(format!(
        "Follow [README.md](tern-context://v1/mention/readme):\n\n{NOTES}"
    ));
    message["context"] = json!({ "version": 1, "records": [{
        "version": 1, "contextId": "readme", "label": "README.md", "kind": "mention",
        "path": "README.md",
    }] });
    for (id, method, input) in [
        (1, "projects.mutate", project),
        (2, DISPATCH, thread),
        (3, DISPATCH, message),
    ] {
        let answer = call(&mut socket, id, method, &input).await?;
        assert_eq!(answer["_tag"], "Success", "{answer}");
    }
    let turn = tokio::time::timeout(Duration::from_secs(15), turns.recv())
        .await
        .map_err(|_| "the message did not reach the agent")?
        .ok_or("no fake provider")?;
    let text = turn.input["message"]["text"].as_str().unwrap_or_default();
    let sent = format!("Follow [Mention: README.md; ref=readme]:\n\n{NOTES}\n\n<tern_context");
    assert!(text.starts_with(&sent), "{text}");
    turn.answer("Done.").await?;
    let waited = own
        .threads
        .wait(&json!({ "projectId": "p-main", "threadId": THREAD, "timeoutMs": 10_000 }))
        .await;
    let Answer::Exit(Ok(waited)) = waited else {
        return Err(format!("the thread was not waited for: {waited:?}").into());
    };
    assert_eq!(waited["run"]["status"], "completed", "{waited}");
    Ok(())
}
