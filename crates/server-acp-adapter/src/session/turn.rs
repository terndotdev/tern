//! A turn: `startTurn` sets the session up for it and opens the turn; the prompt is built in
//! [`super::prompt`] and followed in [`super::follow`].

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use std::time::Duration;
use tern_server_acp_core::errors::{self, Failure};
use tern_server_provider::AdapterError;
use tern_server_provider::error::RunningTurn;
use tern_server_provider::event::ProviderEvent;
use tokio::sync::watch;

use super::finalize::{is_compaction_message, provider_turn_payload};
use super::follow::{AppContextOffer, PromptRun, with_usage_limit};
use super::prompt::PromptParts;
use super::state::{ActiveTurn, State};
use super::text::remember_snapshot_message;
use super::{NativeIds, Session, now};
use crate::schema::object;

/// `ACP_LOADED_COMMANDS_WAIT`: agents may advertise a loaded session's commands shortly after
/// answering `session/load`.
const LOADED_COMMANDS_WAIT: Duration = Duration::from_secs(2);

/// `modelSelectionsEqual`: the same instance, model and options, in any order.
fn model_selections_equal(left: &Value, right: &Value) -> bool {
    let options = |selection: &Value| {
        let mut options: Vec<(String, String)> = selection["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|option| {
                let value = match &option["value"] {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                (option["id"].as_str().unwrap_or_default().to_owned(), value)
            })
            .collect();
        options.sort();
        options
    };
    left["instanceId"] == right["instanceId"]
        && left["model"] == right["model"]
        && options(left) == options(right)
}

/// `nativeThreadId`: the ACP session a provider thread names.
pub(crate) fn native_session_id(driver: &str, provider_thread: &Value) -> Result<String, Failure> {
    match provider_thread["nativeThreadRef"]["nativeId"].as_str() {
        Some(id) if !id.trim().is_empty() => Ok(id.to_owned()),
        _ => Err(errors::protocol(
            driver,
            format!(
                "Provider thread {} is missing its ACP session id",
                provider_thread["id"].as_str().unwrap_or_default()
            ),
        )
        .into()),
    }
}

/// `useProviderThreadIdentity`.
pub(crate) fn use_provider_thread_identity(state: &mut State, provider_thread: &Value) {
    state.item_identity_version = provider_thread["nativeMetadata"]["itemIdentityVersion"]
        .as_u64()
        .and_then(|version| u8::try_from(version).ok());
}

impl Session {
    /// `startTurn`: under the transition permit.
    pub(crate) async fn start_turn(&self, input: Value) -> Result<Value, AdapterError> {
        let _permit = self.transition.lock().await;
        match self.start_turn_unlocked(&input).await {
            Ok(()) => Ok(Value::Null),
            Err(cause) => {
                let error = errors::turn_start(
                    self.driver,
                    input["threadId"].as_str().unwrap_or_default(),
                    input["providerThread"]["id"].as_str().unwrap_or_default(),
                    input["runId"].as_str().unwrap_or_default(),
                    &cause,
                )
                .into_turn_start_error();
                Err(with_usage_limit(&*self.flavor, &cause, error))
            }
        }
    }

    async fn start_turn_unlocked(&self, input: &Value) -> Result<(), Failure> {
        let provider_thread = &input["providerThread"];
        {
            let mut state = self.lock();
            if let Some(existing) = &state.active_turn {
                return Err(errors::previous_turn_active(
                    self.driver,
                    format!(
                        "ACP provider turn {} is still active",
                        existing.provider_turn_id
                    ),
                    &RunningTurn::started_with(&existing.provider_turn_id, &existing.input),
                )
                .into());
            }
            use_provider_thread_identity(&mut state, provider_thread);
            state.latest_runtime_policy = input["runtimePolicy"].clone();
        }
        let session_id = native_session_id(self.driver, provider_thread)?;
        let restarted = self.restart_runtime_if_required().await?;
        self.set_up_session(
            &session_id,
            &input["modelSelection"],
            &input["runtimePolicy"],
            restarted,
        )
        .await?;
        if is_compaction_message(&input["message"]) && !self.advertises_compact(&session_id).await {
            return Err(errors::compaction_unsupported(
                self.driver,
                provider_thread["id"].as_str().unwrap_or_default(),
            )
            .into());
        }
        let wakes = self.begin_turn_wakes(&mut self.lock(), input);
        // A continuation run consumes the wakes the agent sent instead of prompting it.
        let parts = if wakes.continuation {
            PromptParts::none()
        } else {
            self.resolve_prompt_parts(input, &session_id).await?
        };
        let runtime = self.runtime()?;
        // The ends its carried-over subagents recorded show as the turn opens, and a
        // continuation run replays what may end any of them: what they read is read off the
        // lock first.
        let reads = self.read_turn_start(&session_id, wakes.continuation).await;
        let (sequence, generation) = self.open_turn(input, &session_id, &parts);
        if wakes.continuation {
            self.drain_wakes(&mut self.lock(), wakes);
            return Ok(());
        }
        drop(reads);
        let Some(session) = self.arc() else {
            return Ok(());
        };
        let run = {
            let mut state = self.lock();
            let Some(turn) = state.active_turn.as_mut() else {
                return Ok(());
            };
            let app_context = (!parts.app_context.is_empty()).then(|| {
                turn.app_context_sequence += 1;
                AppContextOffer {
                    entries: parts.app_context.clone(),
                    offered: turn.app_context_offered.clone(),
                    before: None,
                    compaction_marker: parts.compaction_marker,
                    sequence: turn.app_context_sequence,
                }
            });
            PromptRun {
                prompt: parts.prompt.clone(),
                parts: Some(parts),
                app_context,
                dispatched: None,
                release: turn.release.subscribe(),
            }
        };
        tokio::spawn(async move {
            session
                .follow_prompt(runtime, sequence, generation, run)
                .await;
        });
        Ok(())
    }

