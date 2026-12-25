//! `tern.coordination.subscribe` on the socket (`tern_protocol::coordination`).

use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_projection::coordination::stream;
use tokio::sync::mpsc;

use super::{RequestKey, Socket, envelope};

pub(super) async fn stream(socket: Arc<Socket>, id: RequestKey, acks: mpsc::UnboundedReceiver<()>) {
    let (store, issues) = (socket.own.db.clone(), socket.own.issue_states.clone());
    stream::run(Link { socket, id }, acks, store, issues).await;
}

struct Link {
    socket: Arc<Socket>,
    id: RequestKey,
}

impl stream::Link for Link {
    async fn chunk(&self, values: Vec<Value>) {
        self.socket.send(envelope::chunk(&self.id, &values)).await;
    }

    async fn fail(&self, message: &str) {
        let error = json!({ "_tag": "CoordinationReadError", "message": message });
        self.socket.finish(&self.id, Err(error)).await;
    }
}
