//! The reply's and the thinking's streamed text (`makeProviderTextDeltaCoalescer` with its two
//! users, `assistantDeltas` and `reasoningDeltas`).
//!
//! Deltas gather per item; one flush [`FLUSH_INTERVAL`] after the first unsent delta sends what
//! each item holds so far, and completing an item sends its final text and forgets it.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_provider::event::ProviderEvent;
use tern_server_provider::{ids, schema};

use super::state::{ActiveTurn, State};
use super::{Session, now};
use crate::adapter::instance::DRIVER;

/// `flushIntervalMs`.
pub(crate) const FLUSH_INTERVAL: Duration = Duration::from_millis(50);

/// Which text an update carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextKind {
    Assistant,
    Reasoning,
}

#[derive(Debug, Clone)]
struct Buffered {
    text: String,
    dirty: bool,
}

/// One coalescer's items, by turn and item.
#[derive(Debug, Default)]
pub(crate) struct TextBuffers {
    items: HashMap<(String, String), Buffered>,
    /// A flush is on its way.
    scheduled: bool,
}

/// What a flush or a completion sends for an item.
struct Update {
    turn_id: String,
    item_id: String,
    text: String,
    completed: bool,
}

impl Session {
    fn buffers(state: &mut State, kind: TextKind) -> &mut TextBuffers {
        match kind {
            TextKind::Assistant => &mut state.assistant_text,
            TextKind::Reasoning => &mut state.reasoning_text,
        }
    }

    /// `append`: the delta joins its item, and the first unsent one schedules a flush.
    pub(crate) fn append_text(
        &self,
        state: &mut State,
        kind: TextKind,
        turn_id: &str,
        item_id: &str,
        delta: &str,
    ) {
        if delta.is_empty() {
            return;
        }
        let buffers = Self::buffers(state, kind);
        let entry = buffers
            .items
            .entry((turn_id.to_owned(), item_id.to_owned()))
            .or_insert(Buffered {
                text: String::new(),
                dirty: false,
            });
        entry.text.push_str(delta);
        entry.dirty = true;
        if buffers.scheduled {
            return;
        }
        buffers.scheduled = true;
        let session = self.this.clone();
        tokio::spawn(async move {
            tokio::time::sleep(FLUSH_INTERVAL).await;
            let Some(session) = session.upgrade() else {
                return;
            };
            let mut state = session.lock();
            Self::buffers(&mut state, kind).scheduled = false;
            session.drain(&mut state, kind, |_| true, false, true);
        });
    }

    /// `complete`: the item's final text, given or gathered, sent once and forgotten. Returns
    /// that text.
    pub(crate) fn complete_text(
        &self,
        state: &mut State,
        kind: TextKind,
        turn_id: &str,
        item_id: &str,
        final_text: Option<&str>,
        emit_empty: bool,
    ) -> String {
        let key = (turn_id.to_owned(), item_id.to_owned());
        let existing = Self::buffers(state, kind).items.remove(&key);
        let text = match final_text {
            Some(text) => text.to_owned(),
            None => existing.map(|buffered| buffered.text).unwrap_or_default(),
        };
        if emit_empty || !text.is_empty() {
            self.send_text(
                state,
                kind,
                Update {
                    turn_id: key.0,
                    item_id: key.1,
                    text: text.clone(),
                    completed: true,
                },
            );
        }
        text
    }

    /// `flushTurn`: every item of the turn sent as complete and forgotten.
    pub(crate) fn flush_turn_text(&self, state: &mut State, kind: TextKind, turn_id: &str) {
        self.drain(state, kind, |(turn, _)| turn == turn_id, true, false);
    }

    fn drain(
        &self,
        state: &mut State,
        kind: TextKind,
        matches: impl Fn(&(String, String)) -> bool,
        completed: bool,
        only_dirty: bool,
    ) {
        let buffers = Self::buffers(state, kind);
        let mut keys: Vec<(String, String)> = buffers
            .items
            .iter()
            .filter(|(key, buffered)| matches(key) && (!only_dirty || buffered.dirty))
            .map(|(key, _)| key.clone())
            .collect();
        keys.sort();
        let mut updates = Vec::new();
        for key in keys {
            let text = if completed {
                buffers.items.remove(&key).map(|buffered| buffered.text)
            } else {
                buffers.items.get_mut(&key).map(|buffered| {
                    buffered.dirty = false;
                    buffered.text.clone()
                })
            };
            if let Some(text) = text {
                updates.push(Update {
                    turn_id: key.0,
                    item_id: key.1,
                    text,
                    completed,
                });
            }
        }
        for update in updates {
            self.send_text(state, kind, update);
        }
    }

