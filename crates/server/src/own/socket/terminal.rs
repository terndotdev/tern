//! Terminal and preview server requests, which `tern-server-terminals` answers.

use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;

use super::{Own, Socket, terminals};
use crate::envelope::{self, RequestKey};
use terminals::manager::{self, AttachStream, TerminalError};

const MAX_PENDING_CHUNKS: usize = 8;
const MAX_PENDING_BYTES: usize = 64 * 1024;
const MAX_QUEUED_BYTES: usize = 8 * 1024 * 1024;
const EVENT_OVERHEAD: usize = 128;
const OUTPUT_COALESCE: Duration = Duration::from_millis(2);
const DISCOVERED_SERVERS_SCHEMA: &str =
    "subscribeDiscoveredLocalServers payload does not match its schema";

/// Answers `terminal.open`, `terminal.write`, `terminal.resize`, `terminal.clear`,
/// `terminal.close` and `preview.stopLocalServer`.
pub(super) async fn call(socket: &Socket, id: &RequestKey, method: &str, input: Option<Value>) {
    if method == "preview.stopLocalServer" {
        return stop_local_server(socket, id, input).await;
    }
    let terminals = &socket.own.terminals;
    let viewer = viewer_id(socket);
    let input = input.as_ref();
    let result = match method {
        "terminal.open" => match manager::decode_open_input(input) {
            Ok(mut open) => {
                prepare_worktree(
                    &socket.own,
                    &open.thread_id,
                    Some(&open.cwd),
                    &mut open.worktree_path,
                )
                .await;
                terminals.open(open).await
            }
            Err(error) => Err(error),
        },
        "terminal.write" => match manager::decode_write_input(input) {
            Ok(write) => terminals.write(write, Some(&viewer)).await.map(done),
            Err(error) => Err(error),
        },
        "terminal.resize" => match manager::decode_resize_input(input) {
            Ok(resize) => terminals.resize(resize, Some(&viewer)).await.map(done),
            Err(error) => Err(error),
        },
        "terminal.clear" => match manager::decode_clear_input(input) {
            Ok(clear) => terminals.clear(clear).await.map(done),
            Err(error) => Err(error),
        },
        "terminal.close" => match manager::decode_close_input(input) {
            Ok(close) => terminals.close(close).await.map(done),
            Err(error) => Err(error),
        },
        _ => return,
    };
    match result {
        Ok(value) => socket.finish(id, Ok(value)).await,
        Err(error) => finish_error(socket, id, error).await,
    }
}

/// Streams `terminal.attach`, `terminal.observe`, `subscribeTerminalMetadata` and
/// `subscribeDiscoveredLocalServers`.
pub(super) async fn stream(
    socket: &Socket,
    id: &RequestKey,
    method: &str,
    input: Option<Value>,
    acks: mpsc::UnboundedReceiver<()>,
) {
    match method {
        "terminal.attach" => attach(socket, id, input, acks).await,
        "terminal.observe" => observe(socket, id, input, acks).await,
        "subscribeTerminalMetadata" => metadata(socket, id, acks).await,
        "subscribeDiscoveredLocalServers" => discovered_servers(socket, id, input, acks).await,
        _ => {}
    }
}

fn done((): ()) -> Value {
    Value::Null
}

fn viewer_id(socket: &Socket) -> String {
    format!("own:{}", socket.caller.rpc_client_id)
}

async fn finish_error(socket: &Socket, id: &RequestKey, error: TerminalError) {
    match error {
        TerminalError::Defect(defect) => socket.finish_defect(id, &defect).await,
        other => socket.finish(id, Err(other.to_wire_json())).await,
    }
}

async fn prepare_worktree(
    own: &Own,
    thread_id: &str,
    cwd: Option<&str>,
    worktree_path: &mut Option<String>,
) {
    let db = own.db.clone();
    let thread = thread_id.to_owned();
    let Ok(Ok(Some(wt))) =
        tokio::task::spawn_blocking(move || crate::own::thread_worktree(&db, &thread)).await
    else {
        return;
    };
    let candidate = cwd.unwrap_or(&wt);
    let resolved = if Path::new(candidate).is_absolute() {
        candidate.to_owned()
    } else {
        own.cwd.join(candidate).to_string_lossy().into_owned()
    };
    if tern_server_files::node::is_within_root(&resolved, &wt) {
        *worktree_path = Some(wt);
    }
}

