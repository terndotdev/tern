//! Another session on the same agent (`loadSession`, `resumeSession`, `forkSession`,
//! `closeSession` in `AcpSessionRuntime.ts`), and `session/load`'s replay-idle readiness: an
//! agent whose load replays history and never answers is loaded once its replay goes quiet,
//! and its real answer, if it comes, is adopted when nothing changed since.

use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::start::{activation_payload, setup_config_options};
use super::{
    AcpRuntime, Activation, SESSION_LOAD_REPLAY_IDLE_GAP, SESSION_LOAD_TIMEOUT, StartResult,
    updates,
};
use crate::model;
use crate::rpc::AcpError;

/// The real answer of a load that replay idle made usable first.
pub(crate) struct LateLoad {
    pub(crate) payload: Value,
    pub(crate) provisional: Value,
    pub(crate) response: Option<JoinHandle<Result<Option<Value>, AcpError>>>,
    pub(crate) generation: u64,
}

/// Metadata can arrive before the response names the new root.
pub(crate) struct PendingAdoption {
    /// A resume names its target. A fork can only identify its target from the response.
    pub(crate) target: Option<String>,
    pub(crate) metadata: Vec<Value>,
}

struct Adoption<'a>(&'a super::Inner);

impl<'a> Adoption<'a> {
    fn begin(inner: &'a super::Inner, target: Option<&str>) -> Self {
        inner.lock().adoption = Some(PendingAdoption {
            target: target.map(str::to_owned),
            metadata: Vec::new(),
        });
        Self(inner)
    }
}

impl Drop for Adoption<'_> {
    fn drop(&mut self) {
        self.0.lock().adoption = None;
    }
}

impl AcpRuntime {
    /// `loadSession`: `session/load` of another session, adopted as the root.
    pub async fn load_session(
        &self,
        session_id: &str,
        activation: Option<&Activation>,
    ) -> Result<StartResult, AcpError> {
        self.start().await?;
        let _activation = self.inner().session_activation.lock().await;
        let started = self.started()?;
        let payload = activation_payload(
            self.inner(),
            session_id,
            &started.initialize_result,
            activation,
        );
        let response = run_load_with_replay_idle(self, payload, &started.initialize_result).await?;
        let adopted = self.adopt_session(session_id, response)?;
        self.follow_late_load(&adopted, None);
        Ok(adopted)
    }

    /// `resumeSession`.
    pub async fn resume_session(
        &self,
        session_id: &str,
        activation: Option<&Activation>,
    ) -> Result<StartResult, AcpError> {
        self.start().await?;
        let inner = self.inner();
        let _activation = inner.session_activation.lock().await;
        let started = self.started()?;
        self.cancel_late_load();
        let payload = activation_payload(
            self.inner(),
            session_id,
            &started.initialize_result,
            activation,
        );
        let _pending = Adoption::begin(inner, Some(session_id));
        let response = inner.call("session/resume", payload, None).await?;
        self.adopt_session(session_id, response)
    }

