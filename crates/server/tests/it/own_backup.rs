//! Exporting on own mode: tern's app asks over its socket while the server runs, once the agents
//! are done, and no other client may.

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tern_protocol::backup::*;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::common::fake_provider::Turn;
use crate::common::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const THREAD: &str = "moved";

async fn succeed(socket: &mut Socket, id: u64, method: &str, input: Value) -> TestResult<Value> {
    let exit = call(socket, id, method, &input).await?;
    if exit["_tag"] != "Success" {
        return Err(format!("{method} failed: {exit}").into());
    }
    Ok(exit["value"].clone())
}

/// Sends `text` to the thread, and gives the turn an agent starts with it.
async fn say(
    socket: &mut Socket,
    turns: &mut UnboundedReceiver<Turn>,
    index: usize,
    text: &str,
) -> TestResult<Turn> {
    let mut message = replay::message(THREAD, index);
    message["text"] = json!(text);
    succeed(socket, 100 + index as u64, DISPATCH, message).await?;
    let turn = tokio::time::timeout(Duration::from_secs(15), turns.recv()).await;
    Ok(turn
        .map_err(|_| format!("no turn started for message {index}"))?
        .ok_or("no fake provider")?)
}

fn folders(home: &Path) -> BackupFolders {
    let folder = home.join("tern").display().to_string();
    BackupFolders {
        config: folder.clone(),
        data: folder,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_terns_app_exports_and_only_between_turns() -> TestResult {
    let (_al, al) = scratch()?;
    let file = al.join("al.tern-backup").display().to_string();
    let base = al.join("tern/server");
    std::fs::create_dir_all(al.join("work"))?;
    std::fs::create_dir_all(&base)?;
    let (own, address) = start_own_with(&base, scratch_tools(&al)).await?;
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    let project = json!({
        "type": "project.create", "commandId": "c-p", "projectId": "p-main", "title": "Work",
        "workspaceRoot": al.join("work"),
    });
    succeed(&mut socket, 1, "projects.mutate", project).await?;
    let mut thread = replay::create_thread(THREAD, "");
    thread["modelSelection"] = fake_provider::selection();
    succeed(&mut socket, 2, DISPATCH, thread).await?;
    let asked = format!(
        "Which cache does {} use?",
        al.join("work/main.rs").display()
    );
    let turn = say(&mut socket, &mut turns, 1, &asked).await?;

    // Another client may not, and the app waits for the agent.
    let export = json!(BackupExportInput {
        path: file.clone(),
        folders: folders(&al),
        sections: vec![BackupSection::Chats],
        agents: Vec::new(),
    });
    let refused = call(&mut socket, 3, EXPORT_BACKUP, &export).await?;
    assert!(refused.to_string().contains("notAllowed"), "{refused}");
    let session = own
        .access
        .issue_app_session(jiff::Timestamp::now().as_millisecond());
    let session = session.map_err(|error| format!("issue the app's session: {error:?}"))?;
    let (at, _) = address.split_once('#').ok_or("no session in the address")?;
    let mut app = connect(at, &session.token).await?;
    let refused = call(&mut app, 1, EXPORT_BACKUP, &export).await?;
    assert!(refused.to_string().contains("running"), "{refused}");
    turn.answer("It uses the cobalt cache.").await?;
    let database = base.join("userdata/statev2.sqlite");
    replay::settle(&database, THREAD, 1).await;
    replay::effects_done(&database, THREAD).await;
    let exported = succeed(&mut app, 2, EXPORT_BACKUP, export).await?;
    assert_eq!(exported["bytes"], std::fs::metadata(&file)?.len());
    Ok(())
}
