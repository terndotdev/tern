//! A model the running agent refuses. An agent can read its sign-ins and its models once, as it
//! starts, so one that runs since before the user signed in or updated it refuses a model tern
//! already lists. The turn start then starts the agent anew, loads the session again and goes on,
//! at most once.
//!
//! The agent restarts only when nothing is lost by it: it can open the session again, and nothing
//! runs in it. Otherwise it goes on as it is, and the error says what helps.

use serde_json::Value;
use tern_server_acp_core::errors::{self, Failure};
use tern_server_acp_core::runtime::AcpRuntime;

use super::Session;
use super::state::State;
use super::tools::agent_terminal_tool_id;
use crate::tool_item::{ProjectedToolStatus, tool_status};

impl Session {
    /// Readies the agent and its session `session_id` for a turn on `selection`, with the agent
    /// started anew when only a new one may know the model. Runs under the transition permit, so
    /// a Stop, a steer or another turn waits until the agent is there again.
    pub(crate) async fn set_up_turn(
        &self,
        session_id: &str,
        selection: &Value,
        policy: &Value,
    ) -> Result<(), Failure> {
        let restarted = self.restart_runtime_if_required().await?;
        let refusal = match self
            .set_up_session(session_id, selection, policy, restarted)
            .await
        {
            Err(error) if error.refuses_model() => error,
            set_up => return set_up,
        };
        let model = selection["model"].as_str().unwrap_or_default();
        if restarted {
            self.note_refused_model(model);
            return Err(refusal);
        }
        let outdated = self
            .retire_outdated_agent(session_id, model, refusal)
            .await?;
        tracing::info!(
            driver = self.driver,
            provider_session_id = self.provider_session_id.as_str(),
            model,
            "restarting an ACP agent that does not know the chosen model"
        );
        if let Some(outdated) = outdated {
            outdated.close().await;
        }
        let set_up = async {
            let restarted = self.restart_runtime_if_required().await?;
            self.set_up_session(session_id, selection, policy, restarted)
                .await
        }
        .await;
        match &set_up {
            Ok(()) => {}
            Err(error) if error.refuses_model() => self.note_refused_model(model),
            Err(_) => {
                // The new agent may hang, or hold no session: the next turn starts another one
                // instead of asking it again.
                let unusable = {
                    let mut state = self.lock();
                    let unusable = self.retire_runtime(&mut state);
                    self.report_runtime_gone(&mut state);
                    unusable
                };
                if let Some(unusable) = unusable {
                    unusable.close().await;
                }
            }
        }
        set_up
    }

    /// Lets go of the running agent, which answered `refusal` to `model`, for the caller to close
    /// and start anew. An error leaves it and its session as they are, and says why the turn
    /// cannot start.
    async fn retire_outdated_agent(
        &self,
        session_id: &str,
        model: &str,
        refusal: Failure,
    ) -> Result<Option<AcpRuntime>, Failure> {
        let listed = self.listed_models();
        {
            let mut state = self.lock();
            if !state.had_turn && state.models_at_start == listed {
                // Started for this turn, as a replacement that recovers the conversation is.
                state.refused_models.insert(model.to_owned(), listed);
                return Err(refusal);
            }
            if state.refused_models.get(model) == Some(&listed) {
                return Err(refusal);
            }
        }
        let reopens = self
            .negotiated
            .get()
            .is_some_and(|negotiated| negotiated.can_load || negotiated.can_resume);
        let replying = self.flavor.reads_pending_reply() && self.pending_reply(session_id).await;
        let busy = {
            let mut state = self.lock();
            let busy = replying || self.has_open_work(&state);
            if reopens && !busy {
                // In the same lock as the check, so nothing the agent starts or asks now is lost.
                return Ok(self.retire_runtime(&mut state));
            }
            busy
        };
        if !listed.iter().any(|known| known == model) {
            // A new thread's agent would refuse a model tern does not list either.
            return Err(refusal);
        }
        let cause = refusal.encode()["cause"].take();
        Err(errors::outdated_agent(model, reopens && busy, cause).into())
    }

    /// Whether anything still runs or waits in the agent with no turn open: a subagent, a tool
    /// call that outlived its turn, a request to the user, or output that waits for a
    /// continuation run.
    pub(super) fn has_open_work(&self, state: &State) -> bool {
        let subagents = state.carryover.iter().any(|carryover| {
            carryover.subagents.iter().any(|key| {
                state
                    .subagents
                    .get(*key)
                    .is_some_and(|subagent| subagent.task.status.blocks_settlement())
            })
        });
        subagents
            || !state.outliving_tools.is_empty()
            || !state.pending_requests.is_empty()
            || !state.open_agent_requests.is_empty()
            || state.wakes.agent_requests > 0
            || state.wakes.requested
    }

    /// Keeps which of the ending turn's tools the agent has not reported the end of. A turn that
    /// `completed` settles its subagents itself: it leaves them idle or carries them over.
    pub(super) fn note_outliving_tools(&self, state: &mut State, completed: bool) {
        let Some(turn) = state.active_turn.as_ref() else {
            return;
        };
        let open: Vec<String> = turn
            .tools
            .values()
            .into_iter()
            // Agents that never say a call is in progress leave it pending while it runs.
            .filter(|tool| {
                matches!(
                    tool_status(tool.status),
                    ProjectedToolStatus::Pending | ProjectedToolStatus::Running
                )
            })
            .filter(|tool| !completed || self.subagent_update(tool).is_none())
            .map(|tool| tool.tool_call_id)
            .collect();
        state.outliving_tools.extend(open);
    }

    /// Forgets an outliving tool whose end `update` reports, or the agent's terminal it shows.
    pub(super) fn note_outliving_tool_end(&self, state: &mut State, update: &Value) {
        if state.outliving_tools.is_empty() {
            return;
        }
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "tool_call" | "tool_call_update"
                if matches!(
                    update["status"].as_str(),
                    Some("completed" | "failed" | "cancelled")
                ) =>
            {
                let tool_call_id = update["toolCallId"].as_str().unwrap_or_default().trim();
                state.outliving_tools.remove(tool_call_id);
            }
            "terminal_update" if !update["exitStatus"].is_null() => {
                let terminal_id = update["terminalId"].as_str().unwrap_or_default();
                state
                    .outliving_tools
                    .remove(&agent_terminal_tool_id(terminal_id));
            }
            _ => {}
        }
    }

    /// Keeps what tells whether the agent that runs from now on is outdated: `models`, listed as
    /// it started.
    pub(super) fn note_agent_start(&self, state: &mut State, models: Vec<String>) {
        state.models_at_start = models;
        state.had_turn = false;
    }

    /// Remembers that an agent started for this turn refused `model`: another one would refuse it
    /// too, until tern lists other models than when this one started.
    pub(crate) fn note_refused_model(&self, model: &str) {
        let mut state = self.lock();
        let listed = state.models_at_start.clone();
        state.refused_models.insert(model.to_owned(), listed);
    }

    /// The models tern lists for the session's instance now. Not for callers that hold the lock:
    /// it asks the server.
    pub(crate) fn listed_models(&self) -> Vec<String> {
        (self.host.models)(&self.instance_id)
    }
}
