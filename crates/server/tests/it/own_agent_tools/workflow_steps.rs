//! What a workflow step's agent gets from tern's tools: no other step's thread, and nothing that
//! changes or sends something while the step only reads.

use tern_server_scheduled::workflows::NewRun;
use tern_server_scheduled::workflows::templates::second_opinion;

use super::*;
use crate::common::fake_provider::Turn;

const PROJECT: &str = "p-main";
const ANSWER: &str = "Use the cobalt cache.";

async fn agent(own: &Own, port: u16, thread: &str) -> TestResult<McpClient> {
    let (token, _) = own
        .turns
        .mcp
        .issue(thread, fake_provider::INSTANCE, false, false, false);
    let mut client = McpClient::new(port, &token);
    client.open().await?;
    Ok(client)
}

/// The threads a tool's answer lists under `key`.
fn listed<'a>(response: &'a Value, key: &str) -> Vec<&'a str> {
    let rows = success(response)[key].as_array().into_iter().flatten();
    rows.filter_map(|row| row["threadId"].as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_that_answers_cannot_read_the_other_answer_or_change_anything() -> TestResult {
    let base = tempfile::tempdir()?;
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut turn = async || -> TestResult<Turn> {
        let turn = tokio::time::timeout(Duration::from_secs(15), turns.recv()).await;
        Ok(turn
            .map_err(|_| "no turn started")?
            .ok_or("no fake provider")?)
    };
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), PROJECT, "Workflow fixture").await?;
    dispatch(&mut socket, thread("person", PROJECT, "A person's thread")).await?;
    own.workflows.set_enabled(true);
    let model = fake_provider::selection();
    let run = NewRun {
        workflow: second_opinion::WORKFLOW.to_owned(),
        version: 1,
        idempotency_key: "one".to_owned(),
        title: "Cache".to_owned(),
        input: json!({
            "project": PROJECT, "question": "Which cache?", "firstModel": model,
            "secondModel": model, "comparisonModel": model,
        }),
        subject: None,
    };
    own.workflows.start(run).await?;
    let (answering, answered) = (turn().await?, turn().await?);
    let other = answered.thread.clone();
    let changes = own.db.changes();
    answered.answer(ANSWER).await?;
    wait_for_shell(&own, changes, &other, |shell| {
        shell["activeRunId"].is_null()
    })
    .await?;

    let port = port(&address)?;
    let mut step = agent(&own, port, &answering.thread).await?;
    let list = json!({ "limit": 100 });
    let threads = step.invoke("tern_thread_list", list.clone(), &[]).await?;
    let threads = listed(&threads, "threads").len();
    assert_eq!(threads, 2, "its own and the person's");
    let search = json!({ "query": "cobalt" });
    let found = step
        .invoke("tern_thread_search", search.clone(), &[])
        .await?;
    assert!(listed(&found, "matches").is_empty(), "{found}");
    let search_title = json!({ "query": "Cache" });
    let found = step.invoke("tern_thread_search", search_title, &[]).await?;
    assert_eq!(listed(&found, "matches"), [answering.thread.as_str()]);
    let named = json!({ "threadId": other });
    for tool in ["tern_thread_read", "tern_thread_wait"] {
        let refused = step.invoke(tool, named.clone(), &[]).await?;
        let refused = refusal(&refused)?;
        assert_eq!(refused["code"], "thread_not_found", "{tool}: {refused}");
    }

    // An agent a person talks to still reads any thread.
    let mut person = agent(&own, port, "person").await?;
    let threads = person.invoke("tern_thread_list", list, &[]).await?;
    assert_eq!(listed(&threads, "threads").len(), 3);
    let found = person.invoke("tern_thread_search", search, &[]).await?;
    assert_eq!(listed(&found, "matches"), [other.as_str()]);
    let read = person.invoke("tern_thread_read", named, &[]).await?;
    assert!(success(&read).to_string().contains(ANSWER), "{read}");

    // Nor does it read the run, which has both answers.
    for (tool, input) in [
        ("list_workflow_runs", json!({ "allThreads": true })),
        (
            "start_workflow",
            json!({ "workflow": second_opinion::WORKFLOW }),
        ),
    ] {
        let refused = refusal(&step.invoke(tool, input, &[]).await?)?;
        let message = refused["message"].as_str().unwrap_or_default();
        assert!(message.contains("nor start workflow runs"), "{message}");
    }

    // What goes out or changes something is refused before it is tried, a deferred call too.
    let rename = json!({ "action": "rename", "title": "Mine" });
    let comment = json!({ "url": "https://github.com/a/b/issues/1", "body": "Use cobalt." });
    let work = json!({ "message": "Add the cache.", "title": "Cache" });
    let deferred = json!({ "name": "comment_on_issue", "arguments": comment });
    let proxy = [("tern-tool-exposure", "deferred-proxy")];
    for (tool, input, headers) in [
        ("comment_on_issue", comment, &[][..]),
        ("tern_thread_launch", work, &[]),
        ("tern_thread_update", rename, &[]),
        ("tool_call", deferred, &proxy),
    ] {
        let refused = step.invoke(tool, input, headers).await?;
        let refused = refusal(&refused)?;
        assert_eq!(refused["code"], "capability_denied", "{tool}: {refused}");
        let message = refused["message"].as_str().unwrap_or_default();
        assert!(message.contains("only reads"), "{tool}: {message}");
    }
    Ok(())
}