async fn stop_local_server(socket: &Socket, id: &RequestKey, input: Option<Value>) {
    let parsed = input.as_ref().and_then(|v| {
        let obj = v.as_object()?;
        let pid = obj.get("pid")?.as_u64()?;
        let port = obj.get("port")?.as_u64()?;
        let pid = u32::try_from(pid).ok().filter(|&p| p > 0)?;
        let port = u16::try_from(port).ok().filter(|&p| p > 0)?;
        Some((pid, port))
    });
    let Some((pid, port)) = parsed else {
        socket
            .finish_defect(
                id,
                "preview.stopLocalServer payload does not match its schema",
            )
            .await;
        return;
    };
    match socket.own.ports.stop_server(pid, port).await {
        Ok(()) => socket.finish(id, Ok(Value::Null)).await,
        Err(error) => socket.finish(id, Err(error.to_wire_json())).await,
    }
}

/// The terminal a stream follows, to resync it when the client falls too far behind.
struct Followed {
    thread_id: String,
    terminal_id: String,
    supports_seq: bool,
}

async fn attach(
    socket: &Socket,
    id: &RequestKey,
    input: Option<Value>,
    acks: mpsc::UnboundedReceiver<()>,
) {
    let mut attach = match manager::decode_attach_input(input.as_ref()) {
        Ok(attach) => attach,
        Err(error) => return finish_error(socket, id, error).await,
    };
    prepare_worktree(
        &socket.own,
        &attach.thread_id,
        attach.cwd.as_deref(),
        &mut attach.worktree_path,
    )
    .await;
    let followed = Followed {
        thread_id: attach.thread_id.clone(),
        terminal_id: attach.terminal_id.clone(),
        supports_seq: attach.supports_snapshot_sequence_state,
    };
    let viewer = viewer_id(socket);
    let opened = socket.own.terminals.attach_stream(attach, &viewer).await;
    follow(socket, id, opened, acks, followed).await;
}

async fn observe(
    socket: &Socket,
    id: &RequestKey,
    input: Option<Value>,
    acks: mpsc::UnboundedReceiver<()>,
) {
    let observe = match manager::decode_observe_input(input.as_ref()) {
        Ok(observe) => observe,
        Err(error) => return finish_error(socket, id, error).await,
    };
    let followed = Followed {
        thread_id: observe.thread_id.clone(),
        terminal_id: observe.terminal_id.clone(),
        supports_seq: observe.supports_snapshot_sequence_state,
    };
    let opened = socket.own.terminals.observe_stream(observe).await;
    follow(socket, id, opened, acks, followed).await;
}

async fn follow(
    socket: &Socket,
    id: &RequestKey,
    opened: Result<AttachStream, TerminalError>,
    acks: mpsc::UnboundedReceiver<()>,
    followed: Followed,
) {
    match opened {
        Ok(stream) => pump(socket, id, stream, acks, &followed).await,
        Err(error) => finish_error(socket, id, error).await,
    }
}

fn event_size(event: &Value) -> usize {
    let str_len = |key: &str| event.get(key).and_then(Value::as_str).map_or(0, str::len);
    let base = EVENT_OVERHEAD + str_len("threadId") + str_len("terminalId");
    match event.get("type").and_then(Value::as_str) {
        Some("output") => base + str_len("data"),
        Some("error") => base + str_len("message"),
        Some("activity") => base + str_len("label"),
        Some("cleared") => base + str_len("pendingControlSequence"),
        _ => {
            if let Some(snap) = event.get("snapshot").and_then(Value::as_object) {
                let s = |key: &str| snap.get(key).and_then(Value::as_str).map_or(0, str::len);
                base + s("threadId")
                    + s("terminalId")
                    + s("history")
                    + s("cwd")
                    + s("worktreePath")
                    + s("label")
            } else {
                base
            }
        }
    }
}