    /// Readies the agent's session `session_id` for a turn on `selection` and `policy`: loads it
    /// when the agent was `restarted` or has another one, and configures what changed.
    pub(super) async fn set_up_session(
        &self,
        session_id: &str,
        selection: &Value,
        policy: &Value,
        restarted: bool,
    ) -> Result<(), Failure> {
        let needs_activation =
            restarted || self.lock().active_session_id.as_deref() != Some(session_id);
        if needs_activation {
            let activated = self.activate_session(session_id).await?;
            {
                let mut state = self.lock();
                state.active_session_id = Some(activated.session_id.clone());
                state.loading_session_id = None;
                state.active_setup = Some(activated.clone());
            }
            let runtime = self.runtime()?;
            self.configure_session(&runtime, &activated, selection, policy)
                .await?;
            let mut state = self.lock();
            state.active_selection = Some(selection.clone());
            state.active_interaction_mode = policy["interactionMode"].as_str().map(str::to_owned);
        } else {
            let setup = {
                let state = self.lock();
                let unchanged = state
                    .active_selection
                    .as_ref()
                    .is_some_and(|configured| model_selections_equal(configured, selection))
                    && state.active_interaction_mode.as_deref()
                        == policy["interactionMode"].as_str()
                    && state.configured_runtime_mode.as_deref() == policy["runtimeMode"].as_str();
                if unchanged {
                    None
                } else {
                    Some(state.active_setup.clone().ok_or_else(|| {
                        Failure::from(errors::protocol(
                            self.driver,
                            format!("ACP session {session_id} has no active setup metadata"),
                        ))
                    })?)
                }
            };
            if let Some(setup) = setup {
                let runtime = self.runtime()?;
                self.configure_session(&runtime, &setup, selection, policy)
                    .await?;
                let mut state = self.lock();
                state.active_selection = Some(selection.clone());
                state.active_interaction_mode =
                    policy["interactionMode"].as_str().map(str::to_owned);
            }
        }
        // The agent may have dropped the model since the session was configured with it.
        self.validate_model_selection(selection)
    }

    /// Whether the session advertised `/compact` within [`LOADED_COMMANDS_WAIT`].
    async fn advertises_compact(&self, session_id: &str) -> bool {
        let mut commands = self.lock().advertised_commands.subscribe();
        let advertised = tokio::time::timeout(
            LOADED_COMMANDS_WAIT,
            commands.wait_for(|names| names.contains_key(session_id)),
        )
        .await;
        match advertised {
            Ok(Ok(names)) => names
                .get(session_id)
                .is_some_and(|names| names.contains("compact")),
            _ => false,
        }
    }

