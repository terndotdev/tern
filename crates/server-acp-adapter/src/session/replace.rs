//! A new agent for the session (`startReplacementAcpRuntime`, `commitReplacementSession`) and
//! the thread operations that need another session: a new native thread (`ensureThread`'s
//! `forceNewNativeThread`), `rollbackThread` and `forkThread`.

use serde_json::{Map, Value, json};
use tern_server_acp_core::errors::{self, Failure};
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::{AcpRuntime, StartResult};
use tern_server_provider::{AdapterError, ids};

use super::follow::with_usage_limit;
use super::state::{Candidate, Snapshot, State};
use super::turn::{native_session_id, use_provider_thread_identity};
use super::{Session, now};
use crate::schema;

/// `makeProviderThread`.
pub(crate) struct NewThread<'a> {
    pub app_thread_id: &'a str,
    pub session_id: &'a str,
    pub item_identity_version: Option<u8>,
    pub owner_node_id: Value,
    pub forked_from: Value,
    pub context_usage: Value,
}

impl Session {
    /// `makeProviderThread`.
    pub(crate) fn new_provider_thread(&self, thread: NewThread<'_>) -> Map<String, Value> {
        let now = now();
        schema::object(json!({
            "id": ids::provider_thread_of(self.driver, Some(&self.instance_id), thread.session_id),
            "driver": self.driver,
            "providerInstanceId": self.instance_id,
            "providerSessionId": self.provider_session_id,
            "appThreadId": thread.app_thread_id,
            "ownerNodeId": thread.owner_node_id,
            "nativeThreadRef": {
                "driver": self.driver,
                "nativeId": thread.session_id,
                "strength": "strong",
            },
            "nativeConversationHeadRef": null,
            "status": "idle",
            "firstRunOrdinal": null,
            "lastRunOrdinal": null,
            "handoffIds": [],
            "forkedFrom": thread.forked_from,
            "contextUsage": thread.context_usage,
            "nativeMetadata": thread
                .item_identity_version
                .map(|version| json!({ "itemIdentityVersion": version }))
                .unwrap_or(Value::Null),
            "createdAt": now,
            "updatedAt": now,
        }))
    }

    /// `startReplacementAcpRuntime`: a new agent with a new session. The running agent keeps
    /// its callbacks until the new one has started; the new one's session updates wait until
    /// then, and if it fails or ends first the session keeps the running agent.
    pub(crate) async fn start_replacement_runtime(
        &self,
        thread_id: &str,
    ) -> Result<StartResult, Failure> {
        let generation = {
            let mut state = self.lock();
            if state.closed {
                return Err(AcpError::transport("The ACP session is closed").into());
            }
            let generation = state.allocate_generation();
            state.candidate = Some(Candidate {
                generation,
                staged: Vec::new(),
                terminated: None,
            });
            generation
        };
        let mut guard = CandidateGuard {
            session: self,
            generation,
            runtime: None,
        };
        let models = self.listed_models();
        let runtime = self.make_runtime(generation, None, thread_id).await?;
        guard.runtime = Some(runtime.clone());
        let started = self.start_tapped(&runtime, None).await?;
        let previous = {
            let mut state = self.lock();
            let candidate = state
                .candidate
                .take()
                .filter(|candidate| candidate.generation == generation);
            let Some(candidate) = candidate else {
                return Err(AcpError::transport("The replacement ACP runtime was dropped").into());
            };
            if let Some(error) = candidate.terminated {
                return Err(error.into());
            }
            guard.runtime = None;
            let previous = state.runtime.replace(runtime);
            state.turn_to_generation(generation);
            self.commit_replacement_session(&mut state, &started);
            self.note_agent_start(&mut state, models);
            for notification in &candidate.staged {
                self.project_session_update(&mut state, notification);
            }
            self.cancel_pending_runtime_requests(&mut state);
            previous
        };
        if let Some(previous) = previous {
            previous.close().await;
        }
        Ok(started)
    }