    /// `forkSession`: the fork becomes the root.
    pub async fn fork_session(
        &self,
        session_id: &str,
        activation: Option<&Activation>,
        meta: Option<Value>,
    ) -> Result<StartResult, AcpError> {
        self.start().await?;
        let inner = self.inner();
        let _activation = inner.session_activation.lock().await;
        let started = self.started()?;
        self.cancel_late_load();
        let mut payload = activation_payload(
            self.inner(),
            session_id,
            &started.initialize_result,
            activation,
        );
        if let Some(meta) = meta {
            payload["_meta"] = meta;
        }
        let _pending = Adoption::begin(inner, None);
        let response = inner.call("session/fork", payload, None).await?;
        let fork_id = response["sessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| AcpError::call("session/fork", "ACP fork returned no session ID"))?
            .to_owned();
        self.adopt_session(&fork_id, response)
    }

    /// `closeSession`: the root, or the session named.
    pub async fn close_session(&self, session_id: Option<&str>) -> Result<Value, AcpError> {
        let started = self.start().await?;
        let session_id = session_id.unwrap_or(&started.session_id);
        self.inner()
            .call("session/close", json!({ "sessionId": session_id }), None)
            .await
    }

    /// `adoptSession`: another session's setup becomes the root's.
    fn adopt_session(&self, session_id: &str, setup: Value) -> Result<StartResult, AcpError> {
        let inner = self.inner();
        inner.ensure_connected()?;
        let mut state = inner.lock();
        let current = state
            .started
            .as_ref()
            .ok_or_else(|| AcpError::transport("ACP session runtime has not been started"))?;
        let initialize_result = current.initialize_result.clone();
        let synthetic_replay_idle = setup["_meta"]["ternSessionLoadReady"] == "replay_idle";
        let model_config_id = model::extract_model_config_id(&setup).or_else(|| {
            synthetic_replay_idle
                .then(|| current.model_config_id.clone())
                .flatten()
        });
        match model::parse_session_mode_state(&setup) {
            Some(modes) => state.mode_state = Some(modes),
            None if !synthetic_replay_idle => state.mode_state = None,
            None => {}
        }
        // A synthetic replay-idle answer carries no options; the live ones still validate writes.
        if !setup["configOptions"].is_null() || !synthetic_replay_idle {
            inner
                .config_options
                .send_replace(setup_config_options(&setup));
        }
        let next = StartResult {
            session_id: session_id.to_owned(),
            initialize_result,
            session_setup_result: setup,
            model_config_id,
        };
        state.tool_calls.clear();
        updates::close_assistant_segment(&mut state, &inner.events);
        state.started = Some(next.clone());
        // A write sent to the old root cannot change this root's configuration.
        state.config_option_updates += 1;
        if let Some(pending) = state.adoption.take() {
            for notification in pending.metadata {
                if notification["sessionId"].as_str() == Some(session_id) {
                    updates::process(inner, &mut state, &notification);
                }
            }
        }
        Ok(next)
    }

    /// `cancelLateSessionLoad`.
    pub(crate) fn cancel_late_load(&self) {
        let late = self.inner().lock().late_load.take();
        if let Some(handle) = late.and_then(|late| late.response) {
            handle.abort();
        }
    }

    /// `followLateSessionLoad`: adopts the real `session/load` answer once it comes, unless
    /// the session or its configuration changed since the provisional start.
    pub(crate) fn follow_late_load(&self, started: &StartResult, baseline: Option<u64>) {
        let inner = self.inner().clone();
        let (handle, generation, payload) = {
            let mut state = inner.lock();
            let Some(late) = state.late_load.as_mut() else {
                return;
            };
            if late.provisional != started.session_setup_result {
                return;
            }
            let Some(handle) = late.response.take() else {
                return;
            };
            (handle, late.generation, late.payload.clone())
        };
        let (provisional_options, provisional_modes, baseline) = {
            let state = inner.lock();
            (
                inner.config_options.borrow().clone(),
                state.mode_state.clone(),
                baseline.unwrap_or(state.session_change_count),
            )
        };
        let started = started.clone();
        let _ = payload;
        tokio::spawn(async move {
            let Ok(Ok(Some(response))) = handle.await else {
                return;
            };
            let _permit = inner.notifications.lock().await;
            let mut state = inner.lock();
            let current = state
                .late_load
                .as_ref()
                .is_some_and(|late| late.generation == generation);
            if !current
                || state.started.as_ref() != Some(&started)
                || state.stopping
                || *inner.config_options.borrow() != provisional_options
                || state.mode_state != provisional_modes
                || state.session_change_count != baseline
            {
                return;
            }
            state.late_load = None;
            let result = StartResult {
                session_setup_result: response.clone(),
                model_config_id: model::extract_model_config_id(&response)
                    .or_else(|| started.model_config_id.clone()),
                ..started.clone()
            };
            state.started = Some(result.clone());
            let modes = model::parse_session_mode_state(&response);
            if let Some(modes) = &modes {
                state.mode_state = Some(modes.clone());
            }
            if !response["configOptions"].is_null() {
                let notification = json!({
                    "sessionId": started.session_id,
                    "update": {
                        "sessionUpdate": "config_option_update",
                        "configOptions": response["configOptions"],
                    },
                });
                updates::process(&inner, &mut state, &notification);
            } else if let Some(modes) = modes {
                let notification = json!({
                    "sessionId": started.session_id,
                    "update": {
                        "sessionUpdate": "current_mode_update",
                        "currentModeId": modes.current_mode_id,
                    },
                });
                updates::process(&inner, &mut state, &notification);
            }
            let _ = inner
                .events
                .send(updates::RuntimeEvent::SessionSetupAdopted(result));
        });
    }
}

/// `runLoadSessionWithReplayIdle`: `session/load`, bounded by [`SESSION_LOAD_TIMEOUT`], or, for
/// agents that may never answer it, its replay going quiet.
pub(crate) async fn run_load_with_replay_idle(
    runtime: &AcpRuntime,
    payload: Value,
    initialize_result: &Value,
) -> Result<Value, AcpError> {
    let inner = runtime.inner().clone();
    *inner.load_gate() = Some(model::SessionLoadGate {
        active: true,
        session_id: payload["sessionId"].as_str().unwrap_or_default().to_owned(),
        last_activity_at: None,
        idle_gap: SESSION_LOAD_REPLAY_IDLE_GAP,
        initialize_result: initialize_result.clone(),
        candidate_config_options: None,
    });
    // Cleared however the load ends, a dropped caller too, as upstream's `Effect.ensuring` does:
    // a gate left active would hold back the session's updates as replay for good.
    let _gate = ClearGate(&inner);
    runtime.cancel_late_load();
    load(runtime, payload).await
}

struct ClearGate<'a>(&'a super::Inner);

