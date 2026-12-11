//! The Mac app tab's window on the socket, tern's own (`tern_protocol::mac_app`):
//! the tern app on this Mac shares it and answers requests, and clients read
//! and drive it under the same setting agents are.

use serde_json::{Value, json};
use tern_protocol::mac_app::{MacAppAction, RespondInput, ShareInput};
use tokio::sync::mpsc;

use super::{RequestKey, Socket, envelope};

/// The failure clients get, in words to show.
fn refused(message: impl Into<String>) -> Value {
    json!({ "_tag": "MacAppError", "message": message.into() })
}

pub(super) async fn call(socket: &Socket, id: &RequestKey, method: &str, input: Option<Value>) {
    let input = input.unwrap_or(Value::Null);
    let bridge = &socket.own.mac_app;
    let client = socket.caller.rpc_client_id;
    let outcome = match method {
        "macApp.status" => {
            let settings = socket.own.settings.current();
            serde_json::to_value(bridge.status(&settings))
                .map_err(|error| refused(error.to_string()))
        }
        "macApp.control" => match serde_json::from_value::<MacAppAction>(input) {
            Ok(action) => {
                let settings = socket.own.settings.current();
                bridge.control(&settings, action).await.map_err(refused)
            }
            Err(_) => return defect(socket, id, method).await,
        },
        "macApp.share" => match serde_json::from_value::<ShareInput>(input) {
            Ok(share) => bridge
                .share(client, share.window)
                .map(|()| json!({}))
                .map_err(refused),
            Err(_) => return defect(socket, id, method).await,
        },
        "macApp.respond" => match serde_json::from_value::<RespondInput>(input) {
            Ok(answer) => bridge
                .respond(client, answer)
                .map(|()| json!({}))
                .map_err(refused),
            Err(_) => return defect(socket, id, method).await,
        },
        _ => return defect(socket, id, method).await,
    };
    socket.finish(id, outcome).await;
}

async fn defect(socket: &Socket, id: &RequestKey, method: &str) {
    socket
        .finish_defect(id, &format!("{method} payload does not match its schema"))
        .await;
}

/// Sends the app on this socket each request for the window it shares, one
/// per ack. Ending the stream, as the socket closes, forgets its window.
pub(super) async fn stream(
    socket: &Socket,
    id: &RequestKey,
    input: Option<Value>,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    if !input.is_some_and(|input| input.is_object()) {
        return socket
            .finish_defect(
                id,
                "macApp.subscribeAgentRequests payload does not match its schema",
            )
            .await;
    }
    let mut listener = socket.own.mac_app.listen(socket.caller.rpc_client_id);
    let mut first = true;
    loop {
        if !first && acks.recv().await.is_none() {
            return;
        }
        first = false;
        let Some(item) = listener.requests.recv().await else {
            return;
        };
        let Ok(item) = serde_json::to_value(item) else {
            return;
        };
        socket.send(envelope::chunk(id, &[item])).await;
    }
}