    /// `commitReplacementSession`: the session state of the new agent's session. Released tools
    /// and continuations come with the flavor hooks that keep them.
    fn commit_replacement_session(&self, state: &mut State, started: &StartResult) {
        state.runtime_restart_required = false;
        self.report_startup_phase(state, None);
        state.active_session_id = Some(started.session_id.clone());
        state.active_setup = Some(started.clone());
        state.active_selection = None;
        state.active_interaction_mode = None;
        state.prompt_instruction_states.clear();
        state.prompt_runtime_instructions.clear();
        state.delivered_app_context.clear();
        state.compaction_markers.clear();
        state.completed_compaction_ids.clear();
        state.snapshot = Snapshot::default();
        // The released commands died with the replaced agent.
        self.fail_released_tools(state);
        state.outliving_tools.clear();
        // The replaced agent's wakes and the offer made for them are stale.
        self.reset_wakes(state);
        // The carried-over subagents belonged to the replaced agent.
        if state.carryover.take().is_some() {
            self.stop_all_transcript_followers(state);
        }
    }

    /// `ensureThread`'s `forceNewNativeThread`: a new agent and session for the thread.
    pub(crate) async fn replace_native_thread(&self, thread_id: &str) -> Result<(), Failure> {
        let previous_version = {
            let mut state = self.lock();
            // The generic flavor reports no background work.
            if state.active_turn.is_some() {
                return Err(errors::protocol(
                    self.driver,
                    "Cannot replace ACP session while a turn or background work is active",
                )
                .into());
            }
            state.item_identity_version.replace(2)
        };
        if let Err(error) = self.start_replacement_runtime(thread_id).await {
            self.lock().item_identity_version = previous_version;
            return Err(error);
        }
        Ok(())
    }

    /// `rollbackThread`: the agent cannot drop turns, so the thread goes on in a new session.
    pub(crate) async fn rollback_thread(&self, input: Value) -> Result<Value, AdapterError> {
        let provider_thread = &input["providerThread"];
        let _permit = self.transition.lock().await;
        self.rollback_unlocked(provider_thread)
            .await
            .map_err(|cause| {
                errors::rollback_thread(
                    self.driver,
                    provider_thread["id"].as_str().unwrap_or_default(),
                    &cause,
                )
                .into_adapter_error()
            })
    }