impl Drop for ClearGate<'_> {
    fn drop(&mut self) {
        *self.0.load_gate() = None;
    }
}

async fn load(runtime: &AcpRuntime, payload: Value) -> Result<Value, AcpError> {
    let inner = runtime.inner().clone();
    let request = {
        let inner = inner.clone();
        let payload = payload.clone();
        tokio::spawn(async move {
            match tokio::time::timeout(
                SESSION_LOAD_TIMEOUT,
                inner.call("session/load", payload, None),
            )
            .await
            {
                Ok(outcome) => outcome.map(Some),
                Err(_) => Ok(None),
            }
        })
    };
    let readiness = inner.options.session_load_replay_idle_readiness;
    let mut request = request;
    let loaded = tokio::time::timeout(SESSION_LOAD_TIMEOUT, async {
        if readiness {
            tokio::select! {
                answer = &mut request => (flatten(answer), false),
                synthetic = model::wait_for_session_load_replay_idle(&inner.load_gate) => {
                    (Ok(Some(synthetic)), true)
                }
            }
        } else {
            (flatten((&mut request).await), false)
        }
    })
    .await;
    let timed_out = || {
        AcpError::call(
            "session/load",
            "session/load timed out waiting for RPC response or replay idle gap",
        )
    };
    let (response, provisional) = match loaded {
        Ok((Ok(Some(response)), provisional)) => (response, provisional),
        Ok((Ok(None), _)) | Err(_) => {
            request.abort();
            return Err(timed_out());
        }
        Ok((Err(error), _)) => {
            request.abort();
            return Err(error);
        }
    };
    if !provisional {
        request.abort();
    }
    let candidate = inner
        .load_gate()
        .as_ref()
        .and_then(|gate| gate.candidate_config_options.clone());
    let mut state = inner.lock();
    let response = match candidate {
        Some(candidate) if response["configOptions"].is_null() => {
            let mut response = response;
            response["configOptions"] = Value::Array(candidate);
            response
        }
        _ => response,
    };
    if provisional {
        // Counted apart from the pending entry, which an earlier load's follower may have
        // taken its answer from: that answer must not pass for this load's.
        state.late_loads += 1;
        let generation = state.late_loads;
        state.late_load = Some(LateLoad {
            payload,
            provisional: response.clone(),
            response: Some(request),
            generation,
        });
    }
    Ok(response)
}

fn flatten(
    joined: Result<Result<Option<Value>, AcpError>, tokio::task::JoinError>,
) -> Result<Option<Value>, AcpError> {
    joined.unwrap_or_else(|_| Err(AcpError::transport("session/load was interrupted")))
}
