//! What the flavor reads of a subagent's transcript (`readSubagentTranscript`), shown in the
//! child thread: a follower polls it while the child works, a last read settles it when the
//! child ends, and a trailing read waits for the reply a child that went idle still writes.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_acp_core::flavor::{
    Sibling, SubagentStatus, ToolCallFiles, TranscriptEntry, TranscriptKind, TranscriptRequest,
};
use tern_server_acp_core::model::{
    AcpParsedSessionEvent, AcpToolCallStatus, extract_mcp_tool_call_identity,
    parse_session_update_event,
};
use tern_server_acp_core::policy::unknown_record;
use tern_server_provider::event::ProviderEvent;
use tern_server_provider::failure::{ProviderFailureInput, make_provider_failure};
use tern_server_provider::mcp_tool_presentation::mcp_tool_presentation;
use tern_server_provider::subagent_projection::{
    ConversationArtifacts, subagent_conversation_artifacts,
};
use tokio::sync::watch;

use super::super::state::State;
use super::super::{NativeIds, Session, now};
use super::SubagentKey;
use crate::adapter::schema;
use crate::adapter::tool_item::{
    ProjectedToolStatus, acp_mcp_tool_call_output, is_completed_status, standard_tool_item,
    tool_status,
};

/// A last read of a subagent's transcript made off the lock: what it asked, how many reads were
/// shown when it was made, and what it found.
#[derive(Debug)]
pub(crate) struct FinalTranscript {
    request: TranscriptRequest,
    shown_reads: u64,
    entries: Vec<TranscriptEntry>,
}

/// `ACP_SUBAGENT_TRANSCRIPT_POLL_MS`: the follower's wait, longer while nothing changes.
const POLL_MS: [u64; 3] = [1_000, 2_000, 5_000];
/// `ACP_SUBAGENT_TRAILING_DRAIN_POLL_MS`: a child can report idle before its transcript records
/// the closing reply.
const TRAILING_POLL_MS: [u64; 10] = [
    500, 1_000, 1_500, 2_000, 2_000, 3_000, 4_000, 5_000, 5_000, 6_000,
];

/// `acpSubagentTranscriptEntryFingerprint`: what an entry shows, so one shown already is not
/// shown again.
fn fingerprint(entry: &TranscriptEntry) -> String {
    let kind = entry.kind.name();
    match &entry.kind {
        TranscriptKind::Reasoning {
            text,
            running,
            title,
        } => json!([
            kind,
            if *running { "running" } else { "completed" },
            title,
            text
        ]),
        TranscriptKind::AssistantMessage { text } | TranscriptKind::UserMessage { text } => {
            json!([kind, text])
        }
        TranscriptKind::Error { message } => json!([kind, message]),
        TranscriptKind::Tool {
            tool_call,
            interrupted,
        } => json!([
            kind,
            interrupted.then_some("interrupted"),
            tool_call.status.map(AcpToolCallStatus::as_str),
            tool_call.kind,
            tool_call.title,
            tool_call.command,
            tool_call.data,
        ]),
    }
    .to_string()
}

/// Waits `millis`, or until `stop` turns true; true when stopped.
async fn wait_or_stop(stop: &mut watch::Receiver<bool>, millis: u64) -> bool {
    tokio::select! {
        stopped = stop.wait_for(|stopped| *stopped) => stopped.is_ok(),
        () = tokio::time::sleep(Duration::from_millis(millis)) => false,
    }
}