    async fn rollback_unlocked(&self, provider_thread: &Value) -> Result<Value, Failure> {
        {
            let mut state = self.lock();
            if let Some(turn) = &state.active_turn {
                return Err(errors::protocol(
                    self.driver,
                    format!(
                        "Cannot roll back ACP provider thread {} while turn {} is active",
                        provider_thread["id"].as_str().unwrap_or_default(),
                        turn.provider_turn_id
                    ),
                )
                .into());
            }
            state.item_identity_version = Some(2);
        }
        let thread_id = provider_thread["appThreadId"].as_str().unwrap_or_default();
        let replacement = match self.start_replacement_runtime(thread_id).await {
            Ok(replacement) => replacement,
            Err(_) => self.start_replacement_runtime(thread_id).await?,
        };
        let mut thread = provider_thread.as_object().cloned().unwrap_or_default();
        let mut metadata = provider_thread["nativeMetadata"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        metadata.insert("itemIdentityVersion".into(), json!(2));
        thread.insert(
            "nativeThreadRef".into(),
            json!({ "driver": self.driver, "nativeId": replacement.session_id, "strength": "strong" }),
        );
        thread.insert("nativeConversationHeadRef".into(), Value::Null);
        thread.insert("nativeMetadata".into(), Value::Object(metadata));
        thread.insert("status".into(), json!("idle"));
        thread.insert("updatedAt".into(), json!(now()));
        Ok(json!({
            "providerThread": schema::ordered(&thread, schema::PROVIDER_THREAD),
            "messages": [],
            "runtimeRequests": [],
        }))
    }

    /// `forkThread`: `session/fork` on the running agent.
    pub(crate) async fn fork_thread(&self, input: Value) -> Result<Value, AdapterError> {
        let _permit = self.transition.lock().await;
        self.fork_unlocked(&input).await.map_err(|cause| {
            let error = errors::fork_thread(
                self.driver,
                input["sourceProviderThread"]["id"]
                    .as_str()
                    .unwrap_or_default(),
                &cause,
            )
            .into_adapter_error();
            with_usage_limit(&*self.flavor, &cause, error)
        })
    }

    async fn fork_unlocked(&self, input: &Value) -> Result<Value, Failure> {
        let source = &input["sourceProviderThread"];
        use_provider_thread_identity(&mut self.lock(), source);
        let restarted = self.restart_runtime_if_required().await;
        self.report_startup_phase(&mut self.lock(), None);
        restarted?;
        if self.lock().provider_session["capabilities"]["threads"]["canForkThread"] != true {
            return Err(
                errors::protocol(self.driver, "ACP driver did not negotiate session/fork").into(),
            );
        }
        if !forks_session_head(input) {
            return Err(errors::protocol(
                self.driver,
                "ACP session/fork can only fork the current session head",
            )
            .into());
        }
        let source_session_id = native_session_id(self.driver, source)?;
        let target_thread_id = input["targetThreadId"].as_str().unwrap_or_default();
        let activation = self.mcp_context(target_thread_id).activation();
        let runtime: AcpRuntime = self.runtime()?;
        let forked = runtime
            .fork_session(&source_session_id, Some(&activation), None)
            .await?;
        let mut forked_from = Map::new();
        forked_from.insert("providerThreadId".into(), source["id"].clone());
        if let Some(turn) = input.get("providerTurnId").filter(|turn| !turn.is_null()) {
            forked_from.insert("providerTurnId".into(), turn.clone());
        }
        let mut state = self.lock();
        // The cached snapshot stays as it is when the fork becomes the active session: this
        // matches upstream on purpose (`forkThread` keeps `snapshot`), revisit after the 18k
        // switch.
        state.active_session_id = Some(forked.session_id.clone());
        state.active_setup = Some(forked.clone());
        state.active_selection = None;
        state.active_interaction_mode = None;
        state.item_identity_version = Some(2);
        let thread = self.new_provider_thread(NewThread {
            app_thread_id: target_thread_id,
            session_id: &forked.session_id,
            item_identity_version: Some(2),
            owner_node_id: input.get("ownerNodeId").cloned().unwrap_or(Value::Null),
            forked_from: Value::Object(forked_from),
            context_usage: Value::Null,
        });
        state
            .provider_thread_by_session
            .insert(forked.session_id, thread.clone());
        Ok(Value::Object(schema::ordered(
            &thread,
            schema::PROVIDER_THREAD,
        )))
    }
}

/// `forkFromTurnMetaFor` for the generic flavor, which cannot fork from an earlier turn: a fork
/// is only possible from the session head, that is without a turn or from the latest one.
fn forks_session_head(input: &Value) -> bool {
    let Some(turn_id) = input["providerTurnId"].as_str() else {
        return true;
    };
    let source_id = &input["sourceProviderThread"]["id"];
    let turns: Vec<&Value> = input["sourceProviderTurns"]
        .as_array()
        .map(|turns| {
            turns
                .iter()
                .filter(|turn| &turn["providerThreadId"] == source_id)
                .collect()
        })
        .unwrap_or_default();
    let ordinal = |turn: &Value| turn["ordinal"].as_f64().unwrap_or(f64::NAN);
    let Some(target) = turns.iter().find(|turn| turn["id"] == turn_id) else {
        return false;
    };
    let target = ordinal(target);
    turns.iter().all(|turn| ordinal(turn) <= target)
}

/// Ends a replacement that did not commit: its runtime stops and its callbacks are ignored.
struct CandidateGuard<'a> {
    session: &'a Session,
    generation: u64,
    runtime: Option<AcpRuntime>,
}

impl Drop for CandidateGuard<'_> {
    fn drop(&mut self) {
        {
            let mut state = self.session.lock();
            if state
                .candidate
                .as_ref()
                .is_some_and(|candidate| candidate.generation == self.generation)
            {
                state.candidate = None;
            }
        }
        if let Some(runtime) = self.runtime.take() {
            tokio::spawn(async move { runtime.close().await });
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::forks_session_head;

    fn fork(turn: Option<&str>) -> serde_json::Value {
        json!({
            "sourceProviderThread": { "id": "pt-1" },
            "providerTurnId": turn,
            "sourceProviderTurns": [
                { "id": "turn-1", "providerThreadId": "pt-1", "ordinal": 1 },
                { "id": "turn-2", "providerThreadId": "pt-1", "ordinal": 2 },
                { "id": "turn-9", "providerThreadId": "pt-other", "ordinal": 9 },
            ],
        })
    }

    #[test]
    fn a_generic_fork_is_only_from_the_session_head() {
        assert!(forks_session_head(&fork(None)));
        assert!(forks_session_head(&fork(Some("turn-2"))));
        assert!(!forks_session_head(&fork(Some("turn-1"))));
        assert!(!forks_session_head(&fork(Some("turn-unknown"))));
    }
}
