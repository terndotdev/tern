//! Own mode over a real socket: sessions, the settings stream and its acks,
//! settings writes, interrupts, methods it does not have, and the settings
//! the provider bridge gets, and file writes in the folders it knows.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tern_server::own::{self, Own};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn start() -> (tempfile::TempDir, Arc<Own>, String) {
    let dir = tempfile::tempdir().unwrap();
    let own = Own::open(dir.path(), dir.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(own::serve(listener, own.clone()));
    (dir, own, address)
}

/// A session's token, as `t3 auth session issue` makes one.
fn session(own: &Own) -> String {
    own.access
        .issue_cli_session("test", jiff::Timestamp::now().as_millisecond())
        .unwrap()
        .token
}

async fn connect(address: &str, token: Option<&str>) -> Result<Socket, u16> {
    let mut request = address.into_client_request().unwrap();
    if let Some(token) = token {
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((socket, _)) => Ok(socket),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            Err(response.status().as_u16())
        }
        Err(error) => panic!("{error}"),
    }
}

async fn send(socket: &mut Socket, message: Value) {
    socket
        .send(Message::text(message.to_string()))
        .await
        .unwrap();
}

async fn receive(socket: &mut Socket) -> Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("a message in time")
            .expect("the socket is open")
            .unwrap();
        if let Message::Text(text) = message {
            return serde_json::from_str(&text).unwrap();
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
async fn only_sockets_with_a_live_session_connect() {
    let (_dir, own, address) = start().await;
    assert_eq!(connect(&address, None).await.err(), Some(401));
    assert_eq!(connect(&address, Some("wrong")).await.err(), Some(401));
    assert!(connect(&address, Some(&session(&own))).await.is_ok());
}

#[tokio::test]
async fn the_config_stream_starts_with_a_snapshot_and_follows_settings() {
    let (_dir, own, address) = start().await;
    let mut socket = connect(&address, Some(&session(&own))).await.unwrap();

    send(&mut socket, request(1, "subscribeServerConfig", json!({}))).await;
    let chunk = receive(&mut socket).await;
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
    send(&mut socket, ack(1)).await;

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
    .await;
    // The answer and the stream's next chunk, in either order.
    let mut exit = None;
    let mut update = None;
    for _ in 0..2 {
        let message = receive(&mut socket).await;
        match message["_tag"].as_str() {
            Some("Exit") => exit = Some(message),
            Some("Chunk") => update = Some(message),
            other => panic!("unexpected {other:?}"),
        }
    }
    let exit = exit.unwrap();
    assert_eq!(exit["requestId"], "2");
    assert_eq!(exit["exit"]["_tag"], "Success");
    assert_eq!(
        exit["exit"]["value"]["promptSuggestionsEnabled"],
        json!(true)
    );
    let update = update.unwrap();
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
    let file = std::fs::read_to_string(own.settings.path()).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&file).unwrap(),
        json!({ "defaultThreadEnvMode": "worktree", "promptSuggestionsEnabled": true })
    );
}

