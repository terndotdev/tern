//! What the agent says after its turn ended (`enablePostSettleContinuation`): the output is
//! buffered (`wakeBuffer`), and the session offers the server a continuation run
//! (`offerContinuationRun`). That run sends no prompt: it replays the buffer and settles as a
//! prompt that left work running. A request the agent sends between turns waits for that run
//! (`wakeOnDetachedRequest`).
//!
//! Only what Antigravity's flavor feeds is ported: the background tasks, mutations and
//! monitor prompts of the dropped drivers never fill the buffer here. Nothing in Rust stops a
//! run with a runtime restart yet, so there is no quarantine of a stopped run's wakes
//! (`stoppedRunQuarantine`), and the server asks no session for its pending background work
//! (`hasPendingBackgroundWork`).

use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_acp_core::flavor::ToolCallFiles;
use tern_server_acp_core::model::{
    AcpParsedSessionEvent, AcpToolCallStatus, acp_content_block_display_text,
    parse_session_update_event,
};
use tern_server_provider::event::{ContinuationGuard, Dispatch, OfferGuard};
use tokio::sync::watch;

use super::Session;
use super::finalize::TurnEnd;
use super::state::State;
use super::updates::{is_monitor_chatter, root_update_ingests_output};

/// The session's wakes and the continuation it offered.
#[derive(Debug)]
pub(crate) struct Wakes {
    /// `wakeBuffer`: the root's updates since its turn ended.
    pub buffer: Vec<Value>,
    /// `continuationRequested`: an offer is out, so no other is made.
    pub requested: bool,
    /// `continuationGeneration`: an offer made before the last change is stale.
    pub generation: u64,
    /// `continuationClosed`.
    pub closed: bool,
    /// `lastTurnRoute`: the thread and provider thread an offer continues.
    pub route: Option<(String, String)>,
    /// `agentRequests`: the agent's requests waiting for an answer.
    pub agent_requests: usize,
    /// `turnAttached`: counts the turns that attached, for requests waiting on one.
    pub attached: watch::Sender<u64>,
}

impl Default for Wakes {
    fn default() -> Self {
        Self {
            buffer: Vec::new(),
            requested: false,
            generation: 0,
            closed: false,
            route: None,
            agent_requests: 0,
            attached: watch::channel(0).0,
        }
    }
}

/// What `bufferPostSettleWake` did with an update between turns.
#[derive(Debug, Default, Clone, Copy)]
struct WakeOutcome {
    buffered: bool,
    offer: bool,
    stop: bool,
}

/// How a turn that starts takes the wakes (`startTurn`'s continuation part).
#[derive(Debug, Clone, Copy)]
pub(crate) struct TurnWakes {
    /// The turn is the continuation run: it sends no prompt and replays the buffer.
    pub continuation: bool,
    /// An offer was out when it started.
    pub was_requested: bool,
}

/// `acpPostSettleWakeEvidence`: an update that says the agent works on.
fn wake_evidence(notification: &Value) -> bool {
    if !root_update_ingests_output(notification) {
        return false;
    }
    let update = &notification["update"];
    let kind = update["sessionUpdate"].as_str().unwrap_or_default();
    if matches!(kind, "user_message_chunk" | "agent_message_chunk")
        && update["content"]["type"] == "text"
    {
        let text = update["content"]["text"].as_str().unwrap_or_default();
        if kind == "agent_message_chunk" && text.trim().is_empty() {
            return false;
        }
        if is_monitor_chatter(text) {
            return false;
        }
    }
    true
}

impl Session {
    /// `postSettleContinuationEnabled`, as the running agent negotiated it.
    pub(crate) fn post_settle_continuation(&self, state: &State) -> bool {
        state.active_setup.as_ref().is_some_and(|setup| {
            self.flavor
                .enables_post_settle_continuation(&setup.initialize_result)
        })
    }

