//! Own mode over a real socket: sessions, the settings stream and its acks,
//! settings writes, interrupts, methods it does not have, and the settings
//! the provider bridge gets, and file writes in the folders it knows.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tern_server::own::{self, Own};
use tokio_tungstenite::tungstenite::Message;

use crate::common::{
    PATIENCE, Socket, TestResult, connect, connect_with_status, serve_on_loopback,
};

async fn start() -> TestResult<(tempfile::TempDir, Arc<Own>, String)> {
    let dir = tempfile::tempdir()?;
    let own = Own::open(dir.path(), dir.path())?;
    let address = serve_on_loopback(own.clone()).await?;
    Ok((dir, own, format!("ws://{address}/ws")))
}

/// A session's token, as `t3 auth session issue` makes one.
fn session(own: &Own) -> TestResult<String> {
    Ok(own
        .access
        .issue_cli_session("test", jiff::Timestamp::now().as_millisecond())
        .map_err(|error| format!("issue test socket session: {error:?}"))?
        .token)
}

async fn send(socket: &mut Socket, message: Value) -> TestResult {
    socket.send(Message::text(message.to_string())).await?;
    Ok(())
}

async fn receive(socket: &mut Socket) -> TestResult<Value> {
    loop {
        let message = tokio::time::timeout(PATIENCE, socket.next())
            .await
            .map_err(|_| "timed out waiting for the test WebSocket message")?
            .ok_or("test WebSocket closed before its next message")??;
        if let Message::Text(text) = message {
            return Ok(serde_json::from_str(&text)?);
        }
    }
}

async fn quiet(socket: &mut Socket) -> bool {
    tokio::time::timeout(Duration::from_millis(300), socket.next())
        .await
        .is_err()
}

fn request(id: u64, tag: &str, payload: Value) -> Value {
    json!({ "_tag": "Request", "id": id.to_string(), "tag": tag, "payload": payload, "headers": [] })
}

fn ack(id: u64) -> Value {
    json!({ "_tag": "Ack", "requestId": id.to_string() })
}

#[tokio::test]
async fn only_sockets_with_a_live_session_connect() -> TestResult {
    let (_dir, own, address) = start().await?;
    assert_eq!(connect_with_status(&address, None).await?.err(), Some(401));
    assert_eq!(
        connect_with_status(&address, Some("wrong")).await?.err(),
        Some(401)
    );
    assert!(
        connect_with_status(&address, Some(&session(&own)?))
            .await?
            .is_ok()
    );
    Ok(())
}

#[tokio::test]
async fn the_config_stream_starts_with_a_snapshot_and_follows_settings() -> TestResult {
    let (_dir, own, address) = start().await?;
    let mut socket = connect(&address, &session(&own)?).await?;

    send(&mut socket, request(1, "subscribeServerConfig", json!({}))).await?;
    let chunk = receive(&mut socket).await?;
    assert_eq!(chunk["_tag"], "Chunk");
    assert_eq!(chunk["requestId"], "1");
    let snapshot = &chunk["values"][0];
    assert_eq!(snapshot["type"], "snapshot");
    assert_eq!(snapshot["config"]["providers"], json!([]));
    assert_eq!(snapshot["config"]["settings"], own.settings.current());
    assert_eq!(
        snapshot["config"]["settings"]["promptSuggestionsEnabled"],
        json!(false)
    );
    send(&mut socket, ack(1)).await?;

    send(
        &mut socket,
        request(
            2,
            "server.updateSettings",
            json!({ "patch": {
                "promptSuggestionsEnabled": true,
                "defaultThreadEnvMode": "worktree",
            } }),
        ),
    )
    .await?;
    // The answer and the stream's next chunk, in either order.
    let mut exit = None;
    let mut update = None;
    for _ in 0..2 {
        let message = receive(&mut socket).await?;
        match message["_tag"].as_str() {
            Some("Exit") => exit = Some(message),
            Some("Chunk") => update = Some(message),
            other => return Err(format!("unexpected config stream frame {other:?}").into()),
        }
    }
    let exit = exit.ok_or("settings reply is missing its exit")?;
    assert_eq!(exit["requestId"], "2");
    assert_eq!(exit["exit"]["_tag"], "Success");
    assert_eq!(
        exit["exit"]["value"]["promptSuggestionsEnabled"],
        json!(true)
    );
    let update = update.ok_or("settings stream update is missing")?;
    assert_eq!(update["values"][0]["type"], "settingsUpdated");
    assert_eq!(exit["exit"]["value"]["defaultThreadEnvMode"], "worktree");
    assert_eq!(
        update["values"][0]["payload"]["settings"]["defaultThreadEnvMode"],
        "worktree"
    );
    assert_eq!(
        update["values"][0]["payload"]["settings"]["promptSuggestionsEnabled"],
        json!(true)
    );
    let file = std::fs::read_to_string(own.settings.path())?;
    assert_eq!(
        serde_json::from_str::<Value>(&file)?,
        json!({ "defaultThreadEnvMode": "worktree", "promptSuggestionsEnabled": true })
    );
    Ok(())
}

