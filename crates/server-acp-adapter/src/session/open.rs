//! Starting the agent (`spawnAcpRuntime`, `startAcpRuntime`), opening the session
//! (`openSession`'s body), loading another session into it (`activateSession`), and what the
//! provider session reports of the runtime (`reportStartupPhase`, `reportRuntimeGone`,
//! `refreshModelSwitchCapability`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tern_server_acp_core::capabilities::{
    can_switch_model_in_session, negotiated_capabilities, read_capabilities,
};
use tern_server_acp_core::errors::{self, Failure};
use tern_server_acp_core::model::{AcpParsedSessionEvent, AcpUnreadToolCalls};
use tern_server_acp_core::policy::AcpClientPolicyGrants;
use tern_server_acp_core::rpc::{AcpError, Spawn};
use tern_server_acp_core::runtime::{AcpRuntime, Options, RuntimeEvent, StartResult};
use tokio::sync::{mpsc, watch};

use super::handler::Handler;
use super::state::{Snapshot, State};
use super::{Negotiated, Session, now};
use crate::mcp::McpContext;
use crate::schema;

/// A session's state before its agent starts.
pub(crate) fn initial_state(input: &Value) -> State {
    let item_identity_version = match input.get("initialProviderItemIdentityVersion") {
        Some(version) if version == 2 => Some(2),
        Some(_) => None,
        None if input.get("initialNativeThreadId").is_none() => Some(2),
        None => None,
    };
    State {
        item_identity_version,
        runtime: None,
        generation: 0,
        generations: 0,
        candidate: None,
        runtime_restart_required: false,
        models_at_start: Vec::new(),
        had_turn: false,
        refused_models: HashMap::new(),
        provider_session: Map::new(),
        active_turn: None,
        active_session_id: None,
        loading_session_id: None,
        active_setup: None,
        initial_activation_failure: None,
        latest_runtime_policy: input["runtimePolicy"].clone(),
        provider_thread_by_session: HashMap::new(),
        plans_by_session: HashMap::new(),
        context_usage_by_session: HashMap::new(),
        native_metadata_by_session: HashMap::new(),
        active_selection: None,
        active_interaction_mode: None,
        configured_modes: Vec::new(),
        configured_runtime_mode: None,
        prompt_instruction_states: HashMap::new(),
        prompt_runtime_instructions: HashMap::new(),
        compaction_markers: HashMap::new(),
        next_marker: 0,
        completed_compaction_ids: Default::default(),
        delivered_app_context: HashMap::new(),
        advertised_commands: watch::channel(HashMap::new()).0,
        pending_requests: HashMap::new(),
        acknowledgements: HashMap::new(),
        next_elicitation_ordinal: 0,
        snapshot: Snapshot::default(),
        agent_terminals: HashMap::new(),
        embedded_terminals: HashMap::new(),
        tool_call_ids_by_agent_terminal: HashMap::new(),
        unread_tool_calls: AcpUnreadToolCalls::new(),
        policy_grants: AcpClientPolicyGrants::new(),
        native_build_configuration: HashMap::new(),
        open_configured: false,
        pending_late_setup: None,
        next_serial: 0,
        closed: false,
        subagents: Default::default(),
        carryover: None,
        trailing_transcript_drains: HashSet::new(),
        final_transcripts: HashMap::new(),
        tool_call_files: HashMap::new(),
        executed_model: None,
        detached_tools: Default::default(),
        outliving_tools: HashSet::new(),
        wakes: Default::default(),
        open_agent_requests: HashSet::new(),
        #[cfg(test)]
        test_pipes: Vec::new(),
    }
}

impl Session {
    /// The runtime now, or the error a call on a stopped one gets.
    pub(crate) fn runtime(&self) -> Result<AcpRuntime, Failure> {
        self.lock()
            .runtime
            .clone()
            .ok_or_else(|| AcpError::transport("The ACP runtime is not running").into())
    }