    fn send_text(&self, state: &mut State, kind: TextKind, update: Update) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if turn.native_turn_id != update.turn_id || update.text.is_empty() {
            return;
        }
        match kind {
            TextKind::Reasoning => self.send_reasoning(turn, update),
            TextKind::Assistant => {
                let Some(item) = turn.assistant.stream_items.get(&update.item_id).cloned() else {
                    return;
                };
                turn.assistant
                    .emitted_native_item_ids
                    .insert(update.item_id.clone());
                let status = if update.completed {
                    item.status
                } else {
                    "running"
                };
                self.publish_assistant(
                    turn,
                    &update.item_id,
                    &update.text,
                    status,
                    &item.started_at,
                    Some(&item.started_at),
                    &now(),
                    false,
                );
            }
        }
    }

    fn send_reasoning(&self, turn: &mut ActiveTurn, update: Update) {
        let Some(block) = turn.reasoning.blocks.get_mut(&update.item_id) else {
            return;
        };
        block.text = update.text.clone();
        let block = block.clone();
        let now = now();
        let item = schema::object(json!({
            "id": ids::provider_item(DRIVER, &update.item_id),
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "nodeId": turn.root_node_id(),
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
            "nativeItemRef": native_ref(&update.item_id, "strong"),
            "parentItemId": null,
            "ordinal": block.ordinal,
            "type": "reasoning",
            "title": "Thinking",
            "text": update.text,
            "streaming": !update.completed,
            "status": if update.completed { "completed" } else { "running" },
            "startedAt": block.started_at,
            "completedAt": if update.completed { json!(now) } else { Value::Null },
            "updatedAt": now,
        }));
        self.emit_turn_item(item);
    }

    /// `ensureReasoningBlock`.
    pub(crate) fn ensure_reasoning_block(turn: &mut ActiveTurn, item_id: &str) {
        if turn.reasoning.blocks.contains_key(item_id) {
            return;
        }
        let ordinal = turn.item_ordinal(item_id);
        turn.reasoning.blocks.insert(
            item_id.to_owned(),
            super::state::ReasoningBlock {
                started_at: now(),
                ordinal,
                text: String::new(),
            },
        );
    }

    /// `publishAssistantArtifacts` with `buildAssistantArtifacts`: the reply's node, message and
    /// turn item.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn publish_assistant(
        &self,
        turn: &mut ActiveTurn,
        native_item_id: &str,
        text: &str,
        status: &str,
        started_at: &str,
        created_at: Option<&str>,
        completed_at: &str,
        final_answer: bool,
    ) {
        let ordinal = turn.item_ordinal(native_item_id);
        let node_id = ids::provider_item_node(DRIVER, native_item_id);
        let message_id = ids::provider_item_message(DRIVER, native_item_id);
        let reference = native_ref(native_item_id, "strong");
        let streaming = status == "running";
        let completed = if streaming {
            Value::Null
        } else {
            json!(completed_at)
        };
        self.emit(ProviderEvent::NodeUpdated {
            driver: DRIVER.into(),
            node: schema::node(&schema::object(json!({
                "id": node_id,
                "threadId": turn.thread_id(),
                "runId": turn.run_id(),
                "parentNodeId": turn.root_node_id(),
                "rootNodeId": turn.root_node_id(),
                "kind": "assistant_message",
                "status": status,
                "countsForRun": false,
                "providerThreadId": turn.provider_thread_id(),
                "providerTurnId": turn.provider_turn_id,
                "nativeItemRef": reference,
                "runtimeRequestId": null,
                "checkpointScopeId": null,
                "startedAt": started_at,
                "completedAt": completed,
            }))),
        });
        self.emit(ProviderEvent::MessageUpdated {
            driver: DRIVER.into(),
            message: schema::object(json!({
                "createdBy": "agent",
                "creationSource": "provider",
                "id": message_id,
                "threadId": turn.thread_id(),
                "runId": turn.run_id(),
                "nodeId": node_id,
                "role": "assistant",
                "text": text,
                "attachments": [],
                "streaming": streaming,
                "createdAt": created_at.unwrap_or(completed_at),
                "updatedAt": completed_at,
            })),
        });
        let mut item = schema::object(json!({
            "id": ids::provider_item(DRIVER, native_item_id),
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "nodeId": node_id,
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
            "nativeItemRef": reference,
            "parentItemId": null,
            "ordinal": ordinal,
            "status": status,
            "title": null,
            "startedAt": started_at,
            "completedAt": completed,
            "updatedAt": completed_at,
            "type": "assistant_message",
        }));
        if final_answer {
            item.insert("phase".into(), json!("final_answer"));
        }
        item.insert("messageId".into(), json!(message_id));
        item.insert("text".into(), json!(text));
        item.insert("streaming".into(), json!(streaming));
        self.emit_turn_item(item);
    }

    /// `emitAssistantTextArtifacts`: a reply no stream sent, once. Returns when it started.
    pub(crate) fn emit_assistant_text(
        &self,
        turn: &mut ActiveTurn,
        native_item_id: &str,
        text: &str,
    ) -> Option<String> {
        if !turn
            .assistant
            .emitted_native_item_ids
            .insert(native_item_id.to_owned())
        {
            return None;
        }
        let now = now();
        self.publish_assistant(
            turn,
            native_item_id,
            text,
            "completed",
            &now,
            None,
            &now,
            false,
        );
        Some(now)
    }

    /// `cutOffStreamedText`: streamed text no snapshot will complete ends where it stopped.
    pub(crate) fn cut_off_streamed_text(&self, state: &mut State) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        for item in turn.assistant.stream_items.values_mut() {
            item.status = "interrupted";
        }
        let turn_id = turn.native_turn_id.clone();
        self.flush_turn_text(state, TextKind::Assistant, &turn_id);
    }

    pub(crate) fn emit_turn_item(&self, item: serde_json::Map<String, Value>) {
        self.emit(ProviderEvent::TurnItemUpdated {
            driver: DRIVER.into(),
            turn_item: schema::turn_item(&item),
            session_scoped: None,
        });
    }
}

/// A native reference of Claude's.
pub(crate) fn native_ref(native_id: &str, strength: &str) -> Value {
    json!({ "driver": DRIVER, "nativeId": native_id, "strength": strength })
}
