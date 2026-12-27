//! A thread whose worktree is not on this computer, as after a backup file brought it from
//! another one: its turn says which folder is missing and what to do, and goes on once the folder
//! is there.

use std::time::Duration;

use serde_json::{Value, json};
use tern_server_wire::Answer;

use crate::common::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const THREAD: &str = "left-behind";

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_names_the_worktree_that_is_not_there_and_goes_on_once_it_is() -> TestResult {
    let (_scratch, home) = scratch()?;
    let (work, tree) = (home.join("work"), home.join("trees").join("fix-login"));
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
    thread["worktreePath"] = json!(tree);
    thread["branch"] = json!("fix/login");
    for (id, method, input) in [
        (1, "projects.mutate", project),
        (2, DISPATCH, thread),
        (3, DISPATCH, replay::message(THREAD, 0)),
    ] {
        let answer = call(&mut socket, id, method, &input).await?;
        assert_eq!(answer["_tag"], "Success", "{answer}");
    }
    let waited = own
        .threads
        .wait(&json!({ "projectId": "p-main", "threadId": THREAD, "timeoutMs": 10_000 }))
        .await;
    let Answer::Exit(Ok(waited)) = waited else {
        return Err(format!("the thread was not waited for: {waited:?}").into());
    };
    assert_eq!(waited["run"]["status"], "failed", "{waited}");
    let message = waited["run"]["failure"]["message"]
        .as_str()
        .unwrap_or_default();
    for named in [&*tree.display().to_string(), "fix/login", "Git worktree"] {
        assert!(message.contains(named), "{named} in {message}");
    }
    // No agent was started for it.
    assert!(turns.try_recv().is_err());

    std::fs::create_dir_all(&tree)?;
    let answer = call(&mut socket, 4, DISPATCH, &replay::message(THREAD, 1)).await?;
    assert_eq!(answer["_tag"], "Success", "{answer}");
    let turn = tokio::time::timeout(Duration::from_secs(15), turns.recv())
        .await
        .map_err(|_| "no turn started once the folder was there")?
        .ok_or("no fake provider")?;
    let cwd: &Value = &turn.input["runtimePolicy"]["cwd"];
    assert_eq!(cwd, &json!(tree));
    turn.answer("Done.").await
}