#[tokio::test]
async fn a_chunk_waits_for_the_ack_of_the_one_before() -> TestResult {
    let (_dir, own, address) = start().await?;
    let mut socket = connect(&address, &session(&own)?).await?;
    send(&mut socket, request(1, "subscribeServerConfig", json!({}))).await?;
    assert_eq!(receive(&mut socket).await?["values"][0]["type"], "snapshot");

    // Two changes before the snapshot is acked: nothing is sent yet.
    for enabled in [true, false] {
        own.settings
            .update(&json!({ "patch": { "promptSuggestionsEnabled": enabled } }))
            .await
            .unwrap();
    }
    assert!(quiet(&mut socket).await, "no chunk before the ack");
    send(&mut socket, ack(1)).await?;
    let chunk = receive(&mut socket).await?;
    let values: Vec<_> = chunk["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value["payload"]["settings"]["promptSuggestionsEnabled"].clone())
        .collect();
    assert_eq!(values, [json!(true), json!(false)]);
    Ok(())
}

#[tokio::test]
async fn each_config_stream_waits_for_its_own_ack_while_unary_calls_finish() -> TestResult {
    let (_dir, own, address) = start().await?;
    let mut socket = connect(&address, &session(&own)?).await?;
    for id in [1, 2] {
        send(&mut socket, request(id, "subscribeServerConfig", json!({}))).await?;
        let snapshot = receive(&mut socket).await?;
        assert_eq!(snapshot["requestId"], id.to_string());
        assert_eq!(snapshot["values"][0]["type"], "snapshot");
    }

    send(
        &mut socket,
        request(
            3,
            "server.updateSettings",
            json!({
                "patch": { "promptSuggestionsEnabled": true }
            }),
        ),
    )
    .await?;
    let exit = receive(&mut socket).await?;
    assert_eq!(exit["requestId"], "3");
    assert_eq!(exit["exit"]["_tag"], "Success");
    assert_eq!(exit["exit"]["value"]["promptSuggestionsEnabled"], true);

    // A late ack for the completed call cannot release either subscription.
    send(&mut socket, ack(3)).await?;
    assert!(quiet(&mut socket).await);
    for id in [2, 1] {
        send(&mut socket, ack(id)).await?;
        let chunk = receive(&mut socket).await?;
        assert_eq!(chunk["_tag"], "Chunk");
        assert_eq!(chunk["requestId"], id.to_string());
        let update = &chunk["values"][0];
        assert_eq!(update["type"], "settingsUpdated");
        assert_eq!(
            update["payload"]["settings"]["promptSuggestionsEnabled"],
            true
        );
        if id == 2 {
            assert!(quiet(&mut socket).await, "stream 1 still needs its ack");
        }
    }
    Ok(())
}

#[tokio::test]
async fn interrupt_discards_a_blocked_stream_and_its_pending_changes() -> TestResult {
    let (_dir, own, address) = start().await?;
    let mut socket = connect(&address, &session(&own)?).await?;
    send(&mut socket, request(1, "subscribeServerConfig", json!({}))).await?;
    assert_eq!(receive(&mut socket).await?["values"][0]["type"], "snapshot");
    own.settings
        .update(&json!({ "patch": { "promptSuggestionsEnabled": true } }))
        .await
        .unwrap();

    let interrupt = json!({ "_tag": "Interrupt", "requestId": "1" });
    send(&mut socket, interrupt.clone()).await?;
    assert_eq!(
        receive(&mut socket).await?,
        json!({ "_tag": "Exit", "requestId": "1", "exit": {
            "_tag": "Failure", "cause": [{ "_tag": "Interrupt", "fiberId": 0 }]
        } })
    );
    send(&mut socket, ack(1)).await?;
    send(&mut socket, interrupt).await?;
    send(&mut socket, request(1, "subscribeServerConfig", json!({}))).await?;
    let snapshot = receive(&mut socket).await?;
    assert_eq!(snapshot["values"][0]["type"], "snapshot");
    assert_eq!(
        snapshot["values"][0]["config"]["settings"]["promptSuggestionsEnabled"],
        true
    );
    own.settings
        .update(&json!({ "patch": { "promptSuggestionsEnabled": false } }))
        .await
        .unwrap();
    assert!(quiet(&mut socket).await, "the new stream needs a fresh ack");
    send(&mut socket, ack(1)).await?;
    let chunk = receive(&mut socket).await?;
    assert_eq!(chunk["requestId"], "1");
    assert_eq!(
        chunk["values"][0]["payload"]["settings"]["promptSuggestionsEnabled"],
        false
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_change_fails_with_a_settings_error() -> TestResult {
    let (_dir, own, address) = start().await?;
    let mut socket = connect(&address, &session(&own)?).await?;
    send(
        &mut socket,
        request(
            1,
            "server.updateSettings",
            json!({ "patch": { "defaultRuntimeMode": "elevated" } }),
        ),
    )
    .await?;
    let exit = receive(&mut socket).await?;
    assert_eq!(exit["exit"]["_tag"], "Failure");
    let error = &exit["exit"]["cause"][0];
    assert_eq!(error["_tag"], "Fail");
    assert_eq!(error["error"]["_tag"], "ServerSettingsError");
    assert!(!own.settings.path().exists());
    Ok(())
}

#[tokio::test]
async fn interrupts_unknown_methods_and_pings_read_as_upstreams() -> TestResult {
    let (_dir, own, address) = start().await?;
    let mut socket = connect(&address, &session(&own)?).await?;

    send(&mut socket, request(1, "subscribeServerConfig", json!({}))).await?;
    receive(&mut socket).await?;
    send(
        &mut socket,
        json!({ "_tag": "Interrupt", "requestId": "1" }),
    )
    .await?;
    let exit = receive(&mut socket).await?;
    assert_eq!(exit["requestId"], "1");
    assert_eq!(exit["exit"]["cause"][0]["_tag"], "Interrupt");

    send(&mut socket, request(2, "no.such.method", json!({}))).await?;
    let exit = receive(&mut socket).await?;
    assert_eq!(
        exit["exit"]["cause"][0],
        json!({ "_tag": "Die", "defect": "Unknown request tag: no.such.method" })
    );

    send(&mut socket, json!({ "_tag": "Ping" })).await?;
    assert_eq!(receive(&mut socket).await?, json!({ "_tag": "Pong" }));

    send(&mut socket, request(3, "server.probe", json!({}))).await?;
    let exit = receive(&mut socket).await?;
    assert_eq!(exit["exit"]["_tag"], "Success");
    assert!(exit["exit"]["value"]["serverTime"].is_string());
    Ok(())
}

#[tokio::test]
async fn writes_files_only_in_folders_it_knows() -> TestResult {
    let (dir, own, address) = start().await?;
    let mut socket = connect(&address, &session(&own)?).await?;
    // The managed worktrees folder is one the server knows.
    let worktree = dir.path().join("worktrees/feature");
    std::fs::create_dir_all(&worktree)?;
    let cwd = worktree
        .to_str()
        .ok_or("fixture worktree path is not UTF-8")?;

    let write = |id: u64, cwd: &str| {
        request(
            id,
            "projects.writeFile",
            json!({ "cwd": cwd, "relativePath": "notes/plan.md", "contents": "# Plan" }),
        )
    };
    send(&mut socket, write(1, cwd)).await?;
    let exit = receive(&mut socket).await?;
    assert_eq!(exit["exit"]["_tag"], "Success", "{exit}");
    assert_eq!(
        exit["exit"]["value"],
        json!({ "relativePath": "notes/plan.md" })
    );
    let written = std::fs::read_to_string(worktree.join("notes/plan.md"))?;
    assert_eq!(written, "# Plan");

    let stranger = tempfile::tempdir()?;
    send(
        &mut socket,
        write(
            2,
            stranger
                .path()
                .to_str()
                .ok_or("fixture path is not UTF-8")?,
        ),
    )
    .await?;
    let exit = receive(&mut socket).await?;
    let error = &exit["exit"]["cause"][0]["error"];
    assert_eq!(error["_tag"], "ProjectWriteFileError", "{exit}");
    assert_eq!(error["failure"], "workspace_path_outside_root");
    assert!(!stranger.path().join("notes").exists());
    Ok(())
}

#[test]
fn one_server_owns_a_folder_at_a_time() -> TestResult {
    let dir = tempfile::tempdir()?;
    let own = Own::open(dir.path(), dir.path())?;
    assert!(matches!(
        Own::open(dir.path(), dir.path()),
        Err(own::OpenError::Lock(own::lock::LockError::Owned(_)))
    ));
    drop(own);
    assert!(Own::open(dir.path(), dir.path()).is_ok());
    Ok(())
}

#[tokio::test]
async fn file_reads_are_answered_and_the_servers_own_files_are_refused() -> TestResult {
    let (dir, own, address) = start().await?;
    let token = session(&own)?;
    let mut socket = connect(&address, &token).await?;
    let project = dir.path().join("project");
    std::fs::create_dir_all(project.join("src"))?;
    std::fs::write(project.join("src/main.rs"), "fn main() {}\n")?;
    let cwd = project.to_string_lossy().into_owned();

    send(
        &mut socket,
        request(
            1,
            "projects.readFile",
            json!({ "cwd": cwd, "relativePath": "src/main.rs" }),
        ),
    )
    .await?;
    let exit = receive(&mut socket).await?;
    assert_eq!(exit["exit"]["_tag"], "Success", "{exit}");
    assert_eq!(
        exit["exit"]["value"]["contents"], "fn main() {}\n",
        "{exit}"
    );

    // The database tern-server keeps is not a file it serves.
    let state_dir = dir.path().join("userdata");
    send(
        &mut socket,
        request(
            2,
            "projects.readFile",
            json!({ "cwd": state_dir.to_string_lossy(), "relativePath": "statev2.sqlite" }),
        ),
    )
    .await?;
    let exit = receive(&mut socket).await?;
    assert_eq!(exit["exit"]["_tag"], "Failure", "{exit}");

    send(
        &mut socket,
        request(
            3,
            "filesystem.browse",
            json!({ "partialPath": format!("{cwd}/s") }),
        ),
    )
    .await?;
    let exit = receive(&mut socket).await?;
    assert_eq!(exit["exit"]["_tag"], "Success", "{exit}");
    Ok(())
}
