//! A frame of the live query on its turn (`handleSdkMessageFrame` for the root agent's text,
//! thinking, tool calls, usage and result, and the subagents' frames and tasks). Background work
//! and wakes come with later steps; their frames pass by untouched until then.

use serde_json::{Value, json};
use tern_server_provider::event::ProviderEvent;
use tern_server_provider::failure::{ProviderFailureInput, make_provider_failure};

use super::finalize::TurnEnd;
use super::state::{ActiveTurn, Reply, State, StreamItem};
use super::text::{TextKind, native_ref};
use super::{Session, now};
use crate::adapter::instance::DRIVER;
use crate::adapter::{goals, result, rewind};
use crate::usage::tokens::{self, LedgerUsage};

/// The frame comes from the root agent, not a subagent.
fn is_root(message: &Value) -> bool {
    message.get("parent_tool_use_id").is_none_or(Value::is_null)
}

/// `claudeSignedOutMessage`.
fn signed_out_message(config_dir: Option<&str>, cwd: &str) -> String {
    let configuration = config_dir
        .map(|dir| {
            format!(
                " from {}, with CLAUDE_CONFIG_DIR set to {}",
                json!(cwd),
                json!(dir)
            )
        })
        .unwrap_or_default();
    format!(
        "Claude could not authenticate. For subscription login, run `claude auth login` on this environment's machine{configuration}, then start a new thread. For API-key authentication, check this instance's configured credentials."
    )
}

/// Overage keeps a rejected limit from blocking.
fn overage_allowed(info: &Value) -> bool {
    matches!(
        info["overageStatus"].as_str(),
        Some("allowed" | "allowed_warning")
    ) || info["isUsingOverage"] == true
        || info["overageInUse"] == true
}

/// What [`Session::emit_context_usage`] measures.
#[derive(Clone, Copy)]
pub(crate) enum ContextUsage<'a> {
    /// A request's message usage.
    Message(&'a Value),
    /// The tokens a compaction left.
    Tokens(u64),
}

impl Session {
    /// One frame on query `number`, with the ledger growth a result reported.
    pub(crate) fn handle_message(
        &self,
        state: &mut State,
        number: u64,
        message: &Value,
        growth: Option<LedgerUsage>,
    ) {
        match state.active_turn.as_mut() {
            Some(turn) if turn.query == number => {
                if super::wakes::is_root_turn_frame(message) {
                    turn.wake_started = true;
                }
            }
            Some(_) => return,
            None => {
                if state
                    .live
                    .as_ref()
                    .is_some_and(|live| live.number == number)
                {
                    self.read_idle_frame(state, message);
                }
                return;
            }
        }
        self.read_goal(state, message);
        match message["type"].as_str().unwrap_or_default() {
            "rate_limit_event" => self.read_rate_limit(state, message),
            "conversation_reset" => self.reset_conversation(state),
            "stream_event" if is_root(message) => self.read_stream_event(state, message),
            "assistant" if is_root(message) => self.read_assistant(state, message),
            "user" if is_root(message) => self.read_tool_frames(state, message),
            "assistant" | "user" => {
                self.read_subagent_frame(state, message);
            }
            "system" => {
                if self.read_system_frame(state, message) {
                    return;
                }
                if self.read_background_work(state, message) {
                    self.emit_roster(state);
                }
                self.read_task_frame(state, message);
            }
            "result" => self.read_result(state, message, growth),
            _ => {}
        }
    }

    fn read_rate_limit(&self, state: &mut State, message: &Value) {
        let info = &message["rate_limit_info"];
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if !info.is_object() {
            return;
        }
        let allowed = overage_allowed(info);
        let blocked = info["status"] == "rejected" && !allowed;
        let limit_type = info["rateLimitType"]
            .as_str()
            .unwrap_or("unknown")
            .to_owned();
        turn.rate_limit_reset_times
            .retain(|(kind, _)| *kind != limit_type);
        if blocked {
            turn.rejected_rate_limit_types.insert(limit_type.clone());
            turn.rate_limit_reset_times
                .push((limit_type, result::usage_limit_reset_at(&info["resetsAt"])));
        } else if matches!(info["status"].as_str(), Some("allowed" | "allowed_warning")) || allowed
        {
            turn.rejected_rate_limit_types.remove(&limit_type);
        }
    }