impl Session {
    /// `projectSubagentTranscriptEntry`: true when the entry showed something new.
    fn project_transcript_entry(
        &self,
        state: &mut State,
        key: SubagentKey,
        entry: &TranscriptEntry,
    ) -> bool {
        let ids = NativeIds::of(self, state);
        let Some(subagent) = state.subagents.get_mut(key) else {
            return false;
        };
        let print = fingerprint(entry);
        if subagent.transcript_fingerprints.get(&entry.item_id) == Some(&print) {
            return false;
        }
        subagent
            .transcript_fingerprints
            .insert(entry.item_id.clone(), print);
        let native_item_id = format!(
            "{}:{}:transcript:{}",
            subagent.root_session_id, subagent.task.native_task_id, entry.item_id
        );
        let now = now();
        let started_at = subagent
            .transcript_started_at
            .entry(entry.item_id.clone())
            .or_insert_with(|| entry.created_at.clone().unwrap_or_else(|| now.clone()))
            .clone();
        let ordinal = subagent.child_ordinal(&native_item_id);
        let reference = self.native_ref(&native_item_id, "strong");
        let child_thread_id = subagent.child_thread_id.clone();
        let child_root_node_id = subagent.child_root_node_id.clone();
        let provider_thread_id = subagent.task.provider_thread_id.clone();
        let parent_thread_id = subagent.task.thread_id.clone();
        let base = |status: &str, title: Value, completed_at: Value| {
            schema::object(json!({
                "id": ids.turn_item(&native_item_id),
                "threadId": child_thread_id,
                "runId": null,
                "nodeId": child_root_node_id,
                "providerThreadId": provider_thread_id,
                "providerTurnId": null,
                "nativeItemRef": reference,
                "parentItemId": null,
                "ordinal": ordinal,
                "status": status,
                "title": title,
                "startedAt": started_at,
                "completedAt": completed_at,
                "updatedAt": now,
            }))
        };
        let item = match &entry.kind {
            TranscriptKind::Reasoning {
                text,
                running,
                title,
            } => {
                let mut item = base(
                    if *running { "running" } else { "completed" },
                    json!(title.as_deref().unwrap_or("Thinking")),
                    if *running { Value::Null } else { json!(now) },
                );
                item.insert("type".into(), json!("reasoning"));
                item.insert("text".into(), json!(text));
                item.insert("streaming".into(), json!(running));
                if *running {
                    subagent
                        .transcript_open_entries
                        .set(&entry.item_id, entry.clone());
                } else {
                    subagent.transcript_open_entries.remove(&entry.item_id);
                }
                item
            }
            TranscriptKind::AssistantMessage { text } | TranscriptKind::UserMessage { text } => {
                let user = matches!(entry.kind, TranscriptKind::UserMessage { .. });
                let at = entry.created_at.clone().unwrap_or_else(|| now.clone());
                let (message, item) = subagent_conversation_artifacts(ConversationArtifacts {
                    message_id: &ids.message(&native_item_id),
                    sender_thread_id: user.then_some(parent_thread_id.as_str()),
                    turn_item_id: &ids.turn_item(&native_item_id),
                    thread_id: &child_thread_id,
                    root_node_id: &child_root_node_id,
                    provider_thread_id: provider_thread_id.as_deref(),
                    provider_turn_id: None,
                    native_item_ref: self.native_ref(&native_item_id, "weak"),
                    role: if user { "user" } else { "assistant" },
                    text,
                    workflow_script: None,
                    ordinal,
                    now: &at,
                });
                if !user {
                    subagent
                        .assistant_messages
                        .insert(native_item_id.clone(), text.clone());
                    subagent.assistant_text = text.clone();
                }
                self.emit_message(&message);
                item
            }
            TranscriptKind::Error { message } => {
                let mut item = base("failed", Value::Null, json!(now));
                item.insert("type".into(), json!("error"));
                let failure = self.flavor.usage_limit(message).unwrap_or_else(|| {
                    make_provider_failure(&ProviderFailureInput {
                        class: Some("provider_error"),
                        message: Some(message),
                        ..ProviderFailureInput::default()
                    })
                });
                item.insert("failure".into(), failure);
                item
            }
            TranscriptKind::Tool {
                tool_call,
                interrupted,
            } => {
                let status = if *interrupted {
                    ProjectedToolStatus::Interrupted
                } else {
                    tool_status(tool_call.status)
                };
                if matches!(
                    status,
                    ProjectedToolStatus::Running
                        | ProjectedToolStatus::Pending
                        | ProjectedToolStatus::Waiting
                ) {
                    subagent
                        .transcript_open_entries
                        .set(&entry.item_id, entry.clone());
                } else {
                    subagent.transcript_open_entries.remove(&entry.item_id);
                }
                let completed_at = if is_completed_status(status) {
                    json!(now)
                } else {
                    Value::Null
                };
                let base = base(status.as_str(), json!(tool_call.title), completed_at);
                match extract_mcp_tool_call_identity(tool_call, &[]) {
                    Some(identity) => {
                        let raw_input = unknown_record(tool_call.data.get("rawInput"));
                        let raw_output = tool_call
                            .data
                            .get("rawOutput")
                            .filter(|output| !output.is_null())
                            .or_else(|| tool_call.data.get("content"));
                        let source = unknown_record(raw_output)
                            .and_then(|record| {
                                unknown_record(record.get("result")).or(Some(record))
                            })
                            .and_then(|record| unknown_record(record.get("_meta")))
                            .and_then(|meta| meta.get("source"))
                            .cloned();
                        let mut presentation = json!({
                            "serverName": identity.server,
                            "toolName": identity.tool,
                        });
                        if let Some(source) = source {
                            presentation["source"] = source;
                        }
                        let mut item = base;
                        if let Value::Object(presentation) = mcp_tool_presentation(&presentation) {
                            item.extend(presentation);
                        }
                        item.insert("type".into(), json!("dynamic_tool"));
                        item.insert(
                            "toolName".into(),
                            json!(format!("{}.{}", identity.server, identity.tool)),
                        );
                        let input = identity
                            .input
                            .clone()
                            .or_else(|| {
                                raw_input
                                    .and_then(|record| unknown_record(record.get("arguments")))
                                    .cloned()
                            })
                            .or_else(|| raw_input.cloned())
                            .unwrap_or_default();
                        item.insert("input".into(), Value::Object(input));
                        if let Some(raw_output) = raw_output {
                            item.insert("output".into(), acp_mcp_tool_call_output(raw_output));
                        }
                        item
                    }
                    None => standard_tool_item(base, tool_call, status, tool_call.title.as_deref()),
                }
            }
        };
        self.emit_turn_item(&item);
        true
    }

