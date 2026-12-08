//! A turn's text streams: the user's echoed message, the reply and the reasoning
//! (`textStreamFor`, `writeTextSegment`, `publishTextSegment` and the segment bookkeeping).
//!
//! A segment's first text is sent at once; later text is coalesced into one snapshot per
//! [`FLUSH_INTERVAL`], and closing the segment sends its final text, which makes a pending flush
//! a no-op.

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::state::{State, TextKind, TextSegment};
use super::{NativeIds, Session, native_ref, now};
use crate::adapter::schema::object;
use crate::adapter::tool_item::acp_unnamed_text_ends_inside_code;

/// `ACP_TEXT_FLUSH_INTERVAL`.
pub(crate) const FLUSH_INTERVAL: Duration = Duration::from_millis(50);

const KINDS: [TextKind; 3] = [TextKind::User, TextKind::Reasoning, TextKind::Assistant];

impl Session {
    /// `writeTextSegment`: the segment's node (on open and close), message and turn item.
    fn write_text_segment(
        &self,
        state: &mut State,
        kind: TextKind,
        segment: &mut TextSegment,
        completed: bool,
    ) {
        let emits_node = completed || !segment.emitted;
        segment.emitted = true;
        segment.dirty = false;
        let ids = NativeIds::of(self, state);
        let node_id = ids.node(&segment.native_item_id);
        let turn_item_id = ids.turn_item(&segment.native_item_id);
        let message_id = ids.message(&segment.native_item_id);
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let now = now();
        let ordinal = turn.item_ordinal(&segment.native_item_id);
        let reference = native_ref(&segment.native_item_id, "weak");
        let status = if completed { "completed" } else { "running" };
        let completed_at = if completed { json!(now) } else { Value::Null };
        if kind != TextKind::User && emits_node {
            self.emit_node(&object(json!({
                "id": node_id,
                "threadId": turn.thread_id(),
                "runId": turn.run_id(),
                "parentNodeId": turn.root_node_id(),
                "rootNodeId": turn.root_node_id(),
                "kind": if kind == TextKind::Assistant { "assistant_message" } else { "reasoning" },
                "status": status,
                "countsForRun": false,
                "providerThreadId": turn.provider_thread_id(),
                "providerTurnId": turn.provider_turn_id,
                "nativeItemRef": reference,
                "runtimeRequestId": null,
                "checkpointScopeId": null,
                "startedAt": segment.started_at,
                "completedAt": completed_at,
            })));
        }
        let base = |node: &str| {
            json!({
                "id": turn_item_id,
                "threadId": turn.thread_id(),
                "runId": turn.run_id(),
                "nodeId": node,
                "providerThreadId": turn.provider_thread_id(),
                "providerTurnId": turn.provider_turn_id,
                "nativeItemRef": reference,
                "parentItemId": null,
                "ordinal": ordinal,
                "status": status,
                "title": null,
                "startedAt": segment.started_at,
                "completedAt": completed_at,
                "updatedAt": now,
            })
        };
        if kind == TextKind::Reasoning {
            let mut item = base(&node_id);
            item["type"] = json!("reasoning");
            item["text"] = json!(segment.text);
            item["streaming"] = json!(!completed);
            self.emit_turn_item(&object(item));
            return;
        }
        let message_node_id = if kind == TextKind::User {
            turn.root_node_id().to_owned()
        } else {
            node_id.clone()
        };
        let message = object(json!({
            "createdBy": if kind == TextKind::User { "user" } else { "agent" },
            "creationSource": "provider",
            "id": message_id,
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "nodeId": message_node_id,
            "role": kind.as_str(),
            "text": segment.text,
            "attachments": [],
            "streaming": !completed,
            "createdAt": segment.started_at,
            "updatedAt": now,
        }));
        self.emit_message(&message);
        let mut item = base(&message_node_id);
        if kind == TextKind::User {
            item["createdBy"] = json!("user");
            item["creationSource"] = json!("provider");
            item["type"] = json!("user_message");
            item["messageId"] = json!(message_id);
            item["inputIntent"] = json!("turn_start");
            item["text"] = json!(segment.text);
            item["attachments"] = json!([]);
        } else {
            item["type"] = json!("assistant_message");
            if segment.final_answer {
                item["phase"] = json!("final_answer");
            }
            item["messageId"] = json!(message_id);
            item["text"] = json!(segment.text);
            item["streaming"] = json!(!completed);
        }
        self.emit_turn_item(&object(item));
        if completed {
            remember_snapshot_message(state, message);
        }
    }

