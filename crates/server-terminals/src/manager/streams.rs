//! Event subscribers, metadata and observe streams.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::util::LockExt;

use super::{
    TerminalManager, error::TerminalError, event::TerminalEvent, input::ObserveInput,
    session::SessionKey,
};

pub struct EventSubscription {
    pub receiver: mpsc::UnboundedReceiver<TerminalEvent>,
    id: u64,
    manager: Arc<TerminalManager>,
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        self.manager.remove_subscriber(self.id);
    }
}

pub struct AttachStream {
    pub initial: Value,
    pub receiver: mpsc::UnboundedReceiver<Value>,
    sub_id: u64,
    viewer_key: Option<String>,
    viewer_id: Option<String>,
    thread_id: String,
    terminal_id: String,
    manager: Arc<TerminalManager>,
}

impl Drop for AttachStream {
    fn drop(&mut self) {
        self.manager.remove_subscriber(self.sub_id);
        if let (Some(viewer_key), Some(viewer_id)) = (&self.viewer_key, &self.viewer_id) {
            let released = self.manager.release_viewer(viewer_key, viewer_id);
            if released {
                let manager = self.manager.clone();
                let thread_id = self.thread_id.clone();
                let terminal_id = self.terminal_id.clone();
                tokio::spawn(async move {
                    let lock = manager.thread_lock(&thread_id);
                    let _guard = lock.lock().await;
                    manager.apply_shared_grid(&thread_id, &terminal_id);
                });
            }
        }
    }
}

pub struct MetadataSubscription {
    pub initial: Value,
    pub receiver: mpsc::UnboundedReceiver<Value>,
    sub_id: u64,
    manager: Arc<TerminalManager>,
}

impl Drop for MetadataSubscription {
    fn drop(&mut self) {
        self.manager.remove_subscriber(self.sub_id);
    }
}

pub(super) fn should_forward_stream_event(
    event: &TerminalEvent,
    thread_id: &str,
    terminal_id: &str,
    floor: &mut Option<u64>,
) -> bool {
    if event.thread_id() != thread_id || event.terminal_id() != terminal_id {
        return false;
    }
    if let Some(f) = *floor {
        if event.is_state_reset() {
            *floor = None;
        } else if event.sequence() <= f {
            return false;
        }
    }
    true
}

impl TerminalManager {
    pub(super) fn remove_subscriber(&self, id: u64) {
        self.subscribers.lock_unpoisoned().remove(&id);
    }

    pub(super) fn publish_event(&self, event: TerminalEvent) {
        let mut subscribers = self.subscribers.lock_unpoisoned();
        subscribers.retain(|_, tx| tx.send(event.clone()).is_ok());
    }

    pub fn subscribe(self: &Arc<Self>) -> EventSubscription {
        let (tx, rx) = mpsc::unbounded_channel();
        let id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        self.subscribers.lock_unpoisoned().insert(id, tx);
        EventSubscription {
            receiver: rx,
            id,
            manager: self.clone(),
        }
    }