    /// `subagentSiblings`: the other subagents of the same root session.
    fn transcript_siblings(&self, state: &State, key: SubagentKey) -> Vec<Sibling> {
        let Some(subagent) = state.subagents.get(key) else {
            return Vec::new();
        };
        let mut pool = state
            .active_turn
            .as_ref()
            .map(|turn| turn.subagents.keys())
            .unwrap_or_default();
        if let Some(carryover) = &state.carryover {
            pool.extend(carryover.subagents.iter().copied());
        }
        let mut seen = HashSet::from([subagent.task.native_task_id.clone()]);
        pool.into_iter()
            .filter_map(|candidate| state.subagents.get(candidate))
            .filter(|candidate| candidate.root_session_id == subagent.root_session_id)
            .filter(|candidate| seen.insert(candidate.task.native_task_id.clone()))
            .map(|candidate| Sibling {
                native_task_id: candidate.task.native_task_id.clone(),
                title: candidate.task.title.clone(),
                prompt: candidate.task.prompt.clone(),
            })
            .collect()
    }

    fn transcript_request(
        &self,
        state: &State,
        key: SubagentKey,
        finalize: bool,
    ) -> Option<TranscriptRequest> {
        let subagent = state.subagents.get(key)?;
        Some(TranscriptRequest {
            session_id: subagent.root_session_id.clone(),
            native_task_id: subagent.task.native_task_id.clone(),
            child_session_id: subagent.child_session_id.clone(),
            launch_title: subagent.task.title.clone(),
            launch_prompt: subagent.task.prompt.clone(),
            siblings: self.transcript_siblings(state, key),
            finalize,
        })
    }

    /// Shows what a read of the transcript returned; true when something changed. A finalizing
    /// read settles entries still open that scrolled out of the transcript's tail.
    fn apply_transcript(
        &self,
        state: &mut State,
        key: SubagentKey,
        entries: &[TranscriptEntry],
        finalize: bool,
    ) -> bool {
        let mut changed = false;
        let mut seen = HashSet::new();
        for entry in entries {
            seen.insert(entry.item_id.clone());
            changed |= self.project_transcript_entry(state, key, entry);
        }
        let Some(subagent) = state.subagents.get_mut(key) else {
            return changed;
        };
        subagent.drain_serial += 1;
        // A read with nothing in it that settles nothing shows nothing.
        if finalize || !entries.is_empty() {
            subagent.shown_reads += 1;
        }
        for entry in entries {
            subagent.last_transcript_kinds.insert(
                entry.child_key.clone().unwrap_or_default(),
                entry.kind.name(),
            );
        }
        if !finalize || subagent.transcript_open_entries.is_empty() {
            return changed;
        }
        let open: Vec<TranscriptEntry> = subagent
            .transcript_open_entries
            .iter()
            .filter(|(item_id, _)| !seen.contains(*item_id))
            .map(|(_, entry)| entry.clone())
            .collect();
        for entry in open {
            let mut settled = entry.clone();
            match &mut settled.kind {
                TranscriptKind::Reasoning { running, .. } => *running = false,
                TranscriptKind::Tool {
                    tool_call,
                    interrupted,
                } => {
                    tool_call.status = Some(AcpToolCallStatus::Failed);
                    *interrupted = true;
                }
                _ => {}
            }
            changed |= self.project_transcript_entry(state, key, &settled);
            if let Some(subagent) = state.subagents.get_mut(key) {
                subagent.transcript_open_entries.remove(&entry.item_id);
            }
        }
        changed
    }