fn is_output(event: &Value) -> bool {
    event.get("type").and_then(Value::as_str) == Some("output")
}

/// The chunks sent but not yet acked, which bound how much a slow client is sent.
#[derive(Default)]
struct Window {
    in_flight: VecDeque<usize>,
    bytes: usize,
}

impl Window {
    fn sent(&mut self, size: usize) {
        self.in_flight.push_back(size);
        self.bytes += size;
    }

    fn acked(&mut self) {
        if let Some(size) = self.in_flight.pop_front() {
            self.bytes = self.bytes.saturating_sub(size);
        }
    }

    fn full(&self) -> bool {
        self.in_flight.len() >= MAX_PENDING_CHUNKS || self.bytes >= MAX_PENDING_BYTES
    }
}

async fn pump(
    socket: &Socket,
    id: &RequestKey,
    mut stream: AttachStream,
    mut acks: mpsc::UnboundedReceiver<()>,
    followed: &Followed,
) {
    let mut window = Window::default();

    let initial = std::mem::replace(&mut stream.initial, Value::Null);
    let initial_size = EVENT_OVERHEAD + event_size(&initial);
    socket.send(envelope::chunk(id, &[initial])).await;
    window.sent(initial_size);

    let mut pending: VecDeque<(Value, usize)> = VecDeque::new();
    let mut queued_bytes: usize = 0;
    let mut lifecycle_count: usize = 0;
    let mut stream_ended = false;
    let mut resync_floor: Option<u64> = None;
    let mut last_send = tokio::time::Instant::now() - OUTPUT_COALESCE;

    loop {
        while let Ok(()) = acks.try_recv() {
            window.acked();
        }

        if stream_ended && pending.is_empty() {
            socket.finish(id, Ok(Value::Null)).await;
            return;
        }

        let urgent = lifecycle_count > 0 || queued_bytes >= MAX_PENDING_BYTES;
        if !pending.is_empty() && !window.full() {
            let now = tokio::time::Instant::now();
            if now.saturating_duration_since(last_send) >= OUTPUT_COALESCE || urgent || stream_ended
            {
                let mut batch = Vec::new();
                let mut batch_bytes = EVENT_OVERHEAD;
                while let Some((_, next_sz)) = pending.front() {
                    if !batch.is_empty() && batch_bytes + *next_sz > MAX_PENDING_BYTES {
                        break;
                    }
                    let Some((ev, sz)) = pending.pop_front() else {
                        break;
                    };
                    queued_bytes = queued_bytes.saturating_sub(sz);
                    if !is_output(&ev) {
                        lifecycle_count = lifecycle_count.saturating_sub(1);
                    }
                    batch_bytes += sz;
                    batch.push(ev);
                }
                socket.send(envelope::chunk(id, &batch)).await;
                window.sent(batch_bytes);
                last_send = tokio::time::Instant::now();
                continue;
            }
        }

        let wait_coalesce = !pending.is_empty() && !window.full() && !urgent && !stream_ended;
        let deadline = last_send + OUTPUT_COALESCE;

        tokio::select! {
            ack = acks.recv() => {
                let Some(()) = ack else {
                    return;
                };
                window.acked();
            }
            _ = tokio::time::sleep_until(deadline), if wait_coalesce => {}
            ev = stream.receiver.recv(), if !stream_ended => {
                match ev {
                    Some(first) => {
                        let mut push_event = |event: Value| {
                            if !should_keep_after_resync(&mut resync_floor, &event) {
                                return;
                            }
                            let sz = event_size(&event);
                            if !is_output(&event) {
                                lifecycle_count += 1;
                            }
                            queued_bytes += sz;
                            pending.push_back((event, sz));
                            let front_sz = pending.front().map_or(0, |(_, s)| *s);
                            if queued_bytes.saturating_sub(front_sz) > MAX_QUEUED_BYTES {
                                pending.clear();
                                let snap = socket.own.terminals.resync_snapshot(
                                    &followed.thread_id,
                                    &followed.terminal_id,
                                    followed.supports_seq,
                                );
                                resync_floor = snap
                                    .get("snapshot")
                                    .and_then(|s| s.get("sequence"))
                                    .and_then(Value::as_u64);
                                let snap_sz = event_size(&snap);
                                lifecycle_count = 1;
                                queued_bytes = snap_sz;
                                pending.push_back((snap, snap_sz));
                            }
                        };
                        push_event(first);
                        while let Ok(next) = stream.receiver.try_recv() {
                            push_event(next);
                        }
                    }
                    None => {
                        stream_ended = true;
                    }
                }
            }
        }
    }
}