    /// `emitTextSegment` for the stream's current segment. With `flush_of`, a delayed flush:
    /// only while that segment is still current and has unsent text.
    fn emit_text_segment(
        &self,
        state: &mut State,
        kind: TextKind,
        completed: bool,
        flush_of: Option<u64>,
    ) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let Some(mut segment) = turn.stream(kind).current.take() else {
            return;
        };
        if let Some(serial) = flush_of
            && (segment.serial != serial || !segment.dirty)
        {
            turn.stream(kind).current = Some(segment);
            return;
        }
        self.write_text_segment(state, kind, &mut segment, completed);
        if let Some(turn) = state.active_turn.as_mut() {
            turn.stream(kind).current = Some(segment);
        }
    }

    /// `publishTextSegment`.
    fn publish_text_segment(&self, state: &mut State, kind: TextKind) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let Some(segment) = turn.stream(kind).current.as_mut() else {
            return;
        };
        if !segment.emitted {
            self.emit_text_segment(state, kind, false, None);
            return;
        }
        if segment.dirty {
            return;
        }
        segment.dirty = true;
        let serial = segment.serial;
        let Some(session) = self.arc() else { return };
        tokio::spawn(async move {
            tokio::time::sleep(FLUSH_INTERVAL).await;
            let mut state = session.lock();
            session.emit_text_segment(&mut state, kind, false, Some(serial));
        });
    }

    /// `closeTextStream`.
    pub(crate) fn close_text_stream(&self, state: &mut State, kind: TextKind) {
        let has_segment = state
            .active_turn
            .as_mut()
            .is_some_and(|turn| turn.stream(kind).current.is_some());
        if !has_segment {
            return;
        }
        self.emit_text_segment(state, kind, true, None);
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let Some(segment) = turn.stream(kind).current.take() else {
            return;
        };
        if let Some(source) = &segment.source_message_id {
            turn.stream(kind)
                .closed_named_segments
                .insert(source.clone(), segment.clone());
        }
        if kind == TextKind::Assistant {
            let closing = &mut turn.closing_assistant_segments;
            closing.retain(|closed| closed.native_item_id != segment.native_item_id);
            closing.push(segment);
        }
    }

    /// `markClosingAssistantSegments`: every reply but the last closed before the turn ended
    /// becomes a final answer too.
    pub(crate) fn mark_closing_assistant_segments(&self, state: &mut State) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let count = turn.closing_assistant_segments.len();
        if count < 2 {
            return;
        }
        let mut closing = std::mem::take(&mut turn.closing_assistant_segments);
        for segment in closing.iter_mut().take(count - 1) {
            if segment.final_answer {
                continue;
            }
            segment.final_answer = true;
            self.write_text_segment(state, TextKind::Assistant, segment, true);
        }
        if let Some(turn) = state.active_turn.as_mut() {
            turn.closing_assistant_segments = closing;
        }
    }

    /// `closeTextStreams`.
    pub(crate) fn close_text_streams(&self, state: &mut State) {
        for kind in KINDS {
            self.close_text_stream(state, kind);
        }
    }

    /// `closeTextStreamsForNewTool`: a named segment, or one cut inside code, stays open.
    pub(crate) fn close_text_streams_for_new_tool(&self, state: &mut State) {
        for kind in [TextKind::Assistant, TextKind::Reasoning] {
            let keep = state.active_turn.as_mut().is_some_and(|turn| {
                turn.stream(kind).current.as_ref().is_some_and(|segment| {
                    segment.source_message_id.is_some()
                        || acp_unnamed_text_ends_inside_code(&segment.text)
                })
            });
            if !keep {
                self.close_text_stream(state, kind);
            }
        }
        self.close_text_stream(state, TextKind::User);
        if let Some(turn) = state.active_turn.as_mut() {
            turn.closing_assistant_segments.clear();
        }
    }

    /// `openTextSegment`.
    fn open_text_segment(&self, state: &mut State, kind: TextKind, source: Option<String>) {
        let serial = state.serial();
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let native_turn_id = turn.native_turn_id.clone();
        let stream = turn.stream(kind);
        let closed = source
            .as_ref()
            .and_then(|source| stream.closed_named_segments.get(source))
            .cloned();
        let segment = match closed {
            Some(closed) => TextSegment {
                serial,
                emitted: false,
                dirty: false,
                ..closed
            },
            None => {
                let native_item_id = match &source {
                    None => format!("{native_turn_id}:{}:{}", kind.as_str(), stream.next_segment),
                    Some(source) => format!("{native_turn_id}:{}:message:{source}", kind.as_str()),
                };
                stream.next_segment += 1;
                TextSegment {
                    serial,
                    native_item_id,
                    started_at: now(),
                    source_message_id: source,
                    text: String::new(),
                    emitted: false,
                    dirty: false,
                    final_answer: false,
                }
            }
        };
        stream.current = Some(segment);
    }

    /// `appendText`.
    pub(crate) fn append_text(
        &self,
        state: &mut State,
        kind: TextKind,
        text: &str,
        message_id: Option<&str>,
    ) {
        if text.is_empty() {
            return;
        }
        for other in KINDS {
            if other != kind {
                self.close_text_stream(state, other);
            }
        }
        let source = message_id.filter(|id| !id.is_empty()).map(str::to_owned);
        let switches = state.active_turn.as_mut().is_some_and(|turn| {
            turn.stream(kind).current.as_ref().is_some_and(|current| {
                source.is_some()
                    && current.source_message_id.is_some()
                    && current.source_message_id != source
            })
        });
        if switches {
            self.close_text_stream(state, kind);
        }
        let opens = state
            .active_turn
            .as_mut()
            .is_some_and(|turn| turn.stream(kind).current.is_none());
        if opens {
            self.open_text_segment(state, kind, source.clone());
        }
        let Some(segment) = state
            .active_turn
            .as_mut()
            .and_then(|turn| turn.stream(kind).current.as_mut())
        else {
            return;
        };
        if segment.source_message_id.is_none() && source.is_some() {
            segment.source_message_id = source;
        }
        segment.text.push_str(text);
        self.publish_text_segment(state, kind);
    }

    /// `replaceText`.
    pub(crate) fn replace_text(
        &self,
        state: &mut State,
        kind: TextKind,
        text: &str,
        message_id: Option<&str>,
    ) {
        for other in KINDS {
            if other != kind {
                self.close_text_stream(state, other);
            }
        }
        let source = message_id.map(str::to_owned);
        let same = state.active_turn.as_mut().is_some_and(|turn| {
            turn.stream(kind)
                .current
                .as_ref()
                .is_some_and(|segment| segment.source_message_id == source)
        });
        if !same {
            self.close_text_stream(state, kind);
            self.open_text_segment(state, kind, source);
        }
        if let Some(segment) = state
            .active_turn
            .as_mut()
            .and_then(|turn| turn.stream(kind).current.as_mut())
        {
            segment.text = text.to_owned();
        }
        self.publish_text_segment(state, kind);
    }
}

/// `rememberSnapshotMessage`.
pub(crate) fn remember_snapshot_message(state: &mut State, message: Map<String, Value>) {
    let key = message["id"].as_str().unwrap_or_default().to_owned();
    if !state.snapshot.messages.contains_key(&key) {
        state.snapshot.order.push(key.clone());
    }
    state.snapshot.messages.insert(key, message);
}