    /// Apply a child's last prepared read, or queue a fresh read if replay or a concurrent
    /// update left no matching snapshot. Idle and completed children can still write a reply.
    pub(crate) fn finish_transcript(
        &self,
        state: &mut State,
        key: SubagentKey,
        status: SubagentStatus,
    ) {
        if !self.flavor.reads_subagent_transcripts() {
            return;
        }
        self.stop_transcript_followers(state, key);
        let read_missed = if let Some(request) = self.transcript_request(state, key, true) {
            let shown_reads = state
                .subagents
                .get(key)
                .map(|subagent| subagent.shown_reads);
            match state.final_transcripts.remove(&key) {
                Some(read) if read.request == request && Some(read.shown_reads) == shown_reads => {
                    self.apply_transcript(state, key, &read.entries, true);
                    false
                }
                _ => true,
            }
        } else {
            false
        };
        self.start_trailing_transcript_drain(state, key, status, read_missed);
    }

    /// [`Session::read_final_transcript_keys`] for a turn's end, which ends the turn's
    /// subagents still working when the flavor says so (`settle_turn_subagents`).
    pub(crate) async fn read_turn_end_transcripts(&self) -> Vec<SubagentKey> {
        if !self.flavor.subagents_idle_on_turn_completion() {
            return Vec::new();
        }
        self.read_final_transcript_keys(|state| {
            let Some(turn) = state.active_turn.as_ref() else {
                return Vec::new();
            };
            turn.subagents
                .keys()
                .into_iter()
                .filter(|key| {
                    state
                        .subagents
                        .get(*key)
                        .is_some_and(|subagent| subagent.task.status.blocks_settlement())
                })
                .collect()
        })
        .await
    }

    /// [`Session::read_final_transcript_keys`] for an update, which ends the subagent a
    /// finished tool call names as its task, or the one whose own session reports itself in a
    /// subagent tool call (`emitSubagent`, and `carryover_subagent_ends` between turns).
    pub(crate) async fn read_update_transcripts(&self, notification: &Value) -> Vec<SubagentKey> {
        let update = &notification["update"];
        let ends = matches!(
            update["sessionUpdate"].as_str(),
            Some("tool_call" | "tool_call_update")
        ) && matches!(update["status"].as_str(), Some("completed" | "failed"));
        if !ends {
            return Vec::new();
        }
        let task = update["toolCallId"].as_str();
        let session_id = notification["sessionId"].as_str();
        let reports_subagent = parse_session_update_event(notification)
            .events
            .into_iter()
            .any(|event| match event {
                AcpParsedSessionEvent::ToolCallUpdated { tool_call, .. } => self
                    .subagent_update(
                        &self
                            .flavor
                            .normalize_tool_call(tool_call, ToolCallFiles::Unread),
                    )
                    .is_some(),
                _ => false,
            });
        self.read_final_transcript_keys(|state| {
            Session::subagents_to_end(state)
                .into_iter()
                .filter(|key| {
                    state.subagents.get(*key).is_some_and(|subagent| {
                        Some(subagent.task.native_task_id.as_str()) == task
                            || (reports_subagent
                                && subagent.child_session_id.is_some()
                                && subagent.child_session_id.as_deref() == session_id)
                    })
                })
                .collect()
        })
        .await
    }

    /// [`Session::read_final_transcript_keys`] for a turn starting on `session_id`, which shows
    /// the ends its carried-over subagents recorded between turns
    /// (`project_deferred_carryover_terminals`).
    pub(crate) async fn read_carried_transcripts(&self, session_id: &str) -> Vec<SubagentKey> {
        self.read_final_transcript_keys(|state| {
            let Some(carryover) = state
                .carryover
                .as_ref()
                .filter(|carryover| carryover.session_id == session_id)
            else {
                return Vec::new();
            };
            carryover
                .subagents
                .iter()
                .copied()
                .filter(|key| {
                    state.subagents.get(*key).is_some_and(|subagent| {
                        !subagent.task.status.blocks_settlement()
                            && !subagent.terminal_status_projected
                    })
                })
                .collect()
        })
        .await
    }

