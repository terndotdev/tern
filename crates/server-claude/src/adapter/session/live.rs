//! The live query's frames, read in order (`openQuery`'s `querySession.messages` loop), and what
//! the SDK asks of the session while it runs.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use serde_json::Value;
use tern_server_provider::failure::{ProviderFailureInput, make_provider_failure};
use tokio::sync::{mpsc, watch};

use super::Session;
use super::finalize::TurnEnd;
use crate::adapter::result;
use crate::pipe::{CallbackAnswer, CallbackError, QueryCallbacks, QueryEnd, QueryEvent};
use crate::usage::{limits, tokens};

/// How long a killed CLI gets to exit before what it left settles without it.
const KILL_TIMEOUT: Duration = Duration::from_secs(5);

/// What the SDK asks of a query: the CLI's start, tool requests, MCP forms, dialogs and
/// hooks, each answered by the session ([`super::requests`]).
pub(crate) struct Callbacks {
    pub pid: Arc<AtomicU32>,
    pub session: Weak<Session>,
}

impl Callbacks {
    /// Runs `answer` on the session, or fails when it closed.
    fn on_session<F, Fut>(&self, answer: F) -> CallbackAnswer
    where
        F: FnOnce(Arc<Session>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<Value, CallbackError>> + Send,
    {
        let session = self.session.upgrade();
        Box::pin(async move {
            match session {
                Some(session) => answer(session).await,
                None => Err(CallbackError("The Claude session closed.".into())),
            }
        })
    }
}

impl QueryCallbacks for Callbacks {
    fn spawned(&self, pid: u32) -> CallbackAnswer<()> {
        let open = self
            .session
            .upgrade()
            .is_some_and(|session| !session.lock().closed);
        if open {
            self.pid.store(pid, Ordering::Relaxed);
        }
        Box::pin(async move {
            if open {
                tracing::debug!(pid, "Claude Code started");
                Ok(())
            } else {
                Err(CallbackError("The Claude session closed.".into()))
            }
        })
    }

    fn can_use_tool(&self, request: Value) -> CallbackAnswer {
        self.on_session(move |session| async move { session.can_use_tool(&request, true).await })
    }

    fn elicitation(&self, request: Value) -> CallbackAnswer {
        self.on_session(move |session| async move { session.elicitation(&request).await })
    }

    fn user_dialog(&self, request: Value) -> CallbackAnswer {
        self.on_session(move |session| async move { session.user_dialog(&request).await })
    }

