//! Subagents the agent starts itself, for flavors that report them (`extractSubagentUpdate`):
//! each shows as a subagent item of the turn and a child thread holding what it did.
//!
//! - this module: what a session keeps of them, and `emitSubagent` with the child's replies.
//! - [`tools`]: the tool calls of a child's own session.
//! - [`transcript`]: what the flavor reads of a child's transcript, and the tasks that follow it.
//! - [`carryover`]: subagents still working when their turn ended, and the ends they report later.
//!
//! A subagent outlives the turn that started it, so they live in [`Subagents`] by key, and a turn
//! and the carryover name them by key, as upstream's maps share the same objects.

mod carryover;
mod tools;
mod transcript;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_provider::event::ProviderEvent;
use tern_server_provider::ids;
use tern_server_provider::subagent_projection::{
    ChildThread, ConversationArtifacts, subagent_child_thread, subagent_conversation_artifacts,
    subagent_thread_title,
};
use tokio::sync::watch;

use super::replace::NewThread;
use super::state::State;
use super::{NativeIds, Session, native_ref, now};
use crate::adapter::flavor::{SubagentStatus, SubagentUpdate, TranscriptEntry};
use crate::adapter::schema;
use crate::model::AcpToolCallState;

pub(crate) use carryover::Carryover;
pub(crate) use transcript::FinalTranscript;

/// `ACP_SUBAGENT_TEXT_FLUSH_INTERVAL`.
const TEXT_FLUSH_INTERVAL: Duration = Duration::from_millis(400);

/// A key into [`Subagents`].
pub(crate) type SubagentKey = u64;

/// The `OrchestrationV2Subagent` a subagent is, as the adapter keeps it.
#[derive(Debug, Clone)]
pub(crate) struct Task {
    pub id: String,
    /// The session's driver.
    pub driver: &'static str,
    pub thread_id: String,
    pub run_id: Value,
    pub parent_node_id: String,
    pub provider_instance_id: String,
    pub provider_thread_id: Option<String>,
    pub child_thread_id: String,
    /// `nativeTaskRef.nativeId`.
    pub native_task_id: String,
    pub prompt: String,
    pub title: Option<String>,
    pub model: Option<String>,
    pub status: SubagentStatus,
    pub result: Option<String>,
    pub started_at: String,
    pub completed_at: Option<String>,
    pub updated_at: String,
}

impl Task {
    /// The record, as `subagent.updated` carries it.
    pub(crate) fn record(&self) -> Map<String, Value> {
        schema::subagent(&schema::object(json!({
            "id": self.id,
            "threadId": self.thread_id,
            "runId": self.run_id,
            "parentNodeId": self.parent_node_id,
            "origin": "provider_native",
            "createdBy": "agent",
            "driver": self.driver,
            "providerInstanceId": self.provider_instance_id,
            "providerThreadId": self.provider_thread_id,
            "childThreadId": self.child_thread_id,
            "nativeTaskRef": native_ref(self.driver, &self.native_task_id, "strong"),
            "prompt": self.prompt,
            "title": self.title,
            "model": self.model,
            "status": self.status.as_str(),
            "result": self.result,
            "startedAt": self.started_at,
            "completedAt": self.completed_at,
            "updatedAt": self.updated_at,
        })))
    }

    /// Sets the status, and when it ends.
    fn settle(&mut self, status: SubagentStatus, result: Option<String>, now: &str) {
        self.status = status;
        self.result = result;
        self.completed_at = status.is_terminal().then(|| now.to_owned());
        self.updated_at = now.to_owned();
    }
}

/// A small map that keeps insertion order, as a JavaScript `Map` iterates.
#[derive(Debug, Clone)]
pub(crate) struct Ordered<T> {
    entries: Vec<(String, T)>,
}

impl<T> Default for Ordered<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<T> Ordered<T> {
    pub(crate) fn get(&self, key: &str) -> Option<&T> {
        self.entries
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, value)| value)
    }

    pub(crate) fn set(&mut self, key: &str, value: T) {
        match self
            .entries
            .iter_mut()
            .find(|(candidate, _)| candidate == key)
        {
            Some(entry) => entry.1 = value,
            None => self.entries.push((key.to_owned(), value)),
        }
    }

    pub(crate) fn remove(&mut self, key: &str) {
        self.entries.retain(|(candidate, _)| candidate != key);
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &T)> {
        self.entries.iter().map(|(key, value)| (key, value))
    }
}