    /// Whether a request the agent sends after its turn ended waits for a continuation run.
    pub(crate) fn wakes_on_detached_request(&self, state: &State) -> bool {
        self.post_settle_continuation(state) && self.flavor.wake_on_detached_request()
    }

    /// `acpPostSettleContinuationOfferEvidence`: an update worth a continuation run, a reply or
    /// a tool that ended. A tool still running can outlast the quiet spell.
    fn offer_evidence(&self, notification: &Value) -> bool {
        if !wake_evidence(notification) {
            return false;
        }
        let update = &notification["update"];
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "agent_message_chunk" => acp_content_block_display_text(&update["content"])
                .is_some_and(|text| !text.trim().is_empty()),
            "tool_call" | "tool_call_update" => parse_session_update_event(notification)
                .events
                .into_iter()
                .any(|event| match event {
                    AcpParsedSessionEvent::ToolCallUpdated { tool_call, .. } => matches!(
                        self.flavor
                            .normalize_tool_call(tool_call, ToolCallFiles::Unread)
                            .status,
                        Some(AcpToolCallStatus::Completed | AcpToolCallStatus::Failed)
                    ),
                    _ => false,
                }),
            _ => false,
        }
    }

    /// `offerContinuationRun`: asks the server for a run of the last turn's thread, unless an
    /// offer is out already.
    pub(crate) fn offer_continuation_run(&self, state: &mut State) -> bool {
        let wakes = &mut state.wakes;
        if wakes.closed || wakes.requested {
            return false;
        }
        let Some((thread_id, provider_thread_id)) = wakes.route.clone() else {
            return false;
        };
        wakes.requested = true;
        wakes.generation += 1;
        let guard = SessionGuard {
            session: self.me.clone(),
            generation: wakes.generation,
        };
        tracing::info!(
            driver = self.driver,
            provider_session_id = self.provider_session_id.as_str(),
            thread_id = thread_id.as_str(),
            provider_thread_id = provider_thread_id.as_str(),
            "orchestration-v2.acp-wake-turn-detected"
        );
        self.send_offer(
            json!({
                "threadId": thread_id,
                "providerThreadId": provider_thread_id,
                "driver": self.driver,
                "detail": null,
            }),
            OfferGuard(Arc::new(guard)),
        );
        true
    }

    /// `bufferPostSettleWake`: a root update between turns is kept for the continuation run,
    /// and one worth a run offers it.
    fn buffer_post_settle_wake(&self, state: &mut State, notification: &Value) -> WakeOutcome {
        if notification["sessionId"].as_str() != state.active_session_id.as_deref() {
            return WakeOutcome::default();
        }
        let detached = self.project_detached_unawaited_tool(state, notification);
        if !wake_evidence(notification) {
            return WakeOutcome {
                stop: detached,
                ..WakeOutcome::default()
            };
        }
        let buffered = !detached;
        if buffered {
            state.wakes.buffer.push(notification.clone());
        }
        WakeOutcome {
            buffered,
            offer: self.offer_evidence(notification),
            stop: true,
        }
    }

    /// A root update with no turn open: a wake for the continuation run, the end of a
    /// carried-over subagent, or history.
    pub(crate) fn handle_update_between_turns(&self, state: &mut State, notification: &Value) {
        if !self.post_settle_continuation(state) {
            if self.project_detached_unawaited_tool(state, notification) {
                return;
            }
            // An end a carried-over subagent reports between turns is not history either.
            if self.carryover_subagent_ends(state, notification) {
                return;
            }
            self.record_loaded_history(state, notification);
            return;
        }
        let outcome = self.buffer_post_settle_wake(state, notification);
        let carryover_ended = self.carryover_subagent_ends(state, notification);
        let offered = outcome.offer && self.offer_continuation_run(state);
        if carryover_ended && !outcome.buffered {
            // `acpCarryoverTerminalShouldClearContinuation`.
            if !offered && state.wakes.buffer.is_empty() {
                state.wakes.requested = false;
            }
            return;
        }
        if outcome.stop {
            return;
        }
        self.record_loaded_history(state, notification);
    }

    /// A completed turn whose end left wakes worth a run offers one (`finalizeTurn`'s tail).
    pub(crate) fn offer_after_turn(&self, state: &mut State) {
        if !self.post_settle_continuation(state) {
            return;
        }
        let worth = state
            .wakes
            .buffer
            .iter()
            .any(|notification| self.offer_evidence(notification));
        if worth && state.active_session_id.is_some() {
            self.offer_continuation_run(state);
        }
    }

    /// How a turn that starts takes the wakes: it routes later offers, and a turn the user
    /// started drops the wakes no run took.
    pub(crate) fn begin_turn_wakes(&self, state: &mut State, input: &Value) -> TurnWakes {
        state.wakes.route = Some((
            input["threadId"].as_str().unwrap_or_default().to_owned(),
            input["providerThread"]["id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        ));
        let message = &input["message"];
        let created_by_agent = message["createdBy"] == "agent";
        // `acpIsProviderContinuationMessage`.
        let continuation = self.post_settle_continuation(state)
            && created_by_agent
            && message["creationSource"] == "provider";
        // `acpIsAppOwnedWakeTurn`: a delegated child's report says nothing of these wakes.
        let app_owned = created_by_agent && message["creationSource"] == "server";
        let wakes = &mut state.wakes;
        let was_requested = wakes.requested;
        // `acpTurnStartShouldPreserveContinuation`: a user's turn before the queued run leaves
        // its buffer to it.
        let preserve = !continuation && was_requested && !wakes.buffer.is_empty();
        if !continuation && !app_owned && !preserve {
            wakes.buffer.clear();
        }
        if !preserve {
            wakes.generation += 1;
            wakes.requested = false;
        }
        TurnWakes {
            continuation,
            was_requested,
        }
    }

    /// A turn attached: requests waiting for one go on.
    pub(crate) fn attach_turn(&self, state: &mut State) {
        state.wakes.attached.send_modify(|attached| *attached += 1);
    }

    /// The continuation run replays the wakes of its session and settles as a prompt that
    /// left work running.
    pub(crate) fn drain_wakes(&self, state: &mut State, wakes: TurnWakes) {
        state.wakes.requested = false;
        let Some(session_id) = state
            .active_turn
            .as_ref()
            .map(|turn| turn.native_thread_id.clone())
        else {
            return;
        };
        let buffer = std::mem::take(&mut state.wakes.buffer);
        let drained: Vec<Value> = buffer
            .into_iter()
            .filter(|notification| notification["sessionId"].as_str() == Some(&session_id))
            .collect();
        for notification in &drained {
            self.handle_session_update(state, notification);
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return;
        };
        turn.prompt_settled = true;
        turn.prompt_settled_status = Some(TurnEnd::Completed);
        let provider_turn_id = turn.provider_turn_id.clone();
        let drained = drained.len();
        if !self.flavor.reports_subagents_at_work() {
            self.settle_continuation_run(state, drained, wakes.was_requested);
            return;
        }
        // The replayed reply ended before the prompt counted as settled.
        let Some(session) = self.me.upgrade() else {
            return;
        };
        tokio::spawn(async move {
            session.idle_reported_subagents(&provider_turn_id).await;
            let _reads = session.read_turn_end().await;
            let mut state = session.lock();
            if state
                .active_turn
                .as_ref()
                .is_some_and(|turn| turn.provider_turn_id == provider_turn_id && !turn.finalized)
            {
                session.settle_continuation_run(&mut state, drained, wakes.was_requested);
            }
        });
    }

    /// The continuation run, its wakes replayed: it waits like a settled prompt, or completes
    /// at once when nothing was buffered and no run was asked for.
    fn settle_continuation_run(&self, state: &mut State, drained: usize, was_requested: bool) {
        let defers = self.defers_finalize(state);
        if drained == 0 && !(was_requested && defers) {
            self.finalize_turn(state, TurnEnd::Completed, None);
            return;
        }
        if drained > 0 {
            self.schedule_post_settle_hold_expiry(state);
        }
        self.schedule_deferred_finalize(state);
    }

    /// `awaitRequestTurn`: a request the agent sends with no turn open waits for one, which a
    /// continuation offer asks for. False when the session closed first.
    pub(crate) async fn await_request_turn(&self, generation: u64) -> Option<bool> {
        loop {
            let mut attached = {
                let mut state = self.lock();
                if state.generation != generation {
                    return None;
                }
                if !self.wakes_on_detached_request(&state) || state.active_turn.is_some() {
                    return Some(true);
                }
                if state.closed || state.wakes.closed {
                    return Some(false);
                }
                self.offer_continuation_run(&mut state);
                state.wakes.attached.subscribe()
            };
            attached.mark_unchanged();
            if attached.changed().await.is_err() {
                return Some(false);
            }
        }
    }

    /// `holdingAgentRequest`: the request holds a settled turn open until it is answered.
    pub(crate) fn hold_request(&self, generation: u64) -> Option<RequestHold> {
        let mut state = self.lock();
        if state.generation != generation || !self.wakes_on_detached_request(&state) {
            return None;
        }
        state.wakes.agent_requests += 1;
        Some(RequestHold {
            session: self.me.clone(),
            generation,
        })
    }

    /// A new agent for the session (`commitReplacementSession`): the old one's wakes go, and an
    /// offer made for them no longer runs.
    pub(crate) fn reset_wakes(&self, state: &mut State) {
        state.wakes.generation += 1;
        state.wakes.buffer.clear();
        state.wakes.requested = false;
    }

    /// The session closes: no offer runs from now on.
    pub(crate) fn close_wakes(&self, state: &mut State) {
        state.wakes.closed = true;
        state.wakes.generation += 1;
        self.attach_turn(state);
    }
}

/// An agent request held open (`holdingAgentRequest`'s token): its answer lets the turn go on.
pub(crate) struct RequestHold {
    session: Weak<Session>,
    generation: u64,
}

impl Drop for RequestHold {
    fn drop(&mut self) {
        let Some(session) = self.session.upgrade() else {
            return;
        };
        let mut state = session.lock();
        if state.generation != self.generation {
            return;
        }
        state.wakes.agent_requests = state.wakes.agent_requests.saturating_sub(1);
        if session.flavor.reply_ends_with_usage_update()
            && let Some(turn) = state.active_turn.as_mut()
        {
            // The agent goes on with its reply once the request is answered.
            turn.reply_open = true;
        }
        session.rearm_deferred_finalize(&mut state);
    }
}

/// An offer's callbacks (`clearIfCurrent`, `dispatchIfCurrent`), kept for the server.
struct SessionGuard {
    session: Weak<Session>,
    generation: u64,
}

impl SessionGuard {
    /// The offer is still the session's current one.
    fn current(&self, session: &Session) -> bool {
        let state = session.lock();
        state.wakes.generation == self.generation && state.wakes.requested
    }

    /// Frees the session to offer again, if this offer is still its own.
    fn clear(&self, session: &Session) {
        let mut state = session.lock();
        if state.wakes.generation == self.generation {
            state.wakes.requested = false;
        }
    }
}

impl ContinuationGuard for SessionGuard {
    fn clear_if_current(&self) {
        if let Some(session) = self.session.upgrade() {
            self.clear(&session);
        }
    }

    fn dispatch_if_current(
        &self,
        dispatch: Dispatch,
    ) -> BoxFuture<'static, Option<Result<(), String>>> {
        let guard = SessionGuard {
            session: self.session.clone(),
            generation: self.generation,
        };
        Box::pin(async move {
            let session = guard.session.upgrade()?;
            if !guard.current(&session) {
                return None;
            }
            // The flag stays until the run starts, so late updates cannot offer another.
            let dispatched = dispatch.await;
            if dispatched.is_err() {
                guard.clear(&session);
            }
            Some(dispatched)
        })
    }
}
