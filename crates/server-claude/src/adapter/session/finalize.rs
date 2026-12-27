//! A turn's end (`finalizeActiveTurn`): its text closes, a result's text stands in for a reply
//! no message carried, and the provider turn, the provider thread and the terminal event go out.

use serde_json::{Value, json};
use tern_server_provider::event::{ProviderEvent, TurnTerminal};
use tern_server_provider::failure::terminal_failure;
use tern_server_provider::schema;

use super::state::{EchoMode, State};
use super::text::TextKind;
use super::turn::provider_turn_payload;
use super::{Session, now};
use crate::adapter::instance::DRIVER;
use crate::adapter::result::join_fallback_text;
use crate::usage::tokens::{self, LedgerUsage, TurnObservations};

pub(crate) use crate::adapter::result::Terminal as TurnEnd;

impl Session {
    /// Ends the active turn as `status`. `result` is the result frame that ended it, with the
    /// ledger growth it reported.
    pub(crate) fn finalize_turn(
        &self,
        state: &mut State,
        status: TurnEnd,
        failure: Option<Value>,
        result: Option<&Value>,
        growth: Option<LedgerUsage>,
    ) {
        let Some(turn) = state.active_turn.as_ref() else {
            return;
        };
        // A turn tern stopped for outlasting the retry budget fails with what it waited on.
        let (status, failure) = match &turn.retry_budget_failure {
            Some(budget) if status == TurnEnd::Interrupted => {
                (TurnEnd::Failed, Some(budget.clone()))
            }
            _ => (status, failure),
        };
        let turn_id = turn.native_turn_id.clone();
        // The turn is still open here, so no `launch` shows for it.
        self.report_startup_phase(state, None);
        self.flush_turn_text(state, TextKind::Reasoning, &turn_id);
        if status == TurnEnd::Completed {
            self.flush_turn_text(state, TextKind::Assistant, &turn_id);
        } else {
            self.cut_off_streamed_text(state);
        }
        // Claude holds the notes the turn's prompt and steers carried once it completes.
        if status == TurnEnd::Completed
            && let Some(turn) = state.active_turn.as_ref()
            && let Some(offered) = turn.app_context_offered.clone()
        {
            let native_thread_id = turn.native_thread_id.clone();
            state
                .delivered_app_context
                .insert(native_thread_id, offered);
        }
        let live_query = state.live.as_ref().map(|live| live.number);
        let echo_mode = match &state.live {
            Some(live) => Some(live.echo_mode),
            None => state.ended_query_echo,
        };
        let echoes_prompts = matches!(echo_mode, Some(EchoMode::Early | EchoMode::ResultOnly));
        let Some(mut turn) = state.active_turn.take() else {
            return;
        };
        turn.clear_unanswered_watch();
        let completed_at = now();
        self.settle_steers(&mut turn, status, live_query, echoes_prompts, &completed_at);
        self.close_compaction(&mut turn, status.as_str(), result, &completed_at);
        self.end_turn_tool_calls(&mut turn, status.as_str(), &completed_at);
        let failed_retry = self.settle_provider_retry(&mut turn, status.as_str(), &completed_at);

        let fallback = join_fallback_text(
            &turn.assistant.earlier_fallback_text,
            &turn.assistant.fallback_text,
        );
        if turn.assistant.emitted_native_item_ids.is_empty() && !fallback.is_empty() {
            let native_item_id = turn.assistant.fallback_native_item_id.clone();
            let started_at = turn.started_at.clone();
            self.publish_assistant(
                &mut turn,
                &native_item_id,
                &fallback,
                "completed",
                &started_at,
                None,
                &completed_at,
                false,
            );
        }

        let failed = status == TurnEnd::Failed;
        let failure_item_ordinal = failed
            .then(|| turn.item_ordinal(&format!("terminal-failure:{}", turn.provider_turn_id)));
        let failure = failed.then(|| {
            let failure = terminal_failure(failure.as_ref().unwrap_or(&Value::Null));
            schema::failure(&failure)
                .as_object()
                .cloned()
                .unwrap_or_default()
        });

        let mut provider_turn = provider_turn_payload(&turn, status.as_str(), Some(&completed_at));
        let observed = TurnObservations {
            root_models: turn.root_models.clone(),
            ledger: result
                .is_some()
                .then(|| tokens::add_ledger_usage(turn.steered_ledger_usage, growth))
                .flatten(),
        };
        provider_turn.insert(
            "turnTokenUsage".into(),
            tokens::turn_token_usage(
                result,
                !turn.subagent_task_ids.is_empty(),
                status.as_str(),
                &turn.steered_segment_usage,
                &observed,
            ),
        );
        self.emit(ProviderEvent::ProviderTurnUpdated {
            driver: DRIVER.into(),
            thread_id: None,
            provider_turn,
            retained_runtime_request_ids: None,
        });

        // Background work outlives a failed turn while the process that ran it stays open.
        let process_keeps_tasks = status == TurnEnd::Failed
            && state.live.as_ref().is_some_and(|live| {
                !live.stopping && live.last_turn.as_deref() == Some(turn.provider_turn_id.as_str())
            });
        if status != TurnEnd::Completed && !process_keeps_tasks {
            state.wakes.forget_background_work();
        }
        let run_ordinal = turn.input["runOrdinal"].clone();
        let mut thread = turn.input["providerThread"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        thread.insert("providerSessionId".into(), json!(self.provider_session_id));
        // A stopped turn that wrote to the transcript moved past the pinned head.
        if (status == TurnEnd::Completed || turn.native_message_cursor.is_some())
            && thread
                .get("nativeConversationHeadRef")
                .is_some_and(|head| !head.is_null())
        {
            thread.insert("nativeConversationHeadRef".into(), Value::Null);
        }
        if status == TurnEnd::Completed && self.goal_met(state, &turn, result) {
            let goal = crate::adapter::goals::completed(&state.goals[&turn.native_thread_id]);
            state.goals.insert(turn.native_thread_id.clone(), goal);
        }
        Self::insert_goal(state, &mut thread, &turn.native_thread_id);
        if thread.get("firstRunOrdinal").is_none_or(Value::is_null) {
            thread.insert("firstRunOrdinal".into(), run_ordinal.clone());
        }
        thread.insert("lastRunOrdinal".into(), run_ordinal.clone());
        let (tasks, pending) = Self::pending_background_tasks(state, &turn.native_thread_id);
        thread.insert("pendingBackgroundTasks".into(), json!(tasks));
        // Claude Code no longer has the session: the next turn starts a fresh one with the thread
        // handed over, where resuming this one would fail every time.
        let gone = state
            .missing_native_threads
            .contains(&turn.native_thread_id);
        thread.insert(
            "status".into(),
            json!(match status {
                _ if gone => "error",
                TurnEnd::Completed => "active",
                _ => "idle",
            }),
        );
        thread.insert("updatedAt".into(), json!(completed_at));
        state
            .last_provider_thread
            .insert(turn.native_thread_id.clone(), thread.clone());
        self.emit_provider_thread(state, thread, Some(pending));
        self.watch_ended_work(state, turn.native_thread_id.clone());

        self.emit(ProviderEvent::TurnTerminal(Box::new(TurnTerminal {
            driver: DRIVER.into(),
            provider_thread_id: turn.provider_thread_id().to_owned(),
            provider_turn_id: turn.provider_turn_id.clone(),
            run_ordinal: run_ordinal.as_u64().unwrap_or(0),
            status: status.as_str().to_owned(),
            failure,
            failure_item_ordinal,
            failure_item_id: None,
            retry: failed_retry
                .as_ref()
                .and_then(|retry| retry.retry.as_object().cloned()),
            retry_started_at: failed_retry.map(|retry| retry.started_at),
            reason: None,
            thread_disposition: if gone { "broken" } else { "reusable" }.into(),
            prompt_dropped: None,
            child_turns_continue: None,
            retained_runtime_request_ids: None,
        })));
        self.report_cli_gone(state);
        self.hold_home(state);
    }
}
