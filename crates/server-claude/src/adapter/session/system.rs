//! What Claude Code says about the turn beside the model's reply: a compaction and the context it
//! leaves, its notices, the API errors it retries, the MCP servers that need a sign-in and the
//! thread's `/goal`. A turn that retries or waits on a request longer than the retry budget is
//! stopped and fails.

use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_provider::failure::{
    PROVIDER_RETRY_BUDGET_MS, ProviderFailureInput, ProviderFailureItemContext,
    make_provider_failure, make_provider_retry_turn_item,
};
use tern_server_provider::{ids, schema};
use tokio::task::AbortHandle;

use super::messages::ContextUsage;
use super::state::{ActiveTurn, ProviderRetry, State};
use super::text::native_ref;
use super::{Session, now};
use crate::adapter::instance::DRIVER;
use crate::adapter::{goals, result};
use crate::pipe::{Control, QueryEnd};

/// `CLAUDE_STOP_CONFIRM_TIMEOUT_MS`.
const STOP_CONFIRM_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a result waits for Claude to say which MCP servers need a sign-in.
const MCP_STATUS_TIMEOUT: Duration = Duration::from_secs(2);

/// Claude Code 2.1.292 defers its goal Stop hook for these subagent types
/// (`CLAUDE_GOAL_DEFERRING_TASK_TYPES`).
const GOAL_DEFERRING_TASK_TYPES: &[&str] = &[
    "local_agent",
    "remote_agent",
    "in_process_teammate",
    "local_workflow",
];

/// A turn that went quiet for too long, as the watch that saw it.
#[derive(Debug, Clone)]
enum Stall {
    /// Claude kept retrying since `started_at`.
    Retry { started_at: String },
    /// A request went out and nothing answered it ([`ActiveTurn::unanswered_request`]).
    Unanswered { watch: u64 },
}

impl Stall {
    /// Whether the turn is still in the stall the watch saw.
    fn holds(&self, turn: &ActiveTurn) -> bool {
        match self {
            Stall::Retry { started_at } => turn
                .provider_retry
                .as_ref()
                .is_some_and(|retry| retry.started_at == *started_at),
            Stall::Unanswered { watch } => turn.unanswered_request == Some(*watch),
        }
    }
}

/// The head every item the session writes about its turn shares.
fn item_head(turn: &ActiveTurn, native_item_id: &str, strength: &str, ordinal: u64) -> Value {
    json!({
        "id": ids::provider_item(DRIVER, native_item_id),
        "threadId": turn.thread_id(),
        "runId": turn.run_id(),
        "nodeId": turn.root_node_id(),
        "providerThreadId": turn.provider_thread_id(),
        "providerTurnId": turn.provider_turn_id,
        "nativeItemRef": native_ref(native_item_id, strength),
        "parentItemId": null,
        "ordinal": ordinal,
    })
}

fn insert_all(item: &mut Map<String, Value>, fields: Value) {
    if let Value::Object(fields) = fields {
        item.extend(fields);
    }
}

/// A `system_notice` item.
fn notice(
    turn: &mut ActiveTurn,
    native_item_id: &str,
    strength: &str,
    title: &str,
    message: &str,
) -> Map<String, Value> {
    let ordinal = turn.item_ordinal(native_item_id);
    let at = now();
    let mut item = schema::object(item_head(turn, native_item_id, strength, ordinal));
    insert_all(
        &mut item,
        json!({
            "type": "system_notice",
            "status": "completed",
            "title": title,
            "message": message,
            "startedAt": at,
            "completedAt": at,
            "updatedAt": at,
        }),
    );
    item
}

/// The `error` item of a retry at `status` (`makeProviderRetryTurnItem`).
fn retry_item(
    turn: &ActiveTurn,
    retry: &ProviderRetry,
    status: &str,
    updated_at: &str,
) -> Map<String, Value> {
    let context = ProviderFailureItemContext {
        id: None,
        driver: DRIVER,
        thread_id: turn.thread_id(),
        run_id: turn.run_id().as_str(),
        node_id: turn.root_node_id().as_str(),
        provider_thread_id: turn.provider_thread_id(),
        provider_turn_id: &turn.provider_turn_id,
        item_ordinal: retry.item_ordinal as i64,
        failure: &retry.failure,
    };
    match make_provider_retry_turn_item(
        &context,
        &retry.retry,
        status,
        &retry.started_at,
        updated_at,
    ) {
        Value::Object(item) => item,
        _ => Map::new(),
    }
}