    /// `emitContextUsage`: the context the current request filled, or a compaction left.
    pub(crate) fn emit_context_usage(&self, turn: &mut ActiveTurn, usage: ContextUsage<'_>) {
        let token_usage = match usage {
            ContextUsage::Message(usage) => {
                let token_usage = tokens::provider_turn_token_usage(
                    usage,
                    turn.max_tokens,
                    &now(),
                    &turn.auto_compact_window,
                    turn.stream_requested_at_ms,
                );
                // Usage without input is a placeholder, not a measurement.
                if token_usage
                    .get("inputTokens")
                    .and_then(Value::as_f64)
                    .is_some_and(|tokens| tokens <= 0.0)
                {
                    return;
                }
                turn.compaction_tokens = None;
                token_usage
            }
            ContextUsage::Tokens(used) => tokens::compacted_token_usage(
                used,
                turn.max_tokens,
                &now(),
                &turn.auto_compact_window,
            ),
        };
        let mut provider_turn = tern_server_provider::schema::object(json!({
            "id": turn.provider_turn_id,
            "providerThreadId": turn.provider_thread_id(),
            "nodeId": turn.root_node_id(),
            "runAttemptId": turn.input.get("attemptId").cloned().unwrap_or(Value::Null),
            "nativeTurnRef": native_ref(&turn.native_turn_id, "strong"),
            "ordinal": turn.provider_turn_ordinal(),
            "status": "running",
            "startedAt": turn.started_at,
            "completedAt": null,
            "tokenUsage": token_usage,
        }));
        if let Some(model) = &turn.executed_model {
            provider_turn.insert("model".into(), json!(model));
        }
        self.emit(ProviderEvent::ProviderTurnUpdated {
            driver: DRIVER.into(),
            thread_id: Some(turn.thread_id().to_owned()),
            provider_turn,
            retained_runtime_request_ids: None,
        });
    }