#[tokio::test]
async fn a_chunk_waits_for_the_ack_of_the_one_before() {
    let (_dir, own, address) = start().await;
    let mut socket = connect(&address, Some(&session(&own))).await.unwrap();
    send(&mut socket, request(1, "subscribeServerConfig", json!({}))).await;
    assert_eq!(receive(&mut socket).await["values"][0]["type"], "snapshot");

    // Two changes before the snapshot is acked: nothing is sent yet.
    for enabled in [true, false] {
        own.settings
            .update(&json!({ "patch": { "promptSuggestionsEnabled": enabled } }))
            .await
            .unwrap();
    }
    assert!(quiet(&mut socket).await, "no chunk before the ack");
    send(&mut socket, ack(1)).await;
    let chunk = receive(&mut socket).await;
    let values: Vec<_> = chunk["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value["payload"]["settings"]["promptSuggestionsEnabled"].clone())
        .collect();
    assert_eq!(values, [json!(true), json!(false)]);
}

#[tokio::test]
async fn each_config_stream_waits_for_its_own_ack_while_unary_calls_finish() {
    let (_dir, own, address) = start().await;
    let mut socket = connect(&address, Some(&session(&own))).await.unwrap();
    for id in [1, 2] {
        send(&mut socket, request(id, "subscribeServerConfig", json!({}))).await;
        let snapshot = receive(&mut socket).await;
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
    .await;
    let exit = receive(&mut socket).await;
    assert_eq!(exit["requestId"], "3");
    assert_eq!(exit["exit"]["_tag"], "Success");
    assert_eq!(exit["exit"]["value"]["promptSuggestionsEnabled"], true);

    // A late ack for the completed call cannot release either subscription.
    send(&mut socket, ack(3)).await;
    assert!(quiet(&mut socket).await);
    for id in [2, 1] {
        send(&mut socket, ack(id)).await;
        let chunk = receive(&mut socket).await;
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
}

#[tokio::test]
async fn interrupt_discards_a_blocked_stream_and_its_pending_changes() {
    let (_dir, own, address) = start().await;
    let mut socket = connect(&address, Some(&session(&own))).await.unwrap();
    send(&mut socket, request(1, "subscribeServerConfig", json!({}))).await;
    assert_eq!(receive(&mut socket).await["values"][0]["type"], "snapshot");
    own.settings
        .update(&json!({ "patch": { "promptSuggestionsEnabled": true } }))
        .await
        .unwrap();

    let interrupt = json!({ "_tag": "Interrupt", "requestId": "1" });
    send(&mut socket, interrupt.clone()).await;
    assert_eq!(
        receive(&mut socket).await,
        json!({ "_tag": "Exit", "requestId": "1", "exit": {
            "_tag": "Failure", "cause": [{ "_tag": "Interrupt", "fiberId": 0 }]
        } })
    );
    send(&mut socket, ack(1)).await;
    send(&mut socket, interrupt).await;
    send(&mut socket, request(1, "subscribeServerConfig", json!({}))).await;
    let snapshot = receive(&mut socket).await;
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
    send(&mut socket, ack(1)).await;
    let chunk = receive(&mut socket).await;
    assert_eq!(chunk["requestId"], "1");
    assert_eq!(
        chunk["values"][0]["payload"]["settings"]["promptSuggestionsEnabled"],
        false
    );
}

#[tokio::test]
async fn a_refused_change_fails_with_a_settings_error() {
    let (_dir, own, address) = start().await;
    let mut socket = connect(&address, Some(&session(&own))).await.unwrap();
    send(
        &mut socket,
        request(
            1,
            "server.updateSettings",
            json!({ "patch": { "defaultRuntimeMode": "elevated" } }),
        ),
    )
    .await;
    let exit = receive(&mut socket).await;
    assert_eq!(exit["exit"]["_tag"], "Failure");
    let error = &exit["exit"]["cause"][0];
    assert_eq!(error["_tag"], "Fail");
    assert_eq!(error["error"]["_tag"], "ServerSettingsError");
    assert!(!own.settings.path().exists());
}

#[tokio::test]
async fn interrupts_unknown_methods_and_pings_read_as_upstreams() {
    let (_dir, own, address) = start().await;
    let mut socket = connect(&address, Some(&session(&own))).await.unwrap();

    send(&mut socket, request(1, "subscribeServerConfig", json!({}))).await;
    receive(&mut socket).await;
    send(
        &mut socket,
        json!({ "_tag": "Interrupt", "requestId": "1" }),
    )
    .await;
    let exit = receive(&mut socket).await;
    assert_eq!(exit["requestId"], "1");
    assert_eq!(exit["exit"]["cause"][0]["_tag"], "Interrupt");

    send(&mut socket, request(2, "no.such.method", json!({}))).await;
    let exit = receive(&mut socket).await;
    assert_eq!(
        exit["exit"]["cause"][0],
        json!({ "_tag": "Die", "defect": "Unknown request tag: no.such.method" })
    );

    send(&mut socket, json!({ "_tag": "Ping" })).await;
    assert_eq!(receive(&mut socket).await, json!({ "_tag": "Pong" }));

    send(&mut socket, request(3, "server.probe", json!({}))).await;
    let exit = receive(&mut socket).await;
    assert_eq!(exit["exit"]["_tag"], "Success");
    assert!(exit["exit"]["value"]["serverTime"].is_string());
}

#[tokio::test]
async fn writes_files_only_in_folders_it_knows() {
    let (dir, own, address) = start().await;
    let mut socket = connect(&address, Some(&session(&own))).await.unwrap();
    // The managed worktrees folder is one the server knows.
    let worktree = dir.path().join("worktrees/feature");
    std::fs::create_dir_all(&worktree).unwrap();
    let cwd = worktree.to_str().unwrap();

    let write = |id: u64, cwd: &str| {
        request(
            id,
            "projects.writeFile",
            json!({ "cwd": cwd, "relativePath": "notes/plan.md", "contents": "# Plan" }),
        )
    };
    send(&mut socket, write(1, cwd)).await;
    let exit = receive(&mut socket).await;
    assert_eq!(exit["exit"]["_tag"], "Success", "{exit}");
    assert_eq!(
        exit["exit"]["value"],
        json!({ "relativePath": "notes/plan.md" })
    );
    let written = std::fs::read_to_string(worktree.join("notes/plan.md")).unwrap();
    assert_eq!(written, "# Plan");

    let stranger = tempfile::tempdir().unwrap();
    send(&mut socket, write(2, stranger.path().to_str().unwrap())).await;
    let exit = receive(&mut socket).await;
    let error = &exit["exit"]["cause"][0]["error"];
    assert_eq!(error["_tag"], "ProjectWriteFileError", "{exit}");
    assert_eq!(error["failure"], "workspace_path_outside_root");
    assert!(!stranger.path().join("notes").exists());
}

#[test]
fn one_server_owns_a_folder_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let own = Own::open(dir.path(), dir.path()).unwrap();
    assert!(matches!(
        Own::open(dir.path(), dir.path()),
        Err(own::OpenError::Lock(own::lock::LockError::Owned(_)))
    ));
    drop(own);
    assert!(Own::open(dir.path(), dir.path()).is_ok());
}

#[tokio::test]
async fn file_reads_are_answered_and_the_servers_own_files_are_refused() {
    let (dir, own, address) = start().await;
    let token = session(&own);
    let mut socket = connect(&address, Some(&token)).await.unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/main.rs"), "fn main() {}\n").unwrap();
    let cwd = project.to_string_lossy().into_owned();

    send(
        &mut socket,
        request(
            1,
            "projects.readFile",
            json!({ "cwd": cwd, "relativePath": "src/main.rs" }),
        ),
    )
    .await;
    let exit = receive(&mut socket).await;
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
    .await;
    let exit = receive(&mut socket).await;
    assert_eq!(exit["exit"]["_tag"], "Failure", "{exit}");

    send(
        &mut socket,
        request(
            3,
            "filesystem.browse",
            json!({ "partialPath": format!("{cwd}/s") }),
        ),
    )
    .await;
    let exit = receive(&mut socket).await;
    assert_eq!(exit["exit"]["_tag"], "Success", "{exit}");
}