/// A JavaScript number from a frame, truncated, at least `floor`.
fn whole(value: &Value, floor: i64) -> i64 {
    (value.as_f64().unwrap_or(0.0).trunc() as i64).max(floor)
}

impl Session {
    /// Frames of the turn's query in the order they arrive, before any is held for the echo:
    /// the API answering again is recovery, and a request going out starts the watch on it.
    pub(crate) fn watch_frame(&self, state: &mut State, number: u64, message: &Value) {
        let Some(turn) = state
            .active_turn
            .as_mut()
            .filter(|turn| turn.query == number)
        else {
            return;
        };
        let kind = message["type"].as_str().unwrap_or_default();
        let subtype = message["subtype"].as_str().unwrap_or_default();
        // A long text or tool input block sends nothing else once the API answers.
        if kind == "stream_event" && message["event"]["type"] == "message_start" {
            self.complete_provider_retry(turn);
        }
        let requesting =
            (kind == "system" && subtype == "status" && message["status"] == "requesting")
                || super::echo::prompt_lifecycle(message).is_some_and(|(uuid, lifecycle)| {
                    lifecycle == "started" && turn.prompt_uuid.as_deref() == Some(uuid)
                });
        if requesting {
            // Only a query's first API request is start-up; a reused one is already connected.
            if kind == "system"
                && let Some(live) = state.live.as_mut().filter(|live| live.number == number)
                && !live.requested
            {
                live.requested = true;
                self.report_startup_phase(state, Some("connecting"));
            }
            state.next_watch += 1;
            let watch = state.next_watch;
            if let Some(turn) = state.active_turn.as_mut() {
                turn.unanswered_request = Some(watch);
                let handle = self.watch_stall(turn, Stall::Unanswered { watch });
                if let Some(previous) = turn.unanswered_watch.replace(handle) {
                    previous.abort();
                }
            }
            return;
        }
        // Background work from earlier turns streams on while the root request hangs. Only the
        // root starts depth-one tasks, so such a start (a forked skill) is this turn's.
        let earlier_work = kind == "system"
            && subtype.starts_with("task_")
            && !(subtype == "task_started"
                && message["spawn_depth"].as_f64().unwrap_or(1.0) <= 1.0);
        if message["parent_tool_use_id"].is_null() && !earlier_work {
            turn.clear_unanswered_watch();
            if state.startup_phase.as_deref() == Some("connecting") {
                self.report_startup_phase(state, None);
            }
        }
    }