    fn hook(&self, request: Value) -> CallbackAnswer {
        self.on_session(move |session| async move { Ok(session.hook(&request)) })
    }
}

impl Session {
    /// Reads query `number`'s frames until it ends, then settles what it leaves.
    pub(crate) fn pump(
        &self,
        number: u64,
        resumed: bool,
        mut events: mpsc::UnboundedReceiver<QueryEvent>,
        closed: watch::Sender<bool>,
    ) {
        let session = self.this.clone();
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(session) = session.upgrade() else {
                    break;
                };
                match event {
                    QueryEvent::Message(message) => {
                        // Frames are read in order, so the result waits here for the status.
                        let statuses = if message["type"] == "result" {
                            session.mcp_statuses_for_result(number).await
                        } else {
                            None
                        };
                        session.read_frame(number, resumed, &message, statuses);
                    }
                    QueryEvent::Ended(end) => {
                        session.query_ended(number, &end);
                        break;
                    }
                }
            }
            let _ = closed.send(true);
        });
    }

    /// One frame: what the live query keeps of it, then the turn's handling.
    fn read_frame(
        &self,
        number: u64,
        resumed: bool,
        message: &Value,
        mcp_statuses: Option<Vec<Value>>,
    ) {
        let mut state = self.lock();
        let Some(live) = state.live.as_mut().filter(|live| live.number == number) else {
            return;
        };
        live.end.saw(message);
        let kind = message["type"].as_str().unwrap_or_default();
        let subtype = message["subtype"].as_str().unwrap_or_default();
        // The panel's limits follow what Claude reports, idle or in a turn (`onUsageLimits`). A
        // model-scoped bucket takes the name the registry's last usage read gave it. A turn that
        // finishes in a home the instance has left reports another account's, which are not its.
        if kind == "rate_limit_event"
            && let Some(mut report) = limits::rate_limit_event_update(
                &message["rate_limit_info"],
                &self.host.scoped_limit_names(&self.instance().instance_id),
            )
            && self.moved_instance().is_none()
        {
            report["checkedAt"] = serde_json::json!(super::now());
            self.host.usage_limits(&self.instance().instance_id, report);
        }
        if kind == "system" && subtype == "init" {
            if !live.received_init {
                live.received_init = true;
                if let Some(mode) = message["permissionMode"].as_str() {
                    live.opened_permission_mode = mode.to_owned();
                }
                live.claude_code_version =
                    message["claude_code_version"].as_str().map(str::to_owned);
                if resumed
                    && !result::resume_restores_model_ledger(live.claude_code_version.as_deref())
                {
                    live.model_ledger = Some(Default::default());
                }
            }
            self.read_init_mcp_servers(&mut state, message);
            let Some(live) = state.live.as_mut() else {
                return;
            };
            let session_id = message["session_id"].as_str().unwrap_or_default();
            if !session_id.is_empty() && session_id != live.native_thread_id {
                let native = live.native_thread_id.clone();
                state
                    .cleared_native_sessions
                    .insert(native, session_id.to_owned());
            }
        }
        let Some(live) = state.live.as_mut() else {
            return;
        };
        if kind == "system"
            && (subtype == "init" || subtype == "status")
            && let Some(mode) = message["permissionMode"].as_str()
        {
            live.permission_mode = mode.to_owned();
        }
        let mut growth = None;
        if kind == "result" {
            let ledger = tokens::model_ledger(&message["modelUsage"]);
            growth = tokens::ledger_delta(live.model_ledger.as_ref(), ledger.as_ref());
            // A ledger that went backwards cannot anchor the next turn's growth.
            live.model_ledger = if growth.is_none() && live.model_ledger.is_some() {
                None
            } else {
                ledger
            };
            // A stopping query's late result must not replace its successor's anchor.
            if !live.stopping {
                let native = live.native_thread_id.clone();
                let ledger = live.model_ledger.clone();
                let session_id = state
                    .cleared_native_sessions
                    .get(&native)
                    .cloned()
                    .unwrap_or(native);
                let mut shared = self.shared.lock();
                match ledger {
                    Some(ledger) => {
                        shared.model_ledgers.insert(session_id, ledger);
                    }
                    None => {
                        shared.model_ledgers.remove(&session_id);
                    }
                }
            }
            let mut shared = self.shared.lock();
            let mut new_window = false;
            for (model, window) in tokens::reported_context_windows(&message["modelUsage"]) {
                new_window |= shared.reported_context_windows.insert(model, window as f64)
                    != Some(window as f64);
            }
            drop(shared);
            if let Some(live) = state.live.as_mut() {
                live.result_new_window = new_window;
                live.result_mcp_statuses = mcp_statuses;
            }
        }
        self.watch_frame(&mut state, number, message);
        self.route_frame(&mut state, number, message, growth);
        // A result held for the echo is read without them.
        if let Some(live) = state.live.as_mut().filter(|live| live.number == number) {
            live.result_mcp_statuses = None;
            live.result_new_window = false;
        }
    }

    /// Ends query `number`, whose CLI did not stop when asked to: its process group is killed, and
    /// what it leaves settles even when its frames never end. Nothing it still sends counts, and
    /// the next turn opens a new query.
    pub(super) async fn kill_query(&self, number: u64) {
        let killing = {
            let mut state = self.lock();
            state
                .live
                .as_mut()
                .filter(|live| live.number == number)
                .map(|live| {
                    live.stopping = true;
                    (live.control.clone(), live.closed.clone())
                })
        };
        let Some((control, mut closed)) = killing else {
            return;
        };
        let exited = tokio::time::timeout(KILL_TIMEOUT, async {
            let _ = control.close(true).await;
            let _ = closed.wait_for(|closed| *closed).await;
        })
        .await;
        if exited.is_err() {
            tracing::warn!("Claude's CLI did not report its exit once killed");
        }
        self.query_ended(number, &QueryEnd::default());
    }

    /// The query's frames ended: a query tern was not closing failed, and its turn with it.
    pub(super) fn query_ended(&self, number: u64, end: &QueryEnd) {
        let mut state = self.lock();
        let Some(live) = state.live.as_ref().filter(|live| live.number == number) else {
            return;
        };
        let failure = live.end.failure(end);
        let stopping = live.stopping;
        let echo_mode = live.echo_mode;
        let native = live.native_thread_id.clone();
        if let Some(failure) = &failure
            && failure.conversation_not_found()
        {
            state.missing_native_threads.insert(native.clone());
        }
        state.ended_query_echo = Some(echo_mode);
        // It reads no answer any more.
        self.cancel_requests_of(&mut state, number);
        state.live = None;
        state.live_native_thread = None;
        // Nor does a subagent it left in the background work on.
        state.wakes.backgrounded.clear();
        self.hold_home(&mut state);
        self.report_cli_gone(&mut state);
        // Frames held for an echo that will not come are the turn's after all.
        if state
            .active_turn
            .as_ref()
            .is_some_and(|turn| turn.query == number && !turn.held_root_frames.is_empty())
        {
            self.release_held_frames(&mut state, number);
        }
        // The subagents it ran end with it, stopped when tern stopped it.
        let interrupted = stopping
            || state
                .active_turn
                .as_ref()
                .is_some_and(|turn| turn.query == number && turn.interrupted);
        self.end_subagents_of_query(&mut state, number, interrupted);
        let Some(turn) = state
            .active_turn
            .as_ref()
            .filter(|turn| turn.query == number)
        else {
            if let Some(failure) = &failure {
                let failure = failure.log_text();
                tracing::warn!(failure, "Claude's query ended with an error between turns");
            }
            self.end_process_work(&mut state, &native, "idle");
            return;
        };
        let interrupted = stopping || turn.interrupted;
        if let Some(failure) = &failure {
            let failure = failure.log_text();
            tracing::warn!(
                provider_turn_id = turn.provider_turn_id,
                failure,
                "Claude's query ended with an error"
            );
        }
        if interrupted {
            self.finalize_turn(&mut state, TurnEnd::Interrupted, None, None, None);
            return;
        }
        let exit = failure
            .as_ref()
            .and_then(crate::query::runner::RunnerError::process_exit_failure);
        let cause = failure
            .as_ref()
            .map(tern_server_provider::adapter_error::Cause::live);
        let provider_failure = make_provider_failure(&ProviderFailureInput {
            cause: cause.as_ref(),
            message: exit.as_ref().map(|(message, _)| message.as_str()),
            code: exit.as_ref().map(|(_, code)| code.as_str()),
            class: Some("transport_error"),
            ..ProviderFailureInput::default()
        });
        self.finalize_turn(
            &mut state,
            TurnEnd::Failed,
            Some(provider_failure),
            None,
            None,
        );
    }
}
