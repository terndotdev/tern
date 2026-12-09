use serde_json::Value;
use tern_server_devices::Request;
use tokio::sync::mpsc;

use super::{RequestKey, Socket, envelope};
use crate::own::devices::workspace_for;

pub(super) async fn call(socket: &Socket, id: &RequestKey, method: &str, input: Option<Value>) {
    let answer = match Request::decode(method, input) {
        Ok(request) => {
            let root = workspace_for(&socket.own.shell, &request).await;
            socket.own.devices.call(request, root.as_deref()).await
        }
        Err(answer) => answer,
    };
    socket.finish_answer(id, answer).await;
}

pub(super) async fn stream(
    socket: &Socket,
    id: &RequestKey,
    input: Option<Value>,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    if !input.is_some_and(|input| input.is_object()) {
        return socket
            .finish_defect(id, "subscribeDeviceState payload does not match its schema")
            .await;
    }
    let (initial, mut subscription) = socket.own.devices.subscribe();
    socket.send(envelope::chunk(id, &[initial])).await;
    while acks.recv().await.is_some() {
        let Some(item) = subscription.next().await else {
            return;
        };
        socket
            .send(envelope::chunk(id, std::slice::from_ref(item.as_ref())))
            .await;
    }
}
