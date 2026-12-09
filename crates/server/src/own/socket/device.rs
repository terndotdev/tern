use serde_json::Value;
use tern_server_devices::Request;
use tokio::sync::mpsc;

use super::{RequestKey, Socket, envelope};
use crate::own::shell::Shell;

pub(super) async fn call(socket: &Socket, id: &RequestKey, method: &str, input: Option<Value>) {
    let answer = match socket.own.turns.device_service() {
        Some(devices) => match Request::decode(method, input) {
            Ok(request) => {
                let root = if let Some(thread) = request.workspace_thread() {
                    let thread = thread.to_owned();
                    let shell = socket.own.shell.clone();
                    tokio::task::spawn_blocking(move || workspace_root(&shell, &thread))
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                };
                devices.call(request, root.as_deref()).await
            }
            Err(answer) => answer,
        },
        None => {
            socket
                .own
                .providers
                .call(method, input, &socket.caller)
                .await
        }
    };
    socket.finish_answer(id, answer).await;
}

fn workspace_root(shell: &Shell, thread_id: &str) -> Option<String> {
    let thread = shell.thread_shell(thread_id).ok()?;
    if let Some(path) = thread["worktreePath"]
        .as_str()
        .filter(|path| !path.is_empty())
    {
        return Some(path.to_owned());
    }
    let ids = [thread["projectId"].as_str()?.to_owned()];
    let projects = shell.project_shells(Some(&ids)).ok()?;
    projects[0]["workspaceRoot"].as_str().map(str::to_owned)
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
    let service = socket
        .own
        .turns
        .device_service()
        .expect("the Rust device service is enabled");
    let (initial, mut subscription) = service.subscribe();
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