    /// The turn becomes active and shows as running; returns its prompt's sequence and the
    /// runtime generation that answers it.
    fn open_turn(&self, input: &Value, session_id: &str, parts: &PromptParts) -> (u64, u64) {
        let started_at = now();
        let mut state = self.lock();
        let native_turn_id = format!(
            "{session_id}:turn:{}",
            input["providerTurnOrdinal"].as_i64().unwrap_or(0)
        );
        let provider_turn_id = NativeIds::of(self, &state).provider_turn(&native_turn_id);
        let provider_thread = &input["providerThread"];
        let initial_metadata = match state.native_metadata_by_session.get(session_id) {
            None => provider_thread
                .get("nativeMetadata")
                .cloned()
                .unwrap_or(Value::Null),
            Some(remembered) => {
                let mut merged = provider_thread["nativeMetadata"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                merged.extend(remembered.clone());
                Value::Object(merged)
            }
        };
        if let Value::Object(metadata) = &initial_metadata {
            state
                .native_metadata_by_session
                .insert(session_id.to_owned(), metadata.clone());
        }
        let context_usage = state
            .context_usage_by_session
            .get(session_id)
            .cloned()
            .or_else(|| {
                provider_thread
                    .get("contextUsage")
                    .filter(|usage| !usage.is_null())
                    .cloned()
            })
            .unwrap_or(Value::Null);
        let protocol_v2 = state
            .active_setup
            .as_ref()
            .is_some_and(|setup| setup.initialize_result["protocolVersion"] == 2);
        // The first prompt offers the app context it carries, once a compaction since did not
        // drop it.
        let app_context_offered = (!parts.app_context.is_empty()
            && state.compaction_markers.get(session_id).copied() == parts.compaction_marker)
            .then(|| {
                let mut offered = state
                    .delivered_app_context
                    .get(session_id)
                    .cloned()
                    .unwrap_or_default();
                offered.extend(parts.app_context.iter().cloned());
                offered
            });
        let turn = ActiveTurn {
            input: input.clone(),
            provider_turn_id,
            native_thread_id: session_id.to_owned(),
            native_turn_id,
            started_at: started_at.clone(),
            item_ordinals: HashMap::new(),
            user: Default::default(),
            assistant: Default::default(),
            reasoning: Default::default(),
            closing_assistant_segments: Vec::new(),
            context_usage: context_usage.clone(),
            native_metadata: initial_metadata.clone(),
            tools: Default::default(),
            tool_updates_skipped: HashMap::new(),
            tool_started_at: HashMap::new(),
            stopped_tool_call_ids: Default::default(),
            plans: HashMap::new(),
            interrupted: false,
            finalized: false,
            finalized_status: None,
            prompt_settled: false,
            prompt_sequence: 1,
            outgoing_prompt: protocol_v2.then(|| Value::Array(parts.prompt.clone())),
            consumed_prompt_message_id: None,
            app_context_committed_sequence: HashMap::new(),
            completed: watch::channel(false).0,
            subagents: Default::default(),
            prompt_settled_status: None,
            background_finalize_generation: 0,
            reply_open: false,
            last_progress_at: tokio::time::Instant::now(),
            unawaited_tool_call_ids: HashSet::new(),
            prompt_wire_settled: false,
            prompt_usage: None,
            app_context_offered,
            app_context_sequence: 0,
            release: watch::channel(false).0,
            outcome_resumed: false,
            watchdog_epoch: 0,
            provider_retry: None,
        };
        self.emit(ProviderEvent::ProviderTurnUpdated {
            driver: self.driver.into(),
            thread_id: Some(turn.thread_id().to_owned()),
            provider_turn: provider_turn_payload(self.driver, &turn, "running", None, false),
            retained_runtime_request_ids: None,
        });
        let mut thread = provider_thread.as_object().cloned().unwrap_or_default();
        thread.insert("providerSessionId".into(), json!(self.provider_session_id));
        thread.insert("status".into(), json!("active"));
        thread.insert("contextUsage".into(), context_usage);
        thread.insert("nativeMetadata".into(), initial_metadata);
        if thread.get("goal").is_some_and(|goal| !goal.is_null()) {
            thread.insert("goal".into(), Value::Null);
        }
        thread.insert("updatedAt".into(), json!(started_at));
        state
            .provider_thread_by_session
            .insert(session_id.to_owned(), thread.clone());
        self.emit_provider_thread(&thread, false);
        let message = &input["message"];
        let mut snapshot = Map::new();
        snapshot.insert("createdBy".into(), message["createdBy"].clone());
        snapshot.insert("creationSource".into(), message["creationSource"].clone());
        for key in ["scheduledTaskId", "senderThreadId"] {
            if let Some(value) = message.get(key) {
                snapshot.insert(key.into(), value.clone());
            }
        }
        snapshot.extend(object(json!({
            "id": message["messageId"],
            "threadId": input["threadId"],
            "runId": input["runId"],
            "nodeId": input["rootNodeId"],
            "role": "user",
            "text": message["text"],
            "attachments": message["attachments"],
            "streaming": false,
            "createdAt": started_at,
            "updatedAt": started_at,
        })));
        remember_snapshot_message(&mut state, snapshot);
        state.active_turn = Some(turn);
        // The carryover's subagents are this turn's again, and ends recorded between turns show.
        let carried = self.take_carryover(&mut state, session_id);
        self.project_deferred_carryover_terminals(&mut state, &carried);
        // Requests the agent sent between turns waited for this one.
        self.attach_turn(&mut state);
        (1, state.generation)
    }
}