    /// `readMcpContext`.
    pub(crate) fn mcp_context(&self, thread_id: &str) -> McpContext {
        McpContext::of(
            self.host.mcp.read(thread_id).as_ref(),
            &self.host.invocation,
            self.flavor.mcp_over_http(),
            self.flavor.defer_mcp_tools(),
        )
    }

    /// `readCapabilities`: the flavor's, with whether the agent runs `/goal` itself.
    pub(crate) fn read_capabilities(&self) -> Value {
        read_capabilities(self.flavor.as_ref())
    }

    /// `makeRuntimeInput` for the generic flavor.
    fn runtime_options(&self, context: &McpContext, resume: Option<&str>) -> Options {
        let mut env = self.instance.env.clone();
        if let Some(process) = &context.process_environment {
            env.extend(process.clone());
        }
        let cwd = self.cwd();
        let policy = &self.input["runtimePolicy"];
        Options {
            spawn: Spawn {
                command: self.instance.command.display().to_string(),
                args: self.instance.args.clone(),
                cwd: Some(cwd.clone().into()),
                env: Some(env),
            },
            cwd,
            resume_session_id: resume.map(str::to_owned),
            interrupt_prompt_on_cancel: Some(false),
            client_capabilities: json!({
                "fs": { "readTextFile": self.flavor.reads_text_files(), "writeTextFile": false },
                "terminal": false,
                "elicitation": { "form": {} },
            }),
            client_info: json!({ "name": "tern", "title": "tern", "version": "0.0.0" }),
            auth_method_id: self.instance.auth_method_id.clone(),
            mcp_servers: context.servers.clone(),
            acp_mcp_servers: context.acp_servers.clone(),
            http_mcp_servers: context.http_servers.clone(),
            extra_roots: policy["workspace"]["extraRoots"]
                .as_array()
                .map(|roots| {
                    roots
                        .iter()
                        .filter_map(|root| root.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            custom_models: self.instance.custom_models.clone(),
            ..Options::default()
        }
    }

    /// `spawnAcpRuntime`: a new agent process, the old one stopped, with the handlers of the
    /// current generation. Replacing a runtime advances the generation: upstream closes the old
    /// runtime's scope, which stops its callbacks, but a closed runtime here may still be
    /// finishing one, and it must not reach the new runtime's state.
    pub(crate) async fn spawn_runtime(&self, resume: Option<&str>) -> Result<AcpRuntime, Failure> {
        let previous = {
            let mut state = self.lock();
            let previous = state.runtime.take();
            if previous.is_some() {
                let generation = state.allocate_generation();
                state.turn_to_generation(generation);
            }
            previous
        };
        if let Some(previous) = previous {
            previous.close().await;
        }
        // Read before the agent starts: a list that changes while it does is news to it.
        let models = self.listed_models();
        let generation = self.lock().generation;
        let runtime = self
            .make_runtime(generation, resume, self.thread_id())
            .await?;
        {
            let mut state = self.lock();
            if !state.closed {
                self.note_agent_start(&mut state, models);
                state.runtime = Some(runtime.clone());
                return Ok(runtime);
            }
        }
        // The session closed while the agent started, so nothing else would stop it.
        runtime.close().await;
        Err(AcpError::transport("The ACP session is closed").into())
    }

    /// `flavor.makeRuntime` with the handlers of `generation`, its events followed.
    pub(crate) async fn make_runtime(
        &self,
        generation: u64,
        resume: Option<&str>,
        thread_id: &str,
    ) -> Result<AcpRuntime, Failure> {
        let context = self.mcp_context(thread_id);
        let options = self.runtime_options(&context, resume);
        let made = self.flavor.make_runtime(options).await?;
        let options = made.options;
        let handler = Arc::new(Handler {
            session: self.me.clone(),
            generation,
            updates: made.updates,
            update_permit: Arc::default(),
        });
        #[cfg(test)]
        let pipes = {
            let mut state = self.lock();
            (!state.test_pipes.is_empty()).then(|| state.test_pipes.remove(0))
        };
        #[cfg(not(test))]
        let pipes: Option<(tokio::io::DuplexStream, tokio::io::DuplexStream)> = None;
        let (runtime, events) = match pipes {
            Some((reader, writer)) => AcpRuntime::connect(options, handler, None, reader, writer),
            None => AcpRuntime::spawn(options, handler)?,
        };
        self.follow_runtime_events(events, generation, runtime.clone());
        Ok(runtime)
    }

    /// The runtime's events: barriers are acknowledged, a config change may open the model
    /// switch, and a late `session/load` answer replaces the provisional setup. The task ends
    /// once the runtime closes: it holds the runtime, which holds the events' sender, so the
    /// channel alone would never end.
    fn follow_runtime_events(
        &self,
        mut events: mpsc::UnboundedReceiver<RuntimeEvent>,
        generation: u64,
        runtime: AcpRuntime,
    ) {
        let me = self.me.clone();
        let mut closed = runtime.closed();
        tokio::spawn(async move {
            loop {
                let event = tokio::select! {
                    biased;
                    event = events.recv() => event,
                    _ = closed.wait_for(|closed| *closed) => None,
                };
                let Some(event) = event else { break };
                if let RuntimeEvent::Barrier(acknowledge) = event {
                    let _ = acknowledge.send(());
                    continue;
                }
                let Some(session) = me.upgrade() else { return };
                if session.lock().generation == generation {
                    session.flavor.on_session_event(&event, &session.cwd());
                }
                match event {
                    RuntimeEvent::Parsed(AcpParsedSessionEvent::ConfigOptionsUpdated {
                        ..
                    }) => {
                        let mut state = session.lock();
                        if state.generation == generation {
                            session.refresh_model_switch_capability(&mut state, &runtime);
                        }
                    }
                    RuntimeEvent::SessionSetupAdopted(result) => {
                        let mut state = session.lock();
                        if state.generation != generation {
                            continue;
                        }
                        if state.open_configured {
                            session.adopt_late_session_setup(&mut state, &runtime, result);
                        } else {
                            state.pending_late_setup = Some(result);
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    /// `adoptLateSessionSetup`.
    pub(crate) fn adopt_late_session_setup(
        &self,
        state: &mut State,
        runtime: &AcpRuntime,
        result: StartResult,
    ) {
        if state
            .active_setup
            .as_ref()
            .is_none_or(|current| current.session_id != result.session_id)
        {
            return;
        }
        state.active_setup = Some(result);
        state.active_selection = None;
        state.active_interaction_mode = None;
        self.refresh_model_switch_capability(state, runtime);
    }

    /// `runtime.start()` through the flavor's `start` wrapper: it hears the start, and a start
    /// that failed.
    pub(crate) async fn start_tapped(
        &self,
        runtime: &AcpRuntime,
        resume: Option<&str>,
    ) -> Result<StartResult, AcpError> {
        match runtime.start().await {
            Ok(started) => {
                let resumed = resume == Some(started.session_id.as_str());
                self.flavor
                    .on_session_started(&started, &self.cwd(), resumed);
                Ok(started)
            }
            Err(error) => {
                self.flavor.on_start_failed(&error);
                Err(error)
            }
        }
    }

    /// `startAcpRuntime`.
    pub(crate) async fn start_runtime(&self, resume: Option<&str>) -> Result<StartResult, Failure> {
        if let Some(resume) = resume {
            self.lock().loading_session_id = Some(resume.to_owned());
        }
        let started = async {
            let runtime = self.spawn_runtime(resume).await?;
            Ok::<_, Failure>(self.start_tapped(&runtime, resume).await?)
        }
        .await;
        if started.is_err() {
            self.lock().loading_session_id = None;
        }
        started
    }

    /// `openSession`'s body: the agent started (or its earlier session loaded) and configured.
    pub(crate) async fn open(&self) -> Result<(), Failure> {
        let initial = self.input["initialNativeThreadId"]
            .as_str()
            .map(str::to_owned);
        let started = match self.start_runtime(initial.as_deref()).await {
            Ok(started) => started,
            Err(Failure::Acp(error))
                if initial.is_some()
                    && matches!(error.method(), Some("session/load" | "session/resume")) =>
            {
                {
                    let mut state = self.lock();
                    state.initial_activation_failure =
                        Some((initial.clone().unwrap_or_default(), error));
                    state.item_identity_version = Some(2);
                    state.runtime_restart_required = false;
                }
                self.start_runtime(None).await?
            }
            Err(error) => return Err(error),
        };
        {
            let mut state = self.lock();
            state.active_session_id = Some(started.session_id.clone());
            state.loading_session_id = None;
            state.active_setup = Some(started.clone());
        }
        let runtime = self.runtime()?;
        runtime.drain_events().await;
        let steers = self.flavor.steers_with_prompt(&started.initialize_result);
        let capabilities = negotiated_capabilities(
            self.read_capabilities(),
            &started.initialize_result,
            &started.session_setup_result,
            steers,
        );
        let agent = &started.initialize_result["agentCapabilities"];
        let negotiated = Negotiated {
            can_load: agent["loadSession"] == true,
            can_resume: !agent["sessionCapabilities"]["resume"].is_null(),
            // `acpSupportsImagePrompts`.
            image_prompts: self.flavor.supports_image_prompts()
                || agent["promptCapabilities"]["image"] == true,
            can_close: !agent["sessionCapabilities"]["close"].is_null(),
            steers,
        };
        let _ = self.negotiated.set(negotiated);
        let selection = self.input["modelSelection"].clone();
        let policy = self.input["runtimePolicy"].clone();
        self.configure_session(&runtime, &started, &selection, &policy)
            .await?;
        let mut state = self.lock();
        state.active_selection = Some(selection.clone());
        state.active_interaction_mode = policy["interactionMode"].as_str().map(str::to_owned);
        let created_at = now();
        let mut capabilities = capabilities;
        let can_switch = capabilities["sessions"]["supportsModelSwitchInSession"] == true
            || can_switch_model_in_session(
                &runtime.config_options(),
                state
                    .active_setup
                    .as_ref()
                    .map(|setup| &setup.session_setup_result["models"]),
            );
        capabilities["sessions"]["supportsModelSwitchInSession"] = json!(can_switch);
        state.provider_session = crate::schema::object(json!({
            "id": self.provider_session_id,
            "driver": self.driver,
            "providerInstanceId": self.instance_id,
            "status": "ready",
            "cwd": self.cwd(),
            "model": selection["model"],
            "capabilities": capabilities,
            "createdAt": created_at,
            "updatedAt": created_at,
            "lastError": null,
        }));
        self.report_runtime_gone(&mut state);
        state.open_configured = true;
        if let Some(late) = state.pending_late_setup.take() {
            self.adopt_late_session_setup(&mut state, &runtime, late);
        }
        Ok(())
    }

    /// `activateSession`: `session/load` (or `session/resume`) of `session_id` on the runtime.
    pub(crate) async fn activate_session(&self, session_id: &str) -> Result<StartResult, Failure> {
        {
            let mut state = self.lock();
            if state
                .initial_activation_failure
                .as_ref()
                .is_some_and(|(id, _)| id == session_id)
                && let Some((_, error)) = state.initial_activation_failure.take()
            {
                return Err(error.into());
            }
        }
        let activation = self.mcp_context(self.thread_id()).activation();
        let negotiated = self.negotiated.get().cloned();
        let (can_load, can_resume) = negotiated
            .map(|negotiated| (negotiated.can_load, negotiated.can_resume))
            .unwrap_or((false, false));
        self.lock().loading_session_id = Some(session_id.to_owned());
        let activated = async {
            if !can_load && !can_resume {
                // The reason has the server start the thread anew (`abandons_conversation`).
                return Err(errors::protocol_with(
                    self.driver,
                    format!("ACP driver cannot load or resume session {session_id}"),
                    Some("session_lost"),
                    None,
                )
                .into());
            }
            self.report_startup_phase(&mut self.lock(), Some("resume"));
            let runtime = self.runtime()?;
            let result = if can_load {
                runtime.load_session(session_id, Some(&activation)).await
            } else {
                runtime.resume_session(session_id, Some(&activation)).await
            };
            result.map_err(Failure::from)
        }
        .await;
        let mut state = self.lock();
        if activated.is_err() {
            state.loading_session_id = None;
        }
        self.report_startup_phase(&mut state, None);
        activated
    }

    /// `restartRuntimeAfterTeardownIfRequired`: a new agent after the last one exited.
    pub(crate) async fn restart_runtime_if_required(&self) -> Result<bool, Failure> {
        if !self.lock().runtime_restart_required {
            return Ok(false);
        }
        self.report_startup_phase(&mut self.lock(), Some("launch"));
        if let Err(error) = self.spawn_runtime(None).await {
            self.report_startup_phase(&mut self.lock(), None);
            return Err(error);
        }
        let mut state = self.lock();
        state.runtime_restart_required = false;
        state.active_session_id = None;
        state.active_setup = None;
        state.active_selection = None;
        state.active_interaction_mode = None;
        state.prompt_instruction_states.clear();
        state.prompt_runtime_instructions.clear();
        state.delivered_app_context.clear();
        state.compaction_markers.clear();
        state.completed_compaction_ids.clear();
        state.snapshot = Snapshot::default();
        state.outliving_tools.clear();
        Ok(true)
    }

    /// `reportStartupPhase`: `launch` while the next turn has to start a new agent.
    pub(crate) fn report_startup_phase(&self, state: &mut State, requested: Option<&str>) {
        let phase = requested.map(str::to_owned).or_else(|| {
            (state.runtime_restart_required && state.active_turn.is_none())
                .then(|| "launch".to_owned())
        });
        self.report_on_session(state, "startupPhase", phase.as_deref());
    }

    /// Reports the provider session with `value` in `field`, or without the field for `None`.
    /// One that says so already is not reported again.
    pub(super) fn report_on_session(&self, state: &mut State, field: &str, value: Option<&str>) {
        let current = state.provider_session.get(field).and_then(Value::as_str);
        if state.provider_session.is_empty() || current == value {
            return;
        }
        let mut session = state.provider_session.clone();
        session.remove(field);
        if let Some(value) = value {
            session.insert(field.into(), json!(value));
        }
        session.insert("updatedAt".into(), json!(now()));
        state.provider_session = schema::provider_session(&session);
        self.emit_provider_session(&state.provider_session);
    }

    /// `reportRuntimeGone`.
    pub(crate) fn report_runtime_gone(&self, state: &mut State) {
        if !state.provider_session.contains_key("startupPhase") {
            self.report_startup_phase(state, None);
        }
    }

    /// `refreshModelSwitchCapability`: options that first offer a model after setup open the
    /// switch; it never closes again.
    pub(crate) fn refresh_model_switch_capability(&self, state: &mut State, runtime: &AcpRuntime) {
        if state.provider_session.is_empty()
            || state.provider_session["capabilities"]["sessions"]["supportsModelSwitchInSession"]
                == true
        {
            return;
        }
        let models = state
            .active_setup
            .as_ref()
            .map(|setup| setup.session_setup_result["models"].clone());
        if !can_switch_model_in_session(&runtime.config_options(), models.as_ref()) {
            return;
        }
        let mut session = state.provider_session.clone();
        session["capabilities"]["sessions"]["supportsModelSwitchInSession"] = json!(true);
        session.insert("updatedAt".into(), json!(now()));
        state.provider_session = session;
        self.emit_provider_session(&state.provider_session);
    }
}