fn should_keep_after_resync(resync_floor: &mut Option<u64>, event: &Value) -> bool {
    let event_type = event.get("type").and_then(Value::as_str);
    if matches!(
        event_type,
        Some("snapshot" | "restarted" | "error" | "closed")
    ) {
        *resync_floor = None;
        return true;
    }
    if let Some(floor) = *resync_floor
        && let Some(seq) = event.get("sequence").and_then(Value::as_u64)
        && seq <= floor
    {
        return false;
    }
    true
}

/// Sends `items` as one chunk and waits for its ack. False once the client is gone.
async fn send_acked(
    socket: &Socket,
    id: &RequestKey,
    items: &[Value],
    acks: &mut mpsc::UnboundedReceiver<()>,
) -> bool {
    socket.send(envelope::chunk(id, items)).await;
    acks.recv().await.is_some()
}

async fn metadata(socket: &Socket, id: &RequestKey, mut acks: mpsc::UnboundedReceiver<()>) {
    let mut sub = socket.own.terminals.subscribe_metadata();
    let initial = std::mem::replace(&mut sub.initial, Value::Null);
    if !send_acked(socket, id, &[initial], &mut acks).await {
        return;
    }
    while let Some(first) = sub.receiver.recv().await {
        let mut items = vec![first];
        while let Ok(next) = sub.receiver.try_recv() {
            items.push(next);
        }
        if !send_acked(socket, id, &items, &mut acks).await {
            return;
        }
    }
    socket.finish(id, Ok(Value::Null)).await;
}

/// The preview URLs a discovered-servers subscription also probes, or `None` when the
/// payload does not match its schema.
fn configured_urls(input: Option<Value>) -> Option<Vec<String>> {
    let urls = match input {
        None | Some(Value::Null) => return Some(Vec::new()),
        Some(Value::Object(map)) => match map.get("configuredUrls") {
            None | Some(Value::Null) => return Some(Vec::new()),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| item.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()?,
            Some(_) => return None,
        },
        Some(_) => return None,
    };
    Some(terminals::ports::normalize_configured_urls(&urls))
}

async fn discovered_servers(
    socket: &Socket,
    id: &RequestKey,
    input: Option<Value>,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    let Some(configured_urls) = configured_urls(input) else {
        socket.finish_defect(id, DISCOVERED_SERVERS_SCHEMA).await;
        return;
    };
    let mut sub = socket.own.ports.subscribe(configured_urls).await;
    let initial = serde_json::to_value(&sub.initial).unwrap_or(Value::Null);
    if !send_acked(socket, id, &[initial], &mut acks).await {
        return;
    }
    while let Some(first) = sub.updates.recv().await {
        let mut latest = first;
        while let Ok(next) = sub.updates.try_recv() {
            latest = next;
        }
        let val = serde_json::to_value(&latest).unwrap_or(Value::Null);
        if !send_acked(socket, id, &[val], &mut acks).await {
            return;
        }
    }
    socket.finish(id, Ok(Value::Null)).await;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn resync_floor_discards_covered_events_until_newer_or_reset() {
        let mut floor = Some(42);
        assert!(!should_keep_after_resync(
            &mut floor,
            &json!({ "type": "output", "sequence": 41, "data": "dup" })
        ));
        assert!(!should_keep_after_resync(
            &mut floor,
            &json!({ "type": "output", "sequence": 42, "data": "dup" })
        ));
        assert!(should_keep_after_resync(
            &mut floor,
            &json!({ "type": "output", "sequence": 43, "data": "fresh" })
        ));
        assert!(should_keep_after_resync(
            &mut floor,
            &json!({ "type": "restarted", "sequence": 1 })
        ));
        assert_eq!(floor, None);
    }
}
