//! Moving a thread to another computer on own mode: tern's app exports over its socket while the
//! server runs, another home imports the file, and the thread goes on there knowing what was
//! said, though the agent's own session stayed behind.

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tern_protocol::backup::*;
use tern_server::own::Own;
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
async fn a_thread_goes_on_on_another_computer_knowing_what_was_said() -> TestResult {
    let ((_al, al), (_bo, bo)) = (scratch()?, scratch()?);
    let chats = vec![BackupSection::Chats];
    let file = al.join("al.tern-backup").display().to_string();
    for home in [&al, &bo] {
        std::fs::create_dir_all(home.join("work"))?;
        std::fs::create_dir_all(home.join("tern/server"))?;
    }
    let base = al.join("tern/server");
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
        sections: chats.clone(),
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
    succeed(&mut app, 2, EXPORT_BACKUP, export).await?;

    let base = bo.join("tern/server");
    let taking_in = {
        let own = Own::open_with(&base, &base, scratch_tools(&bo))?;
        let folders = folders(&bo);
        let input = BackupInspectInput {
            path: file,
            folders,
        };
        let preview = own
            .backup
            .inspect(&input)
            .map_err(|failure| failure.message)?;
        assert_eq!(
            preview.incoming,
            BackupContents {
                projects: 1,
                threads: 1
            }
        );
        let input = BackupImportInput {
            import_id: preview.import_id,
            sections: chats,
            agents: Vec::new(),
            projects: Vec::new(),
            replaces: Vec::new(),
        };
        own.backup
            .import(&input)
            .map_err(|failure| failure.message)?;
        assert!(base.join(STAGED_IMPORT).is_file());
        // The app starts again while its old server is still ending.
        tokio::process::Command::new(env!("CARGO_BIN_EXE_tern-server"))
            .arg("take-in-import")
            .arg(&base)
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?
    };
    // It waits up to ten seconds for the server before it. One that takes longer is killed.
    let taken = tokio::time::timeout(Duration::from_secs(30), taking_in.wait_with_output())
        .await
        .map_err(|_| "the import was not taken in in time")??;
    assert!(taken.status.success(), "{taken:?}");
    let taken: BackupLastImport = serde_json::from_slice(&taken.stdout)?;
    assert!(!base.join(STAGED_IMPORT).exists());
    let (own, address) = start_own_with(&base, scratch_tools(&bo)).await?;
    assert_eq!(own.backup.last_import(), taken);
    let outcome = own
        .backup
        .last_import()
        .outcome
        .ok_or("nothing was imported")?;
    assert_eq!(outcome.error, None);
    let mut turns = fake_provider::controlled(&own);
    let mut socket = open(&address).await?;
    let turn = say(&mut socket, &mut turns, 2, "And its size?").await?;
    let told = turn.input["message"].to_string();
    assert!(told.contains("And its size?"), "{told}");
    assert!(told.contains("cobalt cache"), "{told}");
    let moved = format!("{}", json!(bo.join("work/main.rs"))).replace('"', "");
    assert!(told.contains(&moved), "{told}");
    let work = bo.join("work").display().to_string();
    assert_eq!(turn.input["runtimePolicy"]["cwd"], work);
    turn.answer("64 MB.").await?;
    replay::settle(&base.join("userdata/statev2.sqlite"), THREAD, 2).await;
    Ok(())
}
