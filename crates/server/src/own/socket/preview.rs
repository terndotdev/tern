//! The preview browser on the socket (`tern_protocol::preview_automation`): a tern app follows
//! what agents ask of its browser tabs, says which it has and answers each request.

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{RequestKey, Socket, envelope};

/// The failure the app gets, in words to log.
fn refused(message: String) -> Value {
    json!({ "_tag": "PreviewAutomationError", "message": message })
}

pub(super) async fn call(socket: &Socket, id: &RequestKey, method: &str, input: Option<Value>) {
    let input = input.unwrap_or(Value::Null);
    let previews = &socket.own.previews;
    let client = socket.caller.rpc_client_id;
    let done = match method {
        "previewAutomation.report" => serde_json::from_value(input)
            .ok()
            .map(|report| previews.report(client, report)),
        "previewAutomation.respond" => serde_json::from_value(input)
            .ok()
            .map(|answer| previews.respond(client, answer)),
        _ => None,
    };
    match done {
        Some(done) => {
            let outcome = done.map(|()| json!({})).map_err(refused);
            socket.finish(id, outcome).await;
        }
        None => {
            socket
                .finish_defect(id, &format!("{method} payload does not match its schema"))
                .await;
        }
    }
}

/// Sends the app on this socket each request for its tabs, one per ack. Ending the stream, as
/// the socket closes, forgets its tabs.
pub(super) async fn stream(
    socket: &Socket,
    id: &RequestKey,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    let mut listener = socket.own.previews.listen(socket.caller.rpc_client_id);
    while let Some(item) = listener.requests.recv().await {
        let Ok(item) = serde_json::to_value(item) else {
            return;
        };
        socket.send(envelope::chunk(id, &[item])).await;
        if acks.recv().await.is_none() {
            return;
        }
    }
}