    fn read_stream_event(&self, state: &mut State, message: &Value) {
        let event = &message["event"];
        let index = event["index"].as_u64();
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let turn_id = turn.native_turn_id.clone();
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => {
                let message_id = event["message"]["id"].as_str().map(str::to_owned);
                turn.reasoning.message_id = message_id;
                turn.reasoning.stream_blocks.clear();
                turn.assistant.stream_blocks.clear();
                let usage = match &event["message"]["usage"] {
                    Value::Null => json!({}),
                    usage => usage.clone(),
                };
                turn.stream_requested_at_ms = Some(jiff::Timestamp::now().as_millisecond());
                turn.stream_message_id = event["message"]["id"].as_str().map(str::to_owned);
                turn.stream_usage = Some(usage.clone());
                self.emit_context_usage(turn, ContextUsage::Message(&usage));
            }
            "message_delta" => {
                let delta = &event["usage"];
                if let Some(current) = turn.stream_usage.as_ref().filter(|usage| !usage.is_null())
                    && !delta.is_null()
                {
                    let merged = tokens::merge_stream_usage(current, delta);
                    turn.stream_usage = Some(merged.clone());
                    self.emit_context_usage(turn, ContextUsage::Message(&merged));
                }
            }
            "content_block_start" => {
                let Some(message_id) = turn.reasoning.message_id.clone() else {
                    return;
                };
                let block = &event["content_block"];
                let Some(index) = index else {
                    return;
                };
                match block["type"].as_str() {
                    Some("thinking") => {
                        let next = turn
                            .reasoning
                            .next_block_index
                            .entry(message_id.clone())
                            .or_insert(0);
                        let item_id = format!("{message_id}:thinking:{next}");
                        *next += 1;
                        turn.reasoning.stream_blocks.insert(index, item_id.clone());
                        Self::ensure_reasoning_block(turn, &item_id);
                        let delta = block["thinking"].as_str().unwrap_or_default().to_owned();
                        self.append_text(state, TextKind::Reasoning, &turn_id, &item_id, &delta);
                    }
                    Some("text") => {
                        let next = turn
                            .assistant
                            .next_block_index
                            .entry(message_id.clone())
                            .or_insert(0);
                        let item_id = format!("{message_id}:text:{next}");
                        *next += 1;
                        turn.assistant.stream_blocks.insert(index, item_id.clone());
                        turn.assistant.last_reply = None;
                        turn.assistant.stream_items.insert(
                            item_id.clone(),
                            StreamItem {
                                started_at: now(),
                                status: "completed",
                                text: None,
                            },
                        );
                        turn.item_ordinal(&item_id);
                        let delta = block["text"].as_str().unwrap_or_default().to_owned();
                        self.append_text(state, TextKind::Assistant, &turn_id, &item_id, &delta);
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let Some(index) = index else {
                    return;
                };
                let delta = &event["delta"];
                match delta["type"].as_str() {
                    Some("thinking_delta") => {
                        if let Some(item_id) = turn.reasoning.stream_blocks.get(&index).cloned() {
                            let text = delta["thinking"].as_str().unwrap_or_default().to_owned();
                            self.append_text(state, TextKind::Reasoning, &turn_id, &item_id, &text);
                        }
                    }
                    Some("text_delta") => {
                        if let Some(item_id) = turn.assistant.stream_blocks.get(&index).cloned() {
                            let text = delta["text"].as_str().unwrap_or_default().to_owned();
                            self.append_text(state, TextKind::Assistant, &turn_id, &item_id, &text);
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let Some(index) = index else {
                    return;
                };
                if let Some(item_id) = turn.reasoning.stream_blocks.remove(&index) {
                    self.complete_text(state, TextKind::Reasoning, &turn_id, &item_id, None, false);
                }
                let Some(turn) = state.active_turn.as_mut() else {
                    return;
                };
                let Some(item_id) = turn.assistant.stream_blocks.get(&index).cloned() else {
                    return;
                };
                if !turn.assistant.stream_items.contains_key(&item_id) {
                    return;
                }
                turn.assistant.stream_blocks.remove(&index);
                let text =
                    self.complete_text(state, TextKind::Assistant, &turn_id, &item_id, None, false);
                if let Some(item) = state
                    .active_turn
                    .as_mut()
                    .and_then(|turn| turn.assistant.stream_items.get_mut(&item_id))
                {
                    item.text = Some(text);
                }
            }
            _ => {}
        }
    }

    /// A root assistant snapshot: the blocks the stream sent are completed with the snapshot's
    /// text, and text it did not send goes out now.
    fn read_assistant(&self, state: &mut State, message: &Value) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let turn_id = turn.native_turn_id.clone();
        let uuid = message["uuid"].as_str().unwrap_or_default().to_owned();
        let message_id = message["message"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mut unstreamed: Vec<String> = Vec::new();
        // The snapshot's last text the stream sent.
        let mut streamed_reply: Option<Reply> = None;
        if turn.reasoning.snapshots.insert(uuid.clone()) {
            let blocks = message["message"]["content"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            for block in blocks {
                let Some(turn) = state.active_turn.as_mut() else {
                    return;
                };
                match block["type"].as_str() {
                    Some("text") => {
                        let next = turn
                            .assistant
                            .snapshot_block_index
                            .entry(message_id.clone())
                            .or_insert(0);
                        let item_id = format!("{message_id}:text:{next}");
                        *next += 1;
                        let block_text = block["text"].as_str().unwrap_or_default().to_owned();
                        let Some(streamed) = turn.assistant.stream_items.get(&item_id).cloned()
                        else {
                            unstreamed.push(block_text);
                            continue;
                        };
                        let text = match &streamed.text {
                            Some(text) if block_text.is_empty() || block_text == *text => {
                                text.clone()
                            }
                            _ => self.complete_text(
                                state,
                                TextKind::Assistant,
                                &turn_id,
                                &item_id,
                                (!block_text.is_empty()).then_some(block_text.as_str()),
                                false,
                            ),
                        };
                        if let Some(item) = state
                            .active_turn
                            .as_mut()
                            .and_then(|turn| turn.assistant.stream_items.get_mut(&item_id))
                        {
                            item.text = Some(text.clone());
                        }
                        if !text.is_empty() {
                            streamed_reply = Some(Reply {
                                native_item_id: item_id,
                                text,
                                started_at: streamed.started_at,
                            });
                        }
                    }
                    Some("thinking") => {
                        let next = turn
                            .reasoning
                            .snapshot_block_index
                            .entry(message_id.clone())
                            .or_insert(0);
                        let item_id = format!("{message_id}:thinking:{next}");
                        *next += 1;
                        Self::ensure_reasoning_block(turn, &item_id);
                        let final_text = block["thinking"]
                            .as_str()
                            .filter(|text| !text.is_empty())
                            .map(str::to_owned)
                            .or_else(|| {
                                turn.reasoning
                                    .blocks
                                    .get(&item_id)
                                    .map(|block| block.text.clone())
                                    .filter(|text| !text.is_empty())
                            });
                        self.complete_text(
                            state,
                            TextKind::Reasoning,
                            &turn_id,
                            &item_id,
                            final_text.as_deref(),
                            false,
                        );
                    }
                    _ => {}
                }
            }
            // A repeated snapshot frame must not send streamed text again under its uuid.
            if streamed_reply.is_some()
                && unstreamed.concat().is_empty()
                && let Some(turn) = state.active_turn.as_mut()
            {
                turn.assistant.emitted_native_item_ids.insert(uuid.clone());
            }
        }

        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        // CLI notices and API errors arrive as assistant messages from "<synthetic>".
        if let Some(model) = message["message"]["model"]
            .as_str()
            .filter(|model| !model.is_empty() && *model != "<synthetic>")
        {
            if !turn.root_models.iter().any(|known| known == model) {
                turn.root_models.push(model.to_owned());
            }
            let catalog = self.host.model_catalog(&self.instance().instance_id);
            turn.executed_model = Some(catalog.reported_slug(model));
        }
        if !uuid.is_empty() {
            turn.native_message_cursor = Some(uuid.clone());
        }
        let error = message["error"].as_str();
        turn.latest_assistant_rate_limit = (error == Some("rate_limit")).then_some((None, None));
        let info = &message["api_error_params"]["rate_limit_info"];
        if error == Some("rate_limit") && info["status"] == "rejected" && !overage_allowed(info) {
            turn.latest_assistant_rate_limit = Some((
                Some(
                    info["rateLimitType"]
                        .as_str()
                        .unwrap_or("unknown")
                        .to_owned(),
                ),
                result::usage_limit_reset_at(&info["resetsAt"]),
            ));
        }
        if error == Some("authentication_failed") {
            let cwd = turn.input["runtimePolicy"]["cwd"].as_str().unwrap_or(".");
            let instance = self.instance();
            let config_dir = instance
                .environment
                .get("CLAUDE_CONFIG_DIR")
                .and_then(Value::as_str);
            turn.authentication_failure_message = Some(signed_out_message(config_dir, cwd));
        }
        let model = message["message"]["model"].as_str().unwrap_or_default();
        if model != "<synthetic>" {
            self.complete_provider_retry(turn);
            // The CLI's own frames report zero usage, not the context.
            let snapshot = &message["message"]["usage"];
            if !snapshot.is_null() {
                let current = turn.stream_usage.clone().filter(|usage| !usage.is_null());
                if turn.stream_usage.is_none()
                    || turn.stream_message_id.as_deref() != Some(&message_id)
                {
                    turn.stream_message_id = Some(message_id.clone());
                    turn.stream_usage = Some(snapshot.clone());
                    self.emit_context_usage(turn, ContextUsage::Message(snapshot));
                } else if let Some(current) = current
                    && tokens::message_input_tokens(&current) == 0
                    && tokens::message_input_tokens(snapshot) > 0
                {
                    let mut usage = snapshot.clone();
                    let output = [snapshot, &current]
                        .iter()
                        .filter_map(|usage| usage.get("output_tokens").and_then(tokens::count))
                        .max()
                        .unwrap_or(0);
                    usage["output_tokens"] = json!(output);
                    turn.stream_usage = Some(usage.clone());
                    self.emit_context_usage(turn, ContextUsage::Message(&usage));
                }
            }
        }

        turn.assistant.last_reply = streamed_reply.clone();
        self.read_tool_frames(state, message);
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };

        let text = result::text_from_content(&message["message"]["content"]);
        if goals::is_acknowledgement(message) {
            // Claude Code repeats a local command's output as the turn's result text.
            if !text.is_empty() {
                turn.assistant
                    .notice_texts
                    .insert(result::normalize_result_text(&text));
            }
            return;
        }
        // Claude Code echoes `/compact`'s output ("Not enough messages to compact.") as its own
        // reply; the compaction item says how it went.
        if message.get("local_command_source").is_some()
            && rewind::is_compaction_prompt(&turn.input["message"])
        {
            return;
        }
        if text.is_empty() {
            return;
        }
        let text = if streamed_reply.is_none() {
            text
        } else {
            unstreamed.concat()
        };
        if text.is_empty() {
            return;
        }
        if let Some(started_at) = self.emit_assistant_text(turn, &uuid, &text) {
            turn.assistant.last_reply = Some(Reply {
                native_item_id: uuid,
                text,
                started_at,
            });
        }
    }

    fn read_result(&self, state: &mut State, message: &Value, growth: Option<LedgerUsage>) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let terminal = result::terminal_status(message, None);
        let failed_text = (message["subtype"] == "success" && message["is_error"] == true)
            || terminal == TurnEnd::Failed;
        let result_text = message["result"]
            .as_str()
            .filter(|_| message["subtype"] == "success" && !failed_text);
        if let Some(text) = result_text
            && message["local_command"] != "compact"
            && turn.assistant.emitted_native_item_ids.is_empty()
            && turn.assistant.fallback_text.is_empty()
            && !text.is_empty()
            && !turn.assistant.notice_texts.contains(text)
            && !turn
                .assistant
                .notice_texts
                .contains(&result::normalize_result_text(text))
        {
            turn.assistant.fallback_text = text.to_owned();
            turn.assistant.fallback_native_item_id =
                message["uuid"].as_str().unwrap_or_default().to_owned();
        }

        let frame = state.live.as_mut().map(|live| {
            (
                live.result_mcp_statuses.take(),
                std::mem::take(&mut live.result_new_window),
            )
        });
        let (statuses, new_window) = frame.unwrap_or_default();
        if let Some(statuses) = statuses {
            self.announce_mcp_sign_ins(state, &statuses);
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        // A window Claude reported for the first time changes how full the context is.
        if new_window {
            match (
                turn.stream_usage.clone().filter(|usage| !usage.is_null()),
                turn.compaction_tokens,
            ) {
                (Some(usage), _) => self.emit_context_usage(turn, ContextUsage::Message(&usage)),
                (None, Some(tokens)) => self.emit_context_usage(turn, ContextUsage::Tokens(tokens)),
                (None, None) => {}
            }
        }

        let received_at_ms = jiff::Timestamp::now().as_millisecond();
        let completed_at = now();
        let interrupted = turn.interrupted;
        let was_steered = turn.steered;
        Self::absorb_held_result(turn);
        if !interrupted && was_steered && result::is_steering_abort(message) {
            let cut_off = turn.assistant.last_reply.take();
            let streaming = message["terminal_reason"] == "aborted_streaming";
            if streaming {
                self.cut_off_streamed_text(state);
            }
            let Some(turn) = state.active_turn.as_mut() else {
                return;
            };
            if streaming && let Some(reply) = &cut_off {
                self.publish_reply(turn, reply, "interrupted", &completed_at, false);
            }
            turn.steered_segment_usage.push(message["usage"].clone());
            turn.steered_ledger_usage = tokens::add_ledger_usage(turn.steered_ledger_usage, growth);
            return;
        }
        turn.steered = false;
        let usage_limited = turn.authentication_failure_message.is_none()
            && (!turn.rejected_rate_limit_types.is_empty()
                || turn.latest_assistant_rate_limit.is_some())
            && (message["subtype"] != "success"
                || message["api_error_status"].is_null()
                || message["api_error_status"] == 429)
            && (message["terminal_reason"].is_null()
                || message["terminal_reason"] == "api_error"
                || message["terminal_reason"] == "blocking_limit");
        // A 403 is labeled authentication_failed too; its text says why, which signing in
        // cannot fix.
        let permission_denied =
            message["subtype"] == "success" && message["api_error_status"] == 403;
        let hint = if permission_denied {
            message["result"].as_str().map(str::to_owned)
        } else {
            turn.authentication_failure_message.clone().or_else(|| {
                usage_limited.then(|| {
                    "Claude usage limit reached. Send the message again once the limit resets."
                        .to_owned()
                })
            })
        };
        // A usage-limited `/compact` reports success; it fails, so queued messages wait for the
        // limit to clear.
        let limited_compaction = (usage_limited
            && message["subtype"] == "success"
            && message["local_command"] == "compact")
            .then(|| turn.compaction_failure.clone())
            .flatten();
        let result_failure = if interrupted {
            None
        } else if let Some(failure) = &limited_compaction {
            Some(make_provider_failure(&ProviderFailureInput {
                class: Some("usage_limit"),
                message: failure.as_deref().or(hint.as_deref()),
                code: Some("compaction_failed"),
                ..ProviderFailureInput::default()
            }))
        } else {
            result::provider_failure(message, received_at_ms, hint.as_deref(), usage_limited)
        };
        let result_reset_at = result_failure
            .as_ref()
            .filter(|failure| failure["class"] == "usage_limit")
            .and_then(|failure| failure["resetAt"].as_str())
            .map(str::to_owned);
        // An untyped rejection without a reset is the gateway's own 429; its text names the
        // reset.
        let mut reset_times: Vec<Option<String>> = turn
            .rate_limit_reset_times
            .iter()
            .filter(|(kind, time)| {
                !(kind == "unknown" && time.is_none() && result_reset_at.is_some())
            })
            .map(|(_, time)| time.clone())
            .collect();
        if let Some((Some(kind), reset_at)) = &turn.latest_assistant_rate_limit
            && !turn
                .rate_limit_reset_times
                .iter()
                .any(|(known, _)| known == kind)
        {
            reset_times.push(reset_at.clone());
        }
        if let Some(reset_at) = &result_reset_at {
            reset_times.push(Some(reset_at.clone()));
        }
        let reset_at = (!reset_times.is_empty() && reset_times.iter().all(Option::is_some))
            .then(|| reset_times.into_iter().flatten().max().unwrap_or_default());
        let failure = result_failure.map(|mut failure| {
            if failure["class"] == "usage_limit" {
                failure["resetAt"] = json!(reset_at);
            }
            failure
        });
        let status = if interrupted {
            TurnEnd::Interrupted
        } else if limited_compaction.is_some() {
            TurnEnd::Failed
        } else {
            result::terminal_status(message, hint.as_deref())
        };
        // Claude answers a steer it has not read yet as the next native turn, which echoes the
        // steer. A result without echoes cannot prove that turn will come.
        if status == TurnEnd::Completed
            && failure.is_none()
            && !turn.pending_steers.is_empty()
            && !result::echoed_prompt_uuids(message).is_empty()
        {
            turn.held_result = Some((message.clone(), growth));
            // Claude ended its native turn on this reply; the run goes on only for the steer.
            if let Some(reply) = turn.assistant.last_reply.clone() {
                self.publish_reply(turn, &reply, "completed", &completed_at, true);
            }
            return;
        }
        self.finalize_turn(state, status, failure, Some(message), growth);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signing_out_names_the_folder_only_for_a_custom_home() {
        assert!(!signed_out_message(None, "/work").contains("CLAUDE_CONFIG_DIR"));
        assert!(
            signed_out_message(Some("/claude"), "/work")
                .contains(r#"from "/work", with CLAUDE_CONFIG_DIR set to "/claude""#)
        );
    }
}