    /// Reads the last transcript of each subagent `pick` names off the lock and the async
    /// worker, for a change that may end them to show (`finish_transcript`); upstream reads it
    /// where the end is projected, in the same fiber. Returns those read, for the change's
    /// [`super::super::reads::Reads`] to drop once it is done.
    pub(crate) async fn read_final_transcript_keys(
        &self,
        pick: impl FnOnce(&State) -> Vec<SubagentKey>,
    ) -> Vec<SubagentKey> {
        if !self.flavor.reads_subagent_transcripts() {
            return Vec::new();
        }
        let requests: Vec<(SubagentKey, TranscriptRequest, u64)> = {
            let state = self.lock();
            pick(&state)
                .into_iter()
                .filter_map(|key| {
                    let request = self.transcript_request(&state, key, true)?;
                    let shown_reads = state.subagents.get(key)?.shown_reads;
                    Some((key, request, shown_reads))
                })
                .collect()
        };
        if requests.is_empty() {
            return Vec::new();
        }
        let flavor = self.flavor.clone();
        let reads = tokio::task::spawn_blocking(move || {
            requests
                .into_iter()
                .map(|(key, request, shown_reads)| {
                    let entries = flavor
                        .read_subagent_transcript(&request)
                        .unwrap_or_default();
                    let read = FinalTranscript {
                        request,
                        shown_reads,
                        entries,
                    };
                    (key, read)
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let keys = reads.iter().map(|(key, _)| *key).collect();
        self.lock().final_transcripts.extend(reads);
        keys
    }

    /// The subagents a change may end: the active turn's and the carried-over ones whose end
    /// has yet to show.
    pub(crate) fn subagents_to_end(state: &State) -> Vec<SubagentKey> {
        let mut keys = state
            .active_turn
            .as_ref()
            .map(|turn| turn.subagents.keys())
            .unwrap_or_default();
        if let Some(carryover) = &state.carryover {
            keys.extend(carryover.subagents.iter().copied());
        }
        let mut seen = HashSet::new();
        keys.into_iter()
            .filter(|key| seen.insert(*key))
            .filter(|key| {
                state
                    .subagents
                    .get(*key)
                    .is_some_and(|subagent| !subagent.terminal_status_projected)
            })
            .collect()
    }

    /// `drainSubagentTranscript` from a task: the read runs off the lock, and is dropped if
    /// another read was shown meanwhile.
    async fn drain_transcript_in_task(
        session: &Arc<Session>,
        key: SubagentKey,
        finalize: bool,
        stopped: &watch::Receiver<bool>,
    ) -> bool {
        let (request, serial) = {
            let state = session.lock();
            if *stopped.borrow() {
                return false;
            }
            let Some(request) = session.transcript_request(&state, key, finalize) else {
                return false;
            };
            let serial = state
                .subagents
                .get(key)
                .map(|subagent| subagent.drain_serial)
                .unwrap_or_default();
            (request, serial)
        };
        let flavor = session.flavor.clone();
        let entries =
            tokio::task::spawn_blocking(move || flavor.read_subagent_transcript(&request))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
        let mut state = session.lock();
        let current = state
            .subagents
            .get(key)
            .is_some_and(|subagent| subagent.drain_serial == serial);
        current
            && !*stopped.borrow()
            && session.apply_transcript(&mut state, key, &entries, finalize)
    }

    /// `stopSubagentTranscriptFollower`: stops the follower and the trailing read.
    pub(crate) fn stop_transcript_followers(&self, state: &mut State, key: SubagentKey) {
        let Some(subagent) = state.subagents.get_mut(key) else {
            return;
        };
        // A read a follower has under way is dropped too, as upstream's interrupted fiber
        // drops it.
        subagent.drain_serial += 1;
        if let Some(stop) = &subagent.follower {
            stop.send_replace(true);
        }
        if let Some(stop) = subagent.trailing_drain.take() {
            stop.send_replace(true);
            state.trailing_transcript_drains.remove(&key);
        }
    }

    /// `startSubagentTrailingTranscriptDrain`: reads on for the reply a child that went idle or
    /// completed may still write. It starts before the end shows, so the run never sees the end
    /// without this read pending.
    fn start_trailing_transcript_drain(
        &self,
        state: &mut State,
        key: SubagentKey,
        status: SubagentStatus,
        read_missed: bool,
    ) {
        let follow_reply = matches!(status, SubagentStatus::Idle | SubagentStatus::Completed);
        if state.closed || (!read_missed && !follow_reply) {
            return;
        }
        let Some(session) = self.me.upgrade() else {
            return;
        };
        let Some(subagent) = state.subagents.get_mut(key) else {
            return;
        };
        if subagent.trailing_drain.is_some()
            || (!read_missed && subagent.transcript_replies_settled())
        {
            return;
        }
        let (stop, mut stopped) = watch::channel(false);
        subagent.trailing_drain = Some(stop.clone());
        state.trailing_transcript_drains.insert(key);
        tokio::spawn(async move {
            let owns_drain = |subagent: &super::ActiveSubagent| {
                subagent
                    .trailing_drain
                    .as_ref()
                    .is_some_and(|active| active.same_channel(&stop))
            };
            let delayed = if follow_reply {
                TRAILING_POLL_MS.as_slice()
            } else {
                &[]
            };
            for millis in read_missed
                .then_some(0)
                .into_iter()
                .chain(delayed.iter().copied())
            {
                if *stopped.borrow() || (millis != 0 && wait_or_stop(&mut stopped, millis).await) {
                    break;
                }
                let settled = |state: &State| {
                    state.subagents.get(key).is_none_or(|subagent| {
                        !matches!(
                            subagent.task.status,
                            SubagentStatus::Idle | SubagentStatus::Completed
                        )
                    })
                };
                if millis != 0 && settled(&session.lock()) {
                    break;
                }
                let changed =
                    Session::drain_transcript_in_task(&session, key, true, &stopped).await;
                let mut state = session.lock();
                let Some(subagent) = state
                    .subagents
                    .get_mut(key)
                    .filter(|subagent| owns_drain(subagent))
                else {
                    break;
                };
                if changed && subagent.task.result.is_none() && !subagent.assistant_text.is_empty()
                {
                    subagent.task.result = Some(subagent.assistant_text.clone());
                    subagent.task.updated_at = now();
                    let record = subagent.task.record();
                    session.emit(ProviderEvent::SubagentUpdated {
                        driver: session.driver.into(),
                        subagent: record,
                    });
                }
                if subagent.transcript_replies_settled() {
                    break;
                }
            }
            // Showing the settled subagent again makes the run check its pending work again.
            let mut state = session.lock();
            if let Some(subagent) = state
                .subagents
                .get_mut(key)
                .filter(|subagent| owns_drain(subagent))
            {
                subagent.trailing_drain = None;
                let record = subagent.task.record();
                state.trailing_transcript_drains.remove(&key);
                session.emit(ProviderEvent::SubagentUpdated {
                    driver: session.driver.into(),
                    subagent: record,
                });
            }
        });
    }

    /// `startSubagentTranscriptFollower`: polls the transcript while the child works.
    pub(crate) fn start_transcript_follower(&self, state: &mut State, key: SubagentKey) {
        if !self.flavor.reads_subagent_transcripts() {
            return;
        }
        let Some(subagent) = state.subagents.get_mut(key) else {
            return;
        };
        if subagent.follower.is_some() {
            return;
        }
        let (stop, mut stopped) = watch::channel(false);
        subagent.follower = Some(stop);
        let Some(session) = self.me.upgrade() else {
            return;
        };
        let works = move |session: &Session| {
            session
                .lock()
                .subagents
                .get(key)
                .is_some_and(|subagent| subagent.task.status.blocks_settlement())
        };
        tokio::spawn(async move {
            let mut idle_step = 0;
            while works(&session) {
                let changed =
                    Session::drain_transcript_in_task(&session, key, false, &stopped).await;
                idle_step = if changed {
                    0
                } else {
                    (idle_step + 1).min(POLL_MS.len() - 1)
                };
                if !works(&session) || wait_or_stop(&mut stopped, POLL_MS[idle_step]).await {
                    break;
                }
            }
        });
    }
}