/// `ActiveAcpSubagent`.
#[derive(Debug)]
pub(crate) struct ActiveSubagent {
    pub task: Task,
    pub root_session_id: String,
    pub child_thread_id: String,
    pub child_root_node_id: String,
    pub turn_item_id: String,
    pub turn_item_ordinal: i64,
    pub provider_turn_id: String,
    pub parent_provider_thread_id: String,
    pub child_session_id: Option<String>,
    pub assistant_text: String,
    pub assistant_messages: HashMap<String, String>,
    /// Messages whose latest text waits for a delayed flush.
    pub pending_assistant_messages: HashSet<String>,
    pub child_item_ordinals: HashMap<String, i64>,
    pub next_child_ordinal: i64,
    pub terminal_status_projected: bool,
    pub tools: Ordered<AcpToolCallState>,
    pub tool_updates_skipped: HashMap<String, usize>,
    pub tool_started_at: HashMap<String, String>,
    /// ACP has no interrupted tool status; a forced interruption holds across late updates.
    pub interrupted_tool_ids: HashSet<String>,
    pub tool_session_ids: HashMap<String, String>,
    pub transcript_fingerprints: HashMap<String, String>,
    pub transcript_started_at: HashMap<String, String>,
    pub transcript_open_entries: Ordered<TranscriptEntry>,
    pub last_transcript_kinds: HashMap<String, &'static str>,
    /// Counts the transcript reads shown, so a follower's read that another read passed is
    /// dropped (`transcriptDrainPermit`).
    pub drain_serial: u64,
    /// Counts the transcript reads that showed something, so a last read made before one is
    /// not shown.
    pub shown_reads: u64,
    pub follower: Option<watch::Sender<bool>>,
    pub trailing_drain: Option<watch::Sender<bool>>,
}

impl ActiveSubagent {
    /// `resolveSubagentChildOrdinal`: an item's place in the child thread, from 101.
    pub(crate) fn child_ordinal(&mut self, native_item_id: &str) -> i64 {
        if let Some(ordinal) = self.child_item_ordinals.get(native_item_id) {
            return *ordinal;
        }
        let ordinal = self.next_child_ordinal;
        self.next_child_ordinal += 1;
        self.child_item_ordinals
            .insert(native_item_id.to_owned(), ordinal);
        ordinal
    }

    /// `acpSubagentHasPendingBackgroundWork`.
    pub(crate) fn has_pending_work(&self) -> bool {
        self.task.status.blocks_settlement() || !self.terminal_status_projected
    }

    /// `subagentTranscriptRepliesSettled`: every child's transcript ends in a reply.
    pub(crate) fn transcript_replies_settled(&self) -> bool {
        !self.last_transcript_kinds.is_empty()
            && self
                .last_transcript_kinds
                .values()
                .all(|kind| *kind == "assistant_message")
    }

    pub(crate) fn update_of(
        &self,
        status: SubagentStatus,
        result: Option<String>,
    ) -> SubagentUpdate {
        SubagentUpdate {
            native_task_id: self.task.native_task_id.clone(),
            prompt: self.task.prompt.clone(),
            title: self.task.title.clone(),
            model: self.task.model.clone(),
            status,
            child_session_id: self.child_session_id.clone(),
            result,
            suppress_normal_tool: Some(true),
        }
    }
}

/// Every subagent a session knows, by key.
#[derive(Debug, Default)]
pub(crate) struct Subagents {
    next: SubagentKey,
    entries: HashMap<SubagentKey, ActiveSubagent>,
}

impl Subagents {
    pub(crate) fn get(&self, key: SubagentKey) -> Option<&ActiveSubagent> {
        self.entries.get(&key)
    }

    pub(crate) fn get_mut(&mut self, key: SubagentKey) -> Option<&mut ActiveSubagent> {
        self.entries.get_mut(&key)
    }

    fn insert(&mut self, subagent: ActiveSubagent) -> SubagentKey {
        self.next += 1;
        self.entries.insert(self.next, subagent);
        self.next
    }

    /// Drops the subagents neither the turn nor the carryover names any more.
    pub(crate) fn retain(&mut self, live: &HashSet<SubagentKey>) {
        self.entries.retain(|key, _| live.contains(key));
    }
}

/// `ActiveAcpTurn`'s subagent maps.
#[derive(Debug, Default)]
pub(crate) struct TurnSubagents {
    /// `subagents`, by native task id, in the order they started.
    pub by_task: Ordered<SubagentKey>,
    /// `subagentsBySessionId`.
    pub by_session: HashMap<String, SubagentKey>,
    /// `pendingSubagentNotifications`: a child's replies that came before its session was known.
    pub pending_notifications: HashMap<String, Vec<Value>>,
}