    pub fn subscribe_metadata(self: &Arc<Self>) -> MetadataSubscription {
        // Register before snapshotting `sessions` so `subscribers` is never acquired
        // ahead of `sessions` (all publishers call `publish_event` under `sessions`).
        let (id, mut raw_rx) = self.register_raw_subscriber();
        let (terminals, mut initial_sequences) = {
            let sessions = self.sessions.lock_unpoisoned();
            let mut initial_sequences = HashMap::with_capacity(sessions.len());
            let mut list: Vec<(String, String, String, Value)> = sessions
                .iter()
                .map(|(key, s)| {
                    initial_sequences.insert(key.clone(), s.event_sequence);
                    (
                        s.updated_at.clone(),
                        s.thread_id.clone(),
                        s.terminal_id.clone(),
                        s.summary(),
                    )
                })
                .collect();
            list.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
            (
                list.into_iter().map(|(_, _, _, v)| v).collect::<Vec<_>>(),
                initial_sequences,
            )
        };
        let initial = json!({
            "type": "snapshot",
            "terminals": terminals,
            "managerId": self.manager_id,
        });
        let (tx, rx) = mpsc::unbounded_channel();
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(event) = raw_rx.recv().await {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                let key = SessionKey::new(event.thread_id(), event.terminal_id());
                if let Some(&floor) = initial_sequences.get(&key) {
                    if event.sequence() <= floor {
                        continue;
                    }
                    initial_sequences.remove(&key);
                }
                if let Some(meta) = manager.metadata_event_from_terminal_event(&event)
                    && tx.send(meta).is_err()
                {
                    return;
                }
            }
        });
        MetadataSubscription {
            initial,
            receiver: rx,
            sub_id: id,
            manager: self.clone(),
        }
    }

    pub(super) fn metadata_event_from_terminal_event(
        &self,
        event: &TerminalEvent,
    ) -> Option<Value> {
        match event {
            TerminalEvent::Output { .. } | TerminalEvent::Cleared { .. } => None,
            TerminalEvent::Closed {
                thread_id,
                terminal_id,
                ..
            } => Some(json!({
                "type": "remove",
                "threadId": thread_id,
                "terminalId": terminal_id,
            })),
            TerminalEvent::Started { .. }
            | TerminalEvent::Restarted { .. }
            | TerminalEvent::Exited { .. }
            | TerminalEvent::Error { .. }
            | TerminalEvent::Activity { .. } => {
                let key = SessionKey::new(event.thread_id(), event.terminal_id());
                let sessions = self.sessions.lock_unpoisoned();
                sessions.get(&key).map(|s| {
                    json!({
                        "type": "upsert",
                        "terminal": s.summary(),
                    })
                })
            }
        }
    }

    pub async fn observe_stream(
        self: &Arc<Self>,
        input: ObserveInput,
    ) -> Result<AttachStream, TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let _guard = lock.lock().await;
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let (sub_id, mut raw_rx) = self.register_raw_subscriber();
        let snapshot = {
            let sessions = self.sessions.lock_unpoisoned();
            let Some(session) = sessions.get(&key) else {
                drop(sessions);
                self.remove_subscriber(sub_id);
                return Err(TerminalError::SessionLookup {
                    thread_id: input.thread_id,
                    terminal_id: input.terminal_id,
                });
            };
            session.snapshot(input.supports_snapshot_sequence_state)
        };
        let initial_seq = snapshot.get("sequence").and_then(Value::as_u64);
        let mut pre_queued = Vec::new();
        while let Ok(ev) = raw_rx.try_recv() {
            if ev.thread_id() == input.thread_id
                && ev.terminal_id() == input.terminal_id
                && initial_seq.is_none_or(|seq| ev.sequence() > seq)
            {
                pre_queued.push(ev);
            }
        }
        Ok(self.open_stream_subscription(
            sub_id,
            pre_queued,
            raw_rx,
            input.thread_id,
            input.terminal_id,
            Some(snapshot),
            None,
            None,
        ))
    }

    pub fn resync_snapshot(&self, thread_id: &str, terminal_id: &str, supports_seq: bool) -> Value {
        let key = SessionKey::new(thread_id, terminal_id);
        let sessions = self.sessions.lock_unpoisoned();
        match sessions.get(&key) {
            Some(session) => json!({
                "type": "snapshot",
                "snapshot": session.snapshot(supports_seq),
            }),
            None => json!({
                "type": "closed",
                "threadId": thread_id,
                "terminalId": terminal_id,
            }),
        }
    }

    pub(super) fn register_raw_subscriber(&self) -> (u64, mpsc::UnboundedReceiver<TerminalEvent>) {
        let (raw_tx, raw_rx) = mpsc::unbounded_channel();
        let sub_id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        self.subscribers.lock_unpoisoned().insert(sub_id, raw_tx);
        (sub_id, raw_rx)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_stream_subscription(
        self: &Arc<Self>,
        sub_id: u64,
        pre_queued: Vec<TerminalEvent>,
        mut raw_rx: mpsc::UnboundedReceiver<TerminalEvent>,
        thread_id: String,
        terminal_id: String,
        initial_snapshot: Option<Value>,
        viewer_key: Option<String>,
        viewer_id: Option<String>,
    ) -> AttachStream {
        let initial_seq = initial_snapshot
            .as_ref()
            .and_then(|s| s.get("sequence"))
            .and_then(Value::as_u64);
        let initial = match initial_snapshot {
            Some(snapshot) => json!({ "type": "snapshot", "snapshot": snapshot }),
            None => json!({ "type": "closed", "threadId": thread_id, "terminalId": terminal_id }),
        };

        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let filter_thread = thread_id.clone();
        let filter_terminal = terminal_id.clone();
        tokio::spawn(async move {
            let mut floor = initial_seq;
            for event in pre_queued {
                if should_forward_stream_event(&event, &filter_thread, &filter_terminal, &mut floor)
                    && out_tx.send(event.to_attach_wire_json()).is_err()
                {
                    return;
                }
            }
            while let Some(event) = raw_rx.recv().await {
                if should_forward_stream_event(&event, &filter_thread, &filter_terminal, &mut floor)
                    && out_tx.send(event.to_attach_wire_json()).is_err()
                {
                    return;
                }
            }
        });

        AttachStream {
            initial,
            receiver: out_rx,
            sub_id,
            viewer_key,
            viewer_id,
            thread_id,
            terminal_id,
            manager: self.clone(),
        }
    }
}