    /// Fails the turn once `stall` outlasts the retry budget.
    fn watch_stall(&self, turn: &ActiveTurn, stall: Stall) -> AbortHandle {
        let session = self.this.clone();
        let provider_turn_id = turn.provider_turn_id.clone();
        let wait = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(PROVIDER_RETRY_BUDGET_MS)).await;
            // Only the wait can be cancelled: once it fires, the stop runs to its end.
            tokio::spawn(async move {
                if let Some(session) = session.upgrade() {
                    session.fail_stalled_turn(&provider_turn_id, stall).await;
                }
            });
        });
        wait.abort_handle()
    }

    /// `failStalledTurn`: tells Claude to stop, and settles the turn as failed without it if
    /// Claude does not confirm.
    async fn fail_stalled_turn(&self, provider_turn_id: &str, stall: Stall) {
        let (input, number) = {
            let mut state = self.lock();
            let number = state.live.as_ref().map(|live| live.number);
            let Some(turn) = state
                .active_turn
                .as_mut()
                .filter(|turn| turn.provider_turn_id == provider_turn_id && stall.holds(turn))
            else {
                return;
            };
            // A Stop the person sent keeps its interrupted outcome.
            if turn.interrupted {
                return;
            }
            let failure = match &stall {
                Stall::Retry { .. } => {
                    let mut failure = turn
                        .provider_retry
                        .as_ref()
                        .map(|retry| retry.failure.clone())
                        .unwrap_or_default();
                    failure["retryable"] = json!(false);
                    failure
                }
                Stall::Unanswered { .. } => make_provider_failure(&ProviderFailureInput {
                    class: Some("transport_error"),
                    code: Some("claude_request_unanswered"),
                    message: Some(&format!(
                        "Claude sent nothing for {} minutes. The API or a gateway in front of it is not responding.",
                        PROVIDER_RETRY_BUDGET_MS / 60_000
                    )),
                    retryable: Some(false),
                    ..ProviderFailureInput::default()
                }),
            };
            turn.retry_budget_failure = Some(failure);
            let input = json!({
                "providerThread": turn.input["providerThread"],
                "providerTurnId": provider_turn_id,
            });
            (input, number)
        };
        match tokio::time::timeout(STOP_CONFIRM_TIMEOUT, self.interrupt_turn(input)).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                tracing::warn!(provider_turn_id, %error, "Claude did not take the stop for a stalled turn");
            }
            Err(_) => {
                tracing::warn!(
                    provider_turn_id,
                    "Claude did not confirm the stop for a stalled turn"
                );
            }
        }
        let Some(number) = number else {
            return;
        };
        let control = {
            let mut state = self.lock();
            // Once the stop went out, a frame that ends the stall must not skip settling.
            let still_active = state
                .active_turn
                .as_ref()
                .is_some_and(|turn| turn.provider_turn_id == provider_turn_id);
            let Some(live) = state
                .live
                .as_mut()
                .filter(|live| still_active && live.number == number)
            else {
                return;
            };
            live.stopping = true;
            live.control.clone()
        };
        // Claude did not confirm the stop: settle the turn without it.
        let _ = tokio::time::timeout(STOP_CONFIRM_TIMEOUT, control.close(false)).await;
        self.query_ended(number, &QueryEnd::default());
    }

    /// `completeProviderRetry`: Claude answered again, so its retry recovered.
    pub(crate) fn complete_provider_retry(&self, turn: &mut ActiveTurn) {
        let Some(retry) = turn.provider_retry.take() else {
            return;
        };
        self.emit_turn_item(retry_item(turn, &retry, "completed", &now()));
    }

    /// A turn's end settles its retry: one the turn fails with goes on its terminal instead.
    /// Returns that retry.
    pub(crate) fn settle_provider_retry(
        &self,
        turn: &mut ActiveTurn,
        status: &str,
        completed_at: &str,
    ) -> Option<ProviderRetry> {
        let retry = turn.provider_retry.take()?;
        if status == "failed" {
            return Some(retry);
        }
        self.emit_turn_item(retry_item(turn, &retry, status, completed_at));
        None
    }

    /// `api_retry`: Claude retries a failed API request.
    fn read_api_retry(&self, state: &mut State, message: &Value) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let updated_at = now();
        let previous = turn.provider_retry.take();
        let item_ordinal = match &previous {
            Some(previous) => previous.item_ordinal,
            None => turn.item_ordinal(&format!("terminal-failure:{}", turn.provider_turn_id)),
        };
        let first = previous.is_none();
        let retry = ProviderRetry {
            retry: json!({
                "attempt": whole(&message["attempt"], 1),
                "maxAttempts": whole(&message["max_retries"], 1),
                "retryDelayMs": whole(&message["retry_delay_ms"], 0),
            }),
            failure: result::api_retry_failure(message),
            started_at: previous.map_or_else(|| updated_at.clone(), |previous| previous.started_at),
            item_ordinal,
        };
        self.emit_turn_item(retry_item(turn, &retry, "running", &updated_at));
        let started_at = retry.started_at.clone();
        turn.provider_retry = Some(retry);
        // A hung request can take minutes per attempt, so the budget spans the whole window.
        if first {
            // Its end does not cancel it: a retry that recovered or settled no longer holds.
            self.watch_stall(turn, Stall::Retry { started_at });
        }
    }

    /// A system frame of the turn: compaction, a notice or a retry. Returns whether the frame
    /// was only that.
    pub(crate) fn read_system_frame(&self, state: &mut State, message: &Value) -> bool {
        let subtype = message["subtype"].as_str().unwrap_or_default();
        if subtype == "status" {
            self.read_compaction_status(state, message);
        }
        if subtype == "compact_boundary"
            || (subtype == "status" && message["status"] == "compacting")
        {
            self.read_compaction(state, message);
            return true;
        }
        let level = message["level"].as_str();
        if subtype == "model_refusal_fallback"
            || (subtype == "informational" && level != Some("info"))
        {
            self.read_notice(state, message);
            return true;
        }
        if subtype == "api_retry" {
            self.read_api_retry(state, message);
            return true;
        }
        false
    }

    /// A status that carries a compaction's outcome, or clears the status: the running
    /// compaction ends.
    fn read_compaction_status(&self, state: &mut State, message: &Value) {
        let outcome = message.get("compact_result").and_then(Value::as_str);
        let clears =
            message.get("status") == Some(&Value::Null) && message.get("permissionMode").is_none();
        if outcome.is_none() && !clears {
            return;
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        // Claude Code reports a compaction it stopped for tern's Stop as failed.
        let failed = outcome == Some("failed") && !turn.interrupted;
        let error = message["compact_error"]
            .as_str()
            .filter(|error| !error.is_empty());
        if outcome.is_some() {
            turn.compaction_failure = failed.then(|| error.map(str::to_owned));
        }
        let Some(mut item) = turn
            .compaction
            .take()
            .filter(|item| item.get("status") == Some(&json!("running")))
        else {
            return;
        };
        let (status, title) = match outcome {
            Some("success") => ("completed", "Context compacted"),
            _ if failed => ("failed", "Context compaction failed"),
            _ => ("interrupted", "Context compaction stopped"),
        };
        let at = now();
        item.insert("status".into(), json!(status));
        item.insert("title".into(), json!(title));
        if failed && let Some(error) = error {
            item.insert("summary".into(), json!(error));
        }
        item.insert("completedAt".into(), json!(at));
        item.insert("updatedAt".into(), json!(at));
        self.emit_turn_item(item.clone());
        if outcome == Some("success") {
            turn.compaction = Some(item);
            return;
        }
        let native = turn.native_thread_id.clone();
        if let Some(budget) = state.attachment_budgets.get_mut(&native) {
            budget.compaction_abandoned();
        }
    }

    /// A compaction starts (`status: compacting`) or reaches its boundary.
    fn read_compaction(&self, state: &mut State, message: &Value) {
        let boundary = message["subtype"] == "compact_boundary";
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let running = turn
            .compaction
            .as_ref()
            .is_some_and(|item| item.get("status") == Some(&json!("running")));
        if !boundary && running {
            return;
        }
        let at = now();
        let native_item_id = message["uuid"].as_str().unwrap_or_default();
        let item = match turn.compaction.clone().filter(|_| boundary) {
            Some(item) => item,
            None => {
                let ordinal = turn.item_ordinal(native_item_id);
                let mut item = schema::object(item_head(turn, native_item_id, "strong", ordinal));
                insert_all(
                    &mut item,
                    json!({
                        "type": "compaction",
                        "driver": DRIVER,
                        "status": "running",
                        "title": "Compacting context",
                        "startedAt": at,
                        "completedAt": null,
                        "updatedAt": at,
                    }),
                );
                item
            }
        };
        let native = turn.native_thread_id.clone();
        if !boundary {
            // Files offered while it runs are outside the history it removes.
            if let Some(budget) = state.attachment_budgets.get_mut(&native) {
                budget.compaction_started();
            }
            if let Some(turn) = state.active_turn.as_mut() {
                turn.compaction = Some(item.clone());
            }
            self.emit_turn_item(item);
            return;
        }
        let metadata = &message["compact_metadata"];
        if let Some(budget) = state.attachment_budgets.get_mut(&native) {
            // What a kept part of the history holds cannot be told apart, so it stays counted.
            let kept_part = metadata.get("preserved_segment").is_some()
                || metadata.get("preserved_messages").is_some();
            budget.compaction_ended(kept_part);
            self.persist_budget(state, &native);
        }
        state.delivered_app_context.insert(native, Map::new());
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        turn.app_context_offered = None;
        if turn.stream_usage.is_some() {
            turn.stream_usage = Some(Value::Null);
        }
        let after = metadata["post_tokens"]
            .as_f64()
            .filter(|tokens| tokens.is_finite() && *tokens > 0.0)
            .map(|tokens| tokens.round() as u64);
        turn.compaction_tokens = after;
        if let Some(after) = after {
            self.emit_context_usage(turn, ContextUsage::Tokens(after));
        }
        let mut item = item;
        item.insert("status".into(), json!("completed"));
        item.insert("title".into(), json!("Context compacted"));
        if item.get("completedAt").is_none_or(Value::is_null) {
            item.insert("completedAt".into(), json!(at));
        }
        item.insert("updatedAt".into(), json!(at));
        if let Some(before) = metadata.get("pre_tokens") {
            item.insert("beforeTokenCount".into(), before.clone());
        }
        if let Some(after) = after {
            item.insert("afterTokenCount".into(), json!(after));
        }
        self.emit_turn_item(item);
        turn.compaction = None;
    }

    /// `conversation_reset`: every trigger discards the conversation, so what Claude held goes.
    pub(crate) fn reset_conversation(&self, state: &mut State) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let native = turn.native_thread_id.clone();
        turn.app_context_offered = None;
        if turn.stream_usage.is_some() {
            turn.stream_usage = Some(Value::Null);
        }
        turn.compaction_tokens = Some(0);
        self.emit_context_usage(turn, ContextUsage::Tokens(0));
        state.delivered_app_context.insert(native, Map::new());
    }

    /// A turn's end closes a compaction still running: it failed, or stopped with the turn.
    pub(crate) fn close_compaction(
        &self,
        turn: &mut ActiveTurn,
        status: &str,
        result: Option<&Value>,
        completed_at: &str,
    ) {
        let Some(mut item) = turn.compaction.take() else {
            return;
        };
        if item.get("status") != Some(&json!("running")) {
            return;
        }
        let reason = result
            .filter(|result| result["subtype"] == "success")
            .and_then(|result| result["result"].as_str())
            .map(str::trim)
            .unwrap_or_default();
        item.insert(
            "status".into(),
            json!(if status == "completed" {
                "failed"
            } else {
                status
            }),
        );
        item.insert(
            "title".into(),
            json!(if matches!(status, "completed" | "failed") {
                "Context compaction failed"
            } else {
                "Context compaction stopped"
            }),
        );
        if !reason.is_empty() {
            item.insert("summary".into(), json!(reason));
        }
        item.insert("completedAt".into(), json!(completed_at));
        item.insert("updatedAt".into(), json!(completed_at));
        self.emit_turn_item(item);
    }

    /// A notice Claude Code shows: a model's refusal it fell back from, or a warning.
    fn read_notice(&self, state: &mut State, message: &Value) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let content = message["content"].as_str().unwrap_or_default();
        turn.assistant.notice_texts.insert(content.to_owned());
        // A Stop hook's message comes as a passive notice after every turn; only one that stops
        // Claude explains anything.
        if message["subtype"] == "informational"
            && message["level"] == "notice"
            && content.starts_with("Stop says: ")
            && message["prevent_continuation"] != true
        {
            return;
        }
        let native_item_id = message["uuid"].as_str().unwrap_or_default();
        let item = notice(turn, native_item_id, "strong", content, content);
        self.emit_turn_item(item);
    }

    /// A Stop hook asked Claude to go on with the root turn, for something other than the goal:
    /// the reply it ended on is final, and the run goes on for the hook.
    fn read_stop_hook(&self, state: &mut State, message: &Value, feedback: &str) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let at = now();
        if let Some(reply) = turn.assistant.last_reply.clone() {
            self.publish_reply(turn, &reply, "completed", &at, true);
        }
        let (native_item_id, strength) = match message["uuid"].as_str() {
            Some(uuid) => (uuid.to_owned(), "strong"),
            None => (
                format!(
                    "stop-hook:{}:{}",
                    turn.provider_turn_id,
                    turn.item_ordinals.len()
                ),
                "weak",
            ),
        };
        let ordinal = turn.item_ordinal(&native_item_id);
        let mut item = schema::object(item_head(turn, &native_item_id, strength, ordinal));
        insert_all(
            &mut item,
            json!({
                "type": "notification",
                "status": "completed",
                "title": "Stop hook asked Claude to continue",
                "source": { "kind": "system" },
                "outcome": "updated",
                "summary": "Stop hook asked Claude to continue",
                "detail": feedback.trim(),
                "startedAt": at,
                "completedAt": at,
                "updatedAt": at,
            }),
        );
        self.emit_turn_item(item);
    }

    /// What a turn's frame says of the thread's goal (`trackClaudeGoal`), and a Stop hook that
    /// was not the goal's.
    pub(crate) fn read_goal(&self, state: &mut State, message: &Value) {
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        let native = turn.native_thread_id.clone();
        let current = state.goals.get(&native).cloned().unwrap_or(Value::Null);
        let next = goals::next_goal(&current, message);
        if next.is_none()
            && let Some(feedback) = goals::stop_hook_feedback(message)
        {
            self.read_stop_hook(state, message, &feedback);
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        if current["status"] == "active"
            && message["type"] == "assistant"
            && message["parent_tool_use_id"].is_null()
            && message["message"]["model"] != "<synthetic>"
        {
            turn.goal_checked = true;
        }
        let Some(next) = next.filter(|next| *next != current) else {
            return;
        };
        state.goals.insert(native.clone(), next.clone());
        let Some(mut thread) = state.last_provider_thread.get(&native).cloned() else {
            return;
        };
        thread.insert("goal".into(), next);
        thread.insert("updatedAt".into(), json!(now()));
        state.last_provider_thread.insert(native, thread.clone());
        self.emit_provider_thread(state, thread, None);
    }

    /// Whether a completed turn met its goal: it is active, Claude worked under it, and nothing
    /// Claude Code defers the goal's check for still runs.
    pub(crate) fn goal_met(
        &self,
        state: &State,
        turn: &ActiveTurn,
        result: Option<&Value>,
    ) -> bool {
        let terminal_reason = result.map_or(&Value::Null, |result| &result["terminal_reason"]);
        let live = state
            .live
            .as_ref()
            .filter(|live| live.native_thread_id == turn.native_thread_id);
        let deferring = live.is_some_and(|live| {
            state.subagents.iter().any(|(task_id, subagent)| {
                subagent.status() == "running"
                    && subagent.query == live.number
                    && subagent
                        .native_task_type
                        .as_deref()
                        .is_none_or(|kind| GOAL_DEFERRING_TASK_TYPES.contains(&kind))
                    && !state.wakes.buffer.iter().any(|message| {
                        message["type"] == "system"
                            && message["subtype"] == "task_notification"
                            && message["task_id"] == task_id.as_str()
                    })
            })
        });
        state
            .goals
            .get(&turn.native_thread_id)
            .is_some_and(|goal| goal["status"] == "active")
            && turn.goal_checked
            && (terminal_reason.is_null() || *terminal_reason == "completed")
            && state.wakes.roster.is_empty()
            && !deferring
    }

    /// The query's MCP servers before a result, when one was still connecting or needed a
    /// sign-in as it started. Claude reports a sign-in only in its status, which settles late.
    pub(crate) async fn mcp_statuses_for_result(&self, number: u64) -> Option<Vec<Value>> {
        let control = {
            let state = self.lock();
            let live = state
                .live
                .as_ref()
                .filter(|live| live.number == number && live.check_mcp_sign_ins)?;
            state
                .active_turn
                .as_ref()
                .filter(|turn| turn.query == number)?;
            live.control.clone()
        };
        let statuses = tokio::time::timeout(
            MCP_STATUS_TIMEOUT,
            control.control(Control::McpServerStatus),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|statuses| statuses.as_array().cloned())
        .unwrap_or_default();
        Some(statuses)
    }

    /// `announceMcpSignIns`: each MCP server that needs a sign-in, told once per session.
    pub(crate) fn announce_mcp_sign_ins(&self, state: &mut State, statuses: &[Value]) {
        if let Some(live) = state.live.as_mut() {
            live.check_mcp_sign_ins = statuses.iter().any(|status| status["status"] == "pending");
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        for status in statuses {
            let name = status["name"].as_str().unwrap_or_default();
            let key = format!("{}\0{name}", turn.native_thread_id);
            if status["status"] == "connected" {
                state.announced_mcp_sign_ins.remove(&key);
            }
            // Every claude.ai connector the person never connected reports this too.
            if status["status"] != "needs-auth" || status["scope"] == "claudeai" {
                continue;
            }
            if !state.announced_mcp_sign_ins.insert(key) {
                continue;
            }
            let native_item_id = format!("mcp-sign-in:{}:{name}", turn.provider_turn_id);
            let mut item = notice(
                turn,
                &native_item_id,
                "weak",
                &format!("MCP server {name} needs a sign-in"),
                &format!("The {name} MCP server needs a sign-in before Claude can use it."),
            );
            item.insert("mcpSignIn".into(), json!({ "server": name }));
            self.emit_turn_item(item);
        }
    }

    /// The servers the query started with: one connecting, or needing a sign-in other than a
    /// claude.ai connector's, makes its results ask again.
    pub(crate) fn read_init_mcp_servers(&self, state: &mut State, message: &Value) {
        let Some(live) = state.live.as_mut() else {
            return;
        };
        let servers = message["mcp_servers"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for server in &servers {
            if server["status"] == "connected" {
                let name = server["name"].as_str().unwrap_or_default();
                state
                    .announced_mcp_sign_ins
                    .remove(&format!("{}\0{name}", live.native_thread_id));
            }
        }
        live.check_mcp_sign_ins = servers.iter().any(|server| {
            matches!(server["status"].as_str(), Some("pending" | "needs-auth"))
                && !server["name"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("claude.ai ")
        });
    }

    /// The provider thread with the session's goal, once the session knows one.
    pub(crate) fn insert_goal(state: &State, thread: &mut Map<String, Value>, native: &str) {
        if let Some(goal) = state.goals.get(native) {
            thread.insert("goal".into(), goal.clone());
        }
    }
}