impl TurnSubagents {
    pub(crate) fn keys(&self) -> Vec<SubagentKey> {
        self.by_task.iter().map(|(_, key)| *key).collect()
    }

    /// The subagent an update names, by its task or its child session.
    pub(crate) fn find(&self, update: &SubagentUpdate) -> Option<SubagentKey> {
        self.by_task
            .get(&update.native_task_id)
            .copied()
            .or_else(|| {
                update
                    .child_session_id
                    .as_ref()
                    .and_then(|session| self.by_session.get(session).copied())
            })
    }
}

impl Session {
    /// `extractSubagentUpdate`.
    pub(crate) fn subagent_update(&self, tool_call: &AcpToolCallState) -> Option<SubagentUpdate> {
        self.flavor.extract_subagent_update(tool_call)
    }

    /// `emitSubagent`: a subagent the turn's tool calls report, started, updated or ended.
    pub(crate) fn emit_subagent(&self, state: &mut State, reported: SubagentUpdate) {
        let Some(turn) = state.active_turn.as_ref() else {
            return;
        };
        // Providers with cancellation detection already classify their subagent failures; the
        // flavors here have none.
        let mut update = reported.clone();
        if turn.interrupted && reported.status == SubagentStatus::Failed {
            update.status = SubagentStatus::Interrupted;
        }
        // Hydration uses a new tool call id but names the original child by its task or session.
        let existing = turn.subagents.find(&update);
        if let Some(key) = existing
            && let Some(subagent) = state.subagents.get(key)
        {
            let current = subagent.task.status;
            if current.is_terminal() && !update.status.is_terminal() {
                return;
            }
            if current == update.status
                && update.status.is_terminal()
                && subagent.terminal_status_projected
            {
                return;
            }
        }
        // An empty-prompt hydration must match a known child; only a spawn starts one.
        if existing.is_none()
            && ((update.prompt.is_empty() && update.title.is_none())
                || update.suppress_normal_tool == Some(false))
        {
            return;
        }
        let now = now();
        let key = match existing {
            Some(key) => key,
            None => self.start_subagent(state, &update, &now),
        };
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let native_task_id = state
            .subagents
            .get(key)
            .map(|subagent| subagent.task.native_task_id.clone())
            .unwrap_or_default();
        turn.subagents.by_task.set(&native_task_id, key);
        if let Some(subagent) = state.subagents.get_mut(key) {
            let model = update
                .model
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty())
                .map(str::to_owned)
                .or_else(|| subagent.task.model.clone());
            subagent.task.model = model;
            let result = update.result.clone().or(subagent.task.result.clone());
            subagent.task.settle(update.status, result, &now);
        }
        if let Some(child_session_id) = update.child_session_id.clone() {
            self.adopt_child_session(state, key, &child_session_id);
        }
        if update.status.is_terminal() {
            self.stop_transcript_followers(state, key);
            self.drain_transcript(state, key, true);
            self.start_trailing_transcript_drain(state, key, update.status);
        }
        self.flush_subagent_assistant(state, key);
        let Some(subagent) = state.subagents.get(key) else {
            return;
        };
        // A failed child's result explains the failure; it is not the child's reply.
        if update.status != SubagentStatus::Running
            && reported.status != SubagentStatus::Failed
            && subagent.assistant_text.is_empty()
            && let Some(result) = update.result.clone()
        {
            self.emit_subagent_assistant(state, key, &result, false, None);
        }
        let Some(subagent) = state.subagents.get_mut(key) else {
            return;
        };
        let result = update
            .result
            .clone()
            .or_else(|| subagent.task.result.clone())
            .or_else(|| {
                (!subagent.assistant_text.is_empty()).then(|| subagent.assistant_text.clone())
            });
        subagent.task.settle(update.status, result, &now);
        let parent_provider_thread_id = state
            .active_turn
            .as_ref()
            .map(|turn| turn.provider_thread_id().to_owned())
            .unwrap_or_default();
        self.emit_subagent_rows(state, key, &parent_provider_thread_id, &now);
        let Some(subagent) = state.subagents.get_mut(key) else {
            return;
        };
        if update.status.is_terminal() {
            subagent.terminal_status_projected = true;
        } else {
            self.start_transcript_follower(state, key);
        }
    }

    /// A new subagent: its record, the child thread and the prompt it was given.
    fn start_subagent(&self, state: &mut State, update: &SubagentUpdate, now: &str) -> SubagentKey {
        let ids = NativeIds::of(self, state);
        let Some(turn) = state.active_turn.as_mut() else {
            return 0;
        };
        let native_task_id = update.native_task_id.clone();
        let instance_id = turn.input["modelSelection"]["instanceId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let node_id = ids.node(&native_task_id);
        let child_thread_id = ids::subagent_thread(
            self.driver,
            Some(&instance_id),
            &format!("{}:task:{native_task_id}", turn.native_thread_id),
            &HashSet::new(),
        );
        let child_root_node_id = ids.node(&format!("{native_task_id}:child-root"));
        let turn_item_id = ids.turn_item(&native_task_id);
        let turn_item_ordinal = turn.item_ordinal(&native_task_id);
        let subagent = ActiveSubagent {
            task: Task {
                driver: self.driver,
                id: node_id.clone(),
                thread_id: turn.thread_id().to_owned(),
                run_id: turn.run_id().clone(),
                parent_node_id: turn.root_node_id().to_owned(),
                provider_instance_id: instance_id.clone(),
                provider_thread_id: None,
                child_thread_id: child_thread_id.clone(),
                native_task_id: native_task_id.clone(),
                prompt: update.prompt.clone(),
                title: update.title.clone(),
                model: None,
                status: update.status,
                result: None,
                started_at: now.to_owned(),
                completed_at: None,
                updated_at: now.to_owned(),
            },
            root_session_id: turn.native_thread_id.clone(),
            child_thread_id: child_thread_id.clone(),
            child_root_node_id: child_root_node_id.clone(),
            turn_item_id,
            turn_item_ordinal,
            provider_turn_id: turn.provider_turn_id.clone(),
            parent_provider_thread_id: turn.provider_thread_id().to_owned(),
            child_session_id: None,
            assistant_text: String::new(),
            assistant_messages: HashMap::new(),
            pending_assistant_messages: HashSet::new(),
            child_item_ordinals: HashMap::new(),
            next_child_ordinal: 101,
            terminal_status_projected: false,
            tools: Ordered::default(),
            tool_updates_skipped: HashMap::new(),
            tool_started_at: HashMap::new(),
            interrupted_tool_ids: HashSet::new(),
            tool_session_ids: HashMap::new(),
            transcript_fingerprints: HashMap::new(),
            transcript_started_at: HashMap::new(),
            transcript_open_entries: Ordered::default(),
            last_transcript_kinds: HashMap::new(),
            drain_serial: 0,
            shown_reads: 0,
            follower: None,
            trailing_drain: None,
        };
        let model = update
            .model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty());
        let mut selection = turn.input["modelSelection"].clone();
        if let Some(model) = model {
            selection["model"] = json!(model);
        }
        let parent_thread = turn.input["appThread"].clone();
        let key = state.subagents.insert(subagent);
        let Some(turn) = state.active_turn.as_mut() else {
            return key;
        };
        turn.subagents.by_task.set(&native_task_id, key);
        let title = subagent_thread_title(
            parent_thread["title"].as_str().unwrap_or_default(),
            update.title.as_deref(),
            &update.prompt,
            turn.subagents.by_task.len(),
        );
        let thread = subagent_child_thread(ChildThread {
            parent_thread: &parent_thread,
            child_thread_id: &child_thread_id,
            parent_node_id: &node_id,
            active_provider_thread_id: None,
            provider_instance_id: &instance_id,
            model_selection: selection,
            title: &title,
            now,
            created_by: "agent",
            creation_source: "provider",
        });
        self.emit(ProviderEvent::AppThreadCreated {
            driver: self.driver.into(),
            app_thread: schema::app_thread(&thread),
            create_only: None,
        });
        let prompt_item_id = format!("{native_task_id}:prompt");
        let (message, item) = subagent_conversation_artifacts(ConversationArtifacts {
            message_id: &ids.message(&prompt_item_id),
            sender_thread_id: Some(turn.thread_id()),
            turn_item_id: &ids.turn_item(&prompt_item_id),
            thread_id: &child_thread_id,
            root_node_id: &child_root_node_id,
            provider_thread_id: None,
            provider_turn_id: None,
            native_item_ref: self.native_ref(&prompt_item_id, "weak"),
            role: "user",
            text: &update.prompt,
            workflow_script: None,
            ordinal: 100,
            now,
        });
        self.emit_message(&message);
        self.emit_turn_item(&item);
        key
    }

    /// The child's own session, once a report names it: its provider thread, and the replies
    /// that came before.
    fn adopt_child_session(&self, state: &mut State, key: SubagentKey, child_session_id: &str) {
        let Some(subagent) = state.subagents.get_mut(key) else {
            return;
        };
        if subagent.child_session_id.is_some() {
            return;
        }
        subagent.child_session_id = Some(child_session_id.to_owned());
        let child_thread_id = subagent.child_thread_id.clone();
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        turn.subagents
            .by_session
            .insert(child_session_id.to_owned(), key);
        let forked_from = json!({
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
        });
        let buffered = turn
            .subagents
            .pending_notifications
            .remove(child_session_id)
            .unwrap_or_default();
        let mut thread = self.new_provider_thread(NewThread {
            app_thread_id: &child_thread_id,
            session_id: child_session_id,
            item_identity_version: state.item_identity_version,
            owner_node_id: Value::Null,
            forked_from,
            context_usage: Value::Null,
        });
        if let Some(subagent) = state.subagents.get_mut(key) {
            subagent.task.provider_thread_id =
                thread.get("id").and_then(Value::as_str).map(str::to_owned);
        }
        state
            .provider_thread_by_session
            .insert(child_session_id.to_owned(), thread.clone());
        thread.insert("status".into(), json!("idle"));
        self.emit_provider_thread(&thread, false);
        for notification in &buffered {
            self.project_subagent_notification(state, key, notification);
        }
    }

    /// The subagent's node, its child's root node, its record and its turn item.
    pub(crate) fn emit_subagent_rows(
        &self,
        state: &State,
        key: SubagentKey,
        parent_provider_thread_id: &str,
        now: &str,
    ) {
        let Some(subagent) = state.subagents.get(key) else {
            return;
        };
        let task = &subagent.task;
        let reference = self.native_ref(&task.native_task_id, "strong");
        let status = task.status.as_str();
        self.emit_node(&schema::object(json!({
            "id": task.id,
            "threadId": task.thread_id,
            "runId": task.run_id,
            "parentNodeId": task.parent_node_id,
            "rootNodeId": task.parent_node_id,
            "kind": "subagent",
            "status": status,
            "countsForRun": false,
            "providerThreadId": parent_provider_thread_id,
            "providerTurnId": subagent.provider_turn_id,
            "nativeItemRef": reference,
            "runtimeRequestId": null,
            "checkpointScopeId": null,
            "startedAt": task.started_at,
            "completedAt": task.completed_at,
        })));
        self.emit_node(&schema::object(json!({
            "id": subagent.child_root_node_id,
            "threadId": subagent.child_thread_id,
            "runId": null,
            "parentNodeId": null,
            "rootNodeId": subagent.child_root_node_id,
            "kind": "root_turn",
            "status": status,
            "countsForRun": false,
            "providerThreadId": task.provider_thread_id,
            "providerTurnId": null,
            "nativeItemRef": reference,
            "runtimeRequestId": null,
            "checkpointScopeId": null,
            "startedAt": task.started_at,
            "completedAt": task.completed_at,
        })));
        self.emit(ProviderEvent::SubagentUpdated {
            driver: self.driver.into(),
            subagent: task.record(),
        });
        self.emit_turn_item(&schema::object(json!({
            "id": subagent.turn_item_id,
            "threadId": task.thread_id,
            "runId": task.run_id,
            "nodeId": task.id,
            "providerThreadId": parent_provider_thread_id,
            "providerTurnId": subagent.provider_turn_id,
            "nativeItemRef": reference,
            "parentItemId": null,
            "ordinal": subagent.turn_item_ordinal,
            "status": status,
            "title": task.title,
            "startedAt": task.started_at,
            "completedAt": task.completed_at,
            "updatedAt": now,
            "type": "subagent",
            "subagentId": task.id,
            "origin": "provider_native",
            "driver": self.driver,
            "providerInstanceId": task.provider_instance_id,
            "childThreadId": subagent.child_thread_id,
            "prompt": task.prompt,
            "result": task.result,
        })));
    }

    /// `emitSubagentAssistant`: the child's reply, `replace`d or appended. An appended reply
    /// that already shows waits for a flush, so a stream of chunks writes a few times a second.
    pub(crate) fn emit_subagent_assistant(
        &self,
        state: &mut State,
        key: SubagentKey,
        text: &str,
        replace: bool,
        message_id: Option<&str>,
    ) {
        if text.is_empty() && !replace {
            return;
        }
        let Some(subagent) = state.subagents.get_mut(key) else {
            return;
        };
        let native_item_id = format!(
            "{}:message:{}",
            subagent.task.native_task_id,
            message_id.unwrap_or("result")
        );
        let previous = subagent.assistant_messages.get(&native_item_id).cloned();
        let message_text = if replace {
            text.to_owned()
        } else {
            format!("{}{text}", previous.as_deref().unwrap_or_default())
        };
        subagent
            .assistant_messages
            .insert(native_item_id.clone(), message_text.clone());
        subagent.assistant_text = message_text;
        if !replace && previous.is_some() {
            if !subagent
                .pending_assistant_messages
                .insert(native_item_id.clone())
            {
                return;
            }
            let session = self.me.clone();
            tokio::spawn(async move {
                tokio::time::sleep(TEXT_FLUSH_INTERVAL).await;
                let Some(session) = session.upgrade() else {
                    return;
                };
                let mut state = session.lock();
                session.write_subagent_assistant(&mut state, key, &native_item_id, true);
            });
            return;
        }
        subagent.pending_assistant_messages.remove(&native_item_id);
        self.write_subagent_assistant(state, key, &native_item_id, false);
    }

    /// `flushPendingSubagentAssistant`: the replies waiting for a flush, now.
    pub(crate) fn flush_subagent_assistant(&self, state: &mut State, key: SubagentKey) {
        let pending: Vec<String> = match state.subagents.get(key) {
            Some(subagent) => subagent
                .pending_assistant_messages
                .iter()
                .cloned()
                .collect(),
            None => return,
        };
        for native_item_id in pending {
            self.write_subagent_assistant(state, key, &native_item_id, true);
        }
    }

    /// `writeSubagentAssistantUnlocked`.
    fn write_subagent_assistant(
        &self,
        state: &mut State,
        key: SubagentKey,
        native_item_id: &str,
        only_if_pending: bool,
    ) {
        let ids = NativeIds::of(self, state);
        let Some(subagent) = state.subagents.get_mut(key) else {
            return;
        };
        if only_if_pending && !subagent.pending_assistant_messages.remove(native_item_id) {
            return;
        }
        let Some(text) = subagent.assistant_messages.get(native_item_id).cloned() else {
            return;
        };
        let ordinal = subagent.child_ordinal(native_item_id);
        let (message, item) = subagent_conversation_artifacts(ConversationArtifacts {
            message_id: &ids.message(native_item_id),
            sender_thread_id: None,
            turn_item_id: &ids.turn_item(native_item_id),
            thread_id: &subagent.child_thread_id,
            root_node_id: &subagent.child_root_node_id,
            provider_thread_id: subagent.task.provider_thread_id.as_deref(),
            provider_turn_id: None,
            native_item_ref: self.native_ref(native_item_id, "weak"),
            role: "assistant",
            text: &text,
            workflow_script: None,
            ordinal,
            now: &now(),
        });
        self.emit_message(&message);
        self.emit_turn_item(&item);
    }

    /// The turn's subagents still working go `status` (`subagentsIdleOnTurnCompletion`, and the
    /// interruption a Stop gives them).
    pub(crate) fn settle_turn_subagents(&self, state: &mut State, status: SubagentStatus) {
        let keys = match state.active_turn.as_ref() {
            Some(turn) => turn.subagents.keys(),
            None => return,
        };
        for key in keys {
            let Some(subagent) = state.subagents.get(key) else {
                continue;
            };
            if !subagent.task.status.blocks_settlement() {
                continue;
            }
            let mut update = subagent.update_of(status, None);
            update.suppress_normal_tool = None;
            self.emit_subagent(state, update);
        }
    }

    /// Stops every transcript follower, as the session's end or a new agent ends their scope.
    pub(crate) fn stop_all_transcript_followers(&self, state: &mut State) {
        let keys: Vec<SubagentKey> = state.subagents.entries.keys().copied().collect();
        for key in keys {
            self.stop_transcript_followers(state, key);
        }
    }

    /// Flushes every reply of the turn's subagents that waits for a flush, as the turn ends:
    /// ingestion may stop at its end, before a delayed flush would run.
    pub(crate) fn flush_turn_subagents(&self, state: &mut State) {
        let keys = match state.active_turn.as_ref() {
            Some(turn) => turn.subagents.keys(),
            None => return,
        };
        for key in keys {
            self.flush_subagent_assistant(state, key);
        }
    }
}
