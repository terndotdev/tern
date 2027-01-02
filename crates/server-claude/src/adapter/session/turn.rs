//! A turn's start and its Stop (`startTurn`, `openQuery` and `interruptTurn`).
//!
//! A turn runs on the session's live query when that query runs the same native session under
//! the same policy and selection; otherwise the old query closes and a new one opens.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_provider::AdapterError;
use tern_server_provider::adapter_error::{self, Cause, Tagged};
use tern_server_provider::error::RunningTurn;
use tern_server_provider::event::ProviderEvent;
use tern_server_provider::ids;
use tern_server_provider::instructions::orchestration::keeps_native_subagents;
use tern_server_provider::model_options::ModelSelection;
use tern_server_provider::{custom_hooks, custom_skills};

use super::prompt;
use super::state::{ActiveTurn, Assistant, LiveQuery};
use super::wakes::Route;
use super::{Session, now};
use crate::adapter::attachments::{self, Budget, Used};
use crate::adapter::instance::{DRIVER, Instance};
use crate::homes::Hold;
use crate::model;
use crate::pipe::{Callbacks, Control};
use crate::query::options::{self, McpSession, OptionsInput, SdkSettings};
use crate::query::policy::{self, ModeAvailability, ModeSources, QueryPolicy};
use crate::query::runner::{self, EndClassifier, OpenRequest};
use crate::query::settings::SettingsReader;

/// `CLAUDE_QUERY_ENDED_BEFORE_TURN_DETAIL`.
const QUERY_ENDED_BEFORE_TURN: &str = "Claude provider query ended before the turn could start.";

/// `CLAUDE_STOP_CONFIRM_TIMEOUT_MS`: how long a Stop waits for Claude to take the interrupt, and
/// then to exit, before its CLI is killed.
const STOP_CONFIRM_TIMEOUT: Duration = Duration::from_secs(10);

/// What `start_turn` failed with: a tagged error or the query runner's.
enum StartFailure {
    Tagged(Box<Tagged>),
    Runner(runner::RunnerError),
}

impl From<Tagged> for StartFailure {
    fn from(error: Tagged) -> Self {
        Self::Tagged(Box::new(error))
    }
}

impl StartFailure {
    fn cause(&self) -> &dyn Cause {
        match self {
            Self::Tagged(error) => error.as_ref(),
            Self::Runner(error) => error,
        }
    }
}

fn protocol(detail: impl Into<String>) -> StartFailure {
    adapter_error::protocol(DRIVER, detail).into()
}

/// The provider thread's native session (`getNativeThreadId`).
fn native_thread_id(provider_thread: &Value) -> Result<String, StartFailure> {
    provider_thread["nativeThreadRef"]["nativeId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| {
            protocol(format!(
                "Provider thread {} is missing a native Claude session id.",
                provider_thread["id"].as_str().unwrap_or_default()
            ))
        })
}

/// The head a turn resumes at, when one is pinned (`getNativeConversationHeadId`).
fn conversation_head(provider_thread: &Value) -> Result<Option<String>, StartFailure> {
    let head = &provider_thread["nativeConversationHeadRef"];
    if head.is_null() {
        return Ok(None);
    }
    let id = provider_thread["id"].as_str().unwrap_or_default();
    if head["driver"] != DRIVER {
        return Err(protocol(format!(
            "Provider thread {id} has a non-Claude native conversation head reference."
        )));
    }
    match head["nativeId"].as_str() {
        Some(native) => Ok(Some(native.to_owned())),
        None => Err(protocol(format!(
            "Provider thread {id} has a Claude native conversation head reference without a native id."
        ))),
    }
}

impl Session {
    /// `startTurn`: under the transition permit. The answer comes once the prompt is queued; the
    /// turn goes on in the query's frames.
    pub(crate) async fn start_turn(&self, input: Value) -> Result<Value, AdapterError> {
        let _permit = self.transition.lock().await;
        match self.start_turn_unlocked(&input).await {
            Ok(()) => Ok(Value::Null),
            Err(failure) => {
                // A start that failed before its turn opened leaves no step to show.
                let mut state = self.lock();
                if state.active_turn.is_none() {
                    self.report_startup_phase(&mut state, None);
                }
                drop(state);
                Err(adapter_error::turn_start(
                    DRIVER,
                    input["threadId"].as_str().unwrap_or_default(),
                    input["providerThread"]["id"].as_str().unwrap_or_default(),
                    input["runId"].as_str().unwrap_or_default(),
                    failure.cause(),
                )
                .into_turn_start_error())
            }
        }
    }

    async fn start_turn_unlocked(&self, input: &Value) -> Result<(), StartFailure> {
        // Reloaded at each turn and steer, so a downloaded manifest applies without a release.
        self.host
            .reload_model_catalog(&self.instance().instance_id)
            .await;
        let provider_thread = &input["providerThread"];
        let native_thread_id = native_thread_id(provider_thread)?;
        let native_turn_id = format!("turn:{}", input["attemptId"].as_str().unwrap_or_default());
        let continuation = prompt::is_continuation(input);
        let resume = input["resume"] == true;
        // Fresh uuids: native sessions can outlive this database, and Claude skips prompts it
        // recorded before.
        let prompt_uuid = (!continuation).then(|| uuid::Uuid::new_v4().to_string());
        let provider_turn_id = ids::provider_turn(DRIVER, &native_turn_id);
        let provider_turn_id_for_offer = provider_turn_id.clone();
        {
            let mut state = self.lock();
            if let Some(active) = &state.active_turn {
                return Err(adapter_error::previous_turn_active(
                    DRIVER,
                    format!(
                        "Claude provider turn {} is still active.",
                        active.provider_turn_id
                    ),
                    &RunningTurn::started_with(&active.provider_turn_id, &active.input),
                )
                .into());
            }
            if let Some(thread) = provider_thread.as_object() {
                state
                    .last_provider_thread
                    .insert(native_thread_id.clone(), thread.clone());
            }
            if !state.applied_session_titles.contains_key(&native_thread_id)
                && let Some(title) = provider_thread["nativeMetadata"]["title"].as_str()
            {
                state
                    .applied_session_titles
                    .insert(native_thread_id.clone(), title.to_owned());
            }
            state
                .goals
                .entry(native_thread_id.clone())
                .or_insert_with(|| provider_thread["goal"].clone());
            // Older sessions recorded no budget; they start from what they kept.
            state
                .attachment_budgets
                .entry(native_thread_id.clone())
                .or_insert_with(|| Budget::recorded(provider_thread));
            if !state.delivered_app_context.contains_key(&native_thread_id)
                && let Some(recorded) =
                    provider_thread["nativeMetadata"]["claudeDeliveredAppContext"].as_object()
            {
                state
                    .delivered_app_context
                    .insert(native_thread_id.clone(), recorded.clone());
            }
        }
        let selection: Option<ModelSelection> =
            serde_json::from_value(input["modelSelection"].clone()).ok();
        let catalog = self.host.model_catalog(&self.instance().instance_id);
        let prompt_effort = selection
            .as_ref()
            .and_then(|selection| model::compile(selection, &catalog).prompt_effort);
        let app_context: Vec<Value> = input["appContext"].as_array().cloned().unwrap_or_default();
        let built = match prompt_uuid.as_deref() {
            None => None,
            Some(uuid) if resume => Some(prompt::Built {
                message: prompt::resume_message(uuid),
                reserved: Used::default(),
                app_context_sent: false,
            }),
            Some(uuid) => {
                let text = input["message"]["text"].as_str().unwrap_or_default();
                let prompt_text = prompt::with_effort_prefix(text, prompt_effort.as_deref());
                let unseen = attachments::unseen_app_context(
                    &app_context,
                    self.lock().delivered_app_context.get(&native_thread_id),
                );
                let request = prompt::Request {
                    native_thread_id: &native_thread_id,
                    text: &prompt_text,
                    attachments: input["message"]["attachments"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                    cwd: input["runtimePolicy"]["cwd"].as_str(),
                    mentions_from: prompt::mentions_from(
                        &prompt_text,
                        text,
                        input["inlineContextLength"].as_u64(),
                    ),
                    priority: None,
                    uuid,
                    app_context: unseen,
                };
                Some(
                    self.build_prompt(request)
                        .await
                        .map_err(StartFailure::Tagged)?,
                )
            }
        };
        // Released when the prompt never reaches Claude, and recorded on the thread either way.
        let mut hold = prompt::Hold::new(
            self,
            &native_thread_id,
            built
                .as_ref()
                .map_or(Used::default(), |built| built.reserved),
        );
        let query_policy = self.query_policy_for_turn(input).await;
        // Held from before Claude Code starts in its home until the turn holds it itself.
        let mut starting = None;
        let query = self
            .open_query(
                input,
                &native_thread_id,
                &query_policy,
                selection.as_ref(),
                &mut starting,
            )
            .await?;
        let live_control = {
            let state = self.lock();
            state
                .live
                .as_ref()
                .filter(|live| live.number == query)
                .map(|live| live.control.clone())
        };
        if let (Some(control), Some(title)) = (live_control, input["appThread"]["title"].as_str()) {
            self.apply_session_title(&control, &native_thread_id, title)
                .await;
        }

        let max_tokens = self
            .context_window(&input["modelSelection"])
            .map(|window| window as u64);
        // Read before the lock, as it reads the settings files.
        let (api_model_id, launch_settings) = {
            let state = self.lock();
            match state.live.as_ref().filter(|live| live.number == query) {
                Some(live) => (live.api_model_id.clone(), live.launch_settings.clone()),
                None => (String::new(), None),
            }
        };
        let instance = self.instance();
        let auto_compact_window = Self::settings_reader(&instance).auto_compact_window(
            input["runtimePolicy"]["cwd"].as_str(),
            &api_model_id,
            launch_settings.as_ref(),
            &self.instance().settings.auto_compact_window,
        );
        let control = {
            let mut state = self.lock();
            let live = state
                .live
                .as_mut()
                .filter(|live| live.number == query && !live.stopping);
            let Some(live) = live else {
                // It says so, and has the server hand the thread over to a fresh session.
                if state.missing_native_threads.contains(&native_thread_id) {
                    return Err(StartFailure::Runner(
                        runner::RunnerError::conversation_missing(),
                    ));
                }
                return Err(adapter_error::protocol(DRIVER, QUERY_ENDED_BEFORE_TURN).into());
            };
            live.last_turn = Some(provider_turn_id.clone());
            let control = live.control.clone();
            let run_id = input["runId"].as_str().unwrap_or_default();
            let mut turn = ActiveTurn {
                input: input.clone(),
                native_thread_id,
                native_turn_id,
                provider_turn_id,
                native_message_cursor: None,
                started_at: now(),
                item_ordinals: Default::default(),
                assistant: Assistant {
                    fallback_native_item_id: format!("assistant:{run_id}"),
                    ..Assistant::default()
                },
                reasoning: Default::default(),
                tool_calls: Default::default(),
                stream_usage: None,
                stream_requested_at_ms: None,
                stream_message_id: None,
                auto_compact_window,
                max_tokens,
                root_models: Vec::new(),
                executed_model: None,
                authentication_failure_message: None,
                rejected_rate_limit_types: Default::default(),
                rate_limit_reset_times: Vec::new(),
                latest_assistant_rate_limit: None,
                steered_segment_usage: Vec::new(),
                steered_ledger_usage: Some(crate::usage::tokens::LedgerUsage {
                    input_tokens: 0,
                    output_tokens: 0,
                }),
                interrupted: false,
                prompt_echo_confirmed: continuation || resume,
                prompt_uuid: prompt_uuid.clone(),
                prompt_started: false,
                gated_frames_before_echo: 0,
                held_root_frames: Vec::new(),
                pending_steers: Vec::new(),
                steer_uuids: Default::default(),
                steers_closed: false,
                steered: false,
                held_result: None,
                query,
                requires_approval: query_policy.requires_approval(),
                permission_mode: query_policy.permission_mode.clone(),
                plan_ids: Default::default(),
                held_plans: Default::default(),
                subagent_task_ids: Default::default(),
                ignored_task_ids: Default::default(),
                wake_started: false,
                app_context_offered: None,
                compaction: None,
                compaction_failure: None,
                compaction_tokens: None,
                provider_retry: None,
                retry_budget_failure: None,
                unanswered_request: None,
                unanswered_watch: None,
                goal_checked: false,
            };
            self.announce_bypass_downgrade(&mut turn, &query_policy, continuation);
            self.emit(ProviderEvent::ProviderTurnUpdated {
                driver: DRIVER.into(),
                thread_id: None,
                provider_turn: provider_turn_payload(&turn, "running", None),
                retained_runtime_request_ids: None,
            });
            let route = Route {
                thread_id: turn.thread_id().to_owned(),
                provider_thread_id: turn.provider_thread_id().to_owned(),
                native_thread_id: turn.native_thread_id.clone(),
            };
            state.active_turn = Some(turn);
            self.hold_home(&mut state);
            drop(starting);
            state.wakes.route = Some(route);
            // A continuation shows what Claude did on its own, before any later frame.
            if continuation {
                self.drain_wake(&mut state, query);
            }
            // Counted as the prompt is handed over (`commitOffer`): a quick reply can end the
            // turn before the send returns.
            if let Some(built) = built.as_ref() {
                hold.delivered(&mut state);
                if built.app_context_sent
                    && let Some(turn) = state.active_turn.as_mut()
                {
                    turn.app_context_offered = Some(attachments::app_context_digests(&app_context));
                }
            }
            // Before any frame Claude sends back, as upstream's scope close records it.
            hold.record(&state);
            control
        };

        let Some(built) = built else {
            return Ok(());
        };
        if let Err(error) = control.input(built.message).await {
            // The query ended under the prompt; its end settles the turn.
            let error = tern_server_provider::failure::redact_text(&error.to_string());
            tracing::warn!(error, "Claude did not take the prompt");
            let mut state = self.lock();
            hold.taken_back(&mut state);
            if let Some(turn) = state
                .active_turn
                .as_mut()
                .filter(|turn| turn.provider_turn_id == provider_turn_id_for_offer)
            {
                turn.app_context_offered = None;
            }
            return Ok(());
        }
        Ok(())
    }

    /// `queryPolicyForTurn`: bypass is checked against the settings that can turn it off.
    async fn query_policy_for_turn(&self, input: &Value) -> QueryPolicy {
        let runtime_policy = &input["runtimePolicy"];
        if policy::permission_mode(runtime_policy) != "bypassPermissions" {
            return policy::query_policy(runtime_policy, &ModeAvailability::default());
        }
        let availability = self
            .mode_availability(runtime_policy["cwd"].as_str())
            .await
            .unwrap_or(ModeAvailability {
                bypass_disabled: true,
                auto_disabled: false,
                auto_disabled_by: None,
            });
        policy::query_policy(runtime_policy, &availability)
    }

    fn settings_reader(instance: &Instance) -> SettingsReader<'_> {
        SettingsReader {
            home: &instance.home,
            claude_home: &instance.claude_home,
            environment: &instance.environment,
        }
    }

    /// `resolveClaudeModeAvailability`; `None` when a source could not be read.
    async fn mode_availability(&self, cwd: Option<&str>) -> Option<ModeAvailability> {
        let instance = self.instance();
        let reader = Self::settings_reader(&instance);
        let files = reader.mode_files(self.instance().custom_home).ok()?;
        let sources = if self.instance().custom_home {
            vec!["project".to_owned(), "local".to_owned()]
        } else {
            vec!["user".to_owned(), "project".to_owned(), "local".to_owned()]
        };
        let resolved = self
            .host
            .sdk()
            .settings(cwd.map(str::to_owned), sources)
            .await
            .ok()?;
        let launch = reader
            .launch_arg_settings(&self.instance().settings.launch_args, cwd)
            .ok()?
            .map(Value::Object)
            .unwrap_or_else(|| json!({}));
        if !policy::is_bypass_settings(&launch) {
            return None;
        }
        let empty = Vec::new();
        Some(policy::mode_availability(&ModeSources {
            effective: &resolved["effective"],
            sources: resolved["sources"].as_array().unwrap_or(&empty),
            home: &files.home,
            remote: &files.remote,
            launch: &launch,
        }))
    }

    /// The thread's MCP session as the options read it, with the user's servers and skill
    /// switches the session opened with.
    fn mcp_session(&self, thread_id: &str) -> (Option<McpSession>, bool) {
        let Some(config) = self.host.mcp().read(thread_id) else {
            return (None, false);
        };
        let device = config.capabilities.iter().any(|kind| kind == "device");
        (
            Some(McpSession {
                endpoint: config.endpoint,
                authorization_header: config.authorization_header,
                servers: self.mcp_tools.servers.clone(),
                disabled_skills: self.mcp_tools.disabled_skills.clone(),
            }),
            device,
        )
    }

    /// `openQuery`: the live query reused when it fits the turn, else a new one. Returns the
    /// query's number.
    async fn open_query(
        &self,
        input: &Value,
        native_thread_id: &str,
        query_policy: &QueryPolicy,
        selection: Option<&ModelSelection>,
        starting: &mut Option<Hold>,
    ) -> Result<u64, StartFailure> {
        let runtime_policy = &input["runtimePolicy"];
        let cwd = runtime_policy["cwd"].as_str();
        let thread_id = input["threadId"].as_str().unwrap_or_default();
        let (mcp_session, device_tools) = self.mcp_session(thread_id);
        let mut overrides = options::mcp_query_overrides(
            mcp_session.as_ref(),
            policy::sandbox_kind(runtime_policy) == Some("readOnly"),
            query_policy.allowed_tools.as_deref(),
        );
        options::with_custom_hooks(
            &mut overrides,
            self.host
                .custom_hooks_root()
                .and_then(|root| custom_hooks::read_claude(&root)),
        );
        let policy_key = policy::effective_query_policy_key(
            query_policy,
            &overrides,
            runtime_policy
                .get("workspace")
                .filter(|value| !value.is_null()),
            runtime_policy["scratch"] == true,
        );
        let resume_session_at = conversation_head(&input["providerThread"])?;
        let resume = input["resume"] == true;
        let catalog = self.host.model_catalog(&self.instance().instance_id);
        let compiled = selection.map(|selection| model::compile(selection, &catalog));
        let query_identity = compiled
            .as_ref()
            .map(|compiled| compiled.query_identity.clone())
            .unwrap_or_default();

        let existing = |state: &super::State| {
            state.live.as_ref().and_then(|live| {
                (live.native_thread_id == native_thread_id && !live.stopping).then(|| {
                    (
                        live.number,
                        live.policy_key == policy_key,
                        live.query_identity == query_identity,
                    )
                })
            })
        };
        // Continuations drain what the live query still says, whatever the selection.
        if let Some((number, _, _)) = existing(&self.lock())
            && prompt::is_continuation(input)
        {
            return Ok(number);
        }
        // A new home, as switching Claude accounts writes, needs a query launched there. The
        // session resumes in it: the accounts' folders share their sessions.
        let moved = self.adopt_instance_home();
        *starting = Some(
            self.host
                .homes()
                .turn_after_probe(&self.instance().claude_home)
                .await,
        );
        // A selection the running query can switch to applies to it, unless a model change
        // would carry it into another permission mode than it opened with. A failed update
        // leaves the query to be replaced.
        let live_change = {
            let state = self.lock();
            state.live.as_ref().and_then(|live| {
                let next = compiled.as_ref()?;
                let current = live.selection.as_ref()?;
                (!resume
                    && !moved
                    && live.native_thread_id == native_thread_id
                    && !live.stopping
                    && live.policy_key == policy_key
                    && live.query_identity != next.query_identity
                    && current.can_apply_live(next)
                    && (current.api_model_id == next.api_model_id
                        || live.opened_permission_mode == query_policy.permission_mode))
                    .then(|| (live.number, live.control.clone(), next.clone()))
            })
        };
        if let Some((number, control, next)) = live_change
            && let Err(error) = self.apply_selection_live(number, &control, next).await
        {
            let error = error.to_string();
            tracing::warn!(error, "Claude did not take the model change");
        }
        let existing = existing(&self.lock());
        if let Some((number, same_policy, same_selection)) = existing
            && !resume
            && !moved
            && same_policy
            && same_selection
        {
            return Ok(number);
        }

        let instance = self.instance();
        let reader = Self::settings_reader(&instance);
        let launch_args = &self.instance().settings.launch_args;
        let launch_settings = reader
            .launch_arg_settings(launch_args, cwd)
            .map_err(|error| protocol(error.to_string()))?;
        // Read before closing the live query, so a bad path leaves it running.
        let append_text = reader
            .append_system_prompt_file(launch_args, cwd)
            .map_err(|error| protocol(error.to_string()))?;
        let tool_search = reader.tool_search_override(cwd, launch_settings.as_ref());

        let (closing, should_resume) = {
            let mut state = self.lock();
            state.cleared_native_sessions.remove(native_thread_id);
            let replaced = state.live.as_mut().map(|live| {
                live.stopping = true;
                (live.control.clone(), live.native_thread_id.clone())
            });
            // The query this turn replaces takes its commands with it.
            if let Some((_, native)) = &replaced {
                let same_thread = native == native_thread_id;
                let status = if same_thread { "active" } else { "idle" };
                self.end_process_work(&mut state, native, status);
            }
            let closing = replaced.map(|(control, _)| control);
            let has_turns = input["nativeThreadHasTurns"]
                .as_bool()
                .unwrap_or_else(|| input["providerTurnOrdinal"].as_u64().unwrap_or(0) > 1);
            let should_resume = resume_session_at.is_some()
                || state.opened_native_threads.contains(native_thread_id)
                || has_turns;
            (closing, should_resume)
        };
        if let Some(control) = closing {
            let _ = control.close(false).await;
        }

        let is_subagent = input["appThread"]["lineage"]["relationshipToParent"] == "subagent";
        let subagent_ttl = if is_subagent {
            let resolved = self
                .host
                .sdk()
                .settings(cwd.map(str::to_owned), self.setting_sources())
                .await
                .ok();
            reader.subagent_prompt_cache_ttl(
                resolved.as_ref().map(|resolved| &resolved["effective"]),
                self.instance().custom_home,
            )
        } else {
            None
        };
        let environment = options::query_environment(
            &self.instance().environment,
            is_subagent,
            subagent_ttl.as_deref(),
            should_resume,
        );
        let sdk_settings = options::with_thread_skill_settings(
            launch_settings.clone().map(policy::sdk_launch_arg_settings),
            overrides.sdk_settings.clone(),
        )
        .map(SdkSettings::Object);
        let instance_settings = self.instance().settings.query();
        let attachments_dir = self.host.attachments_dir().display().to_string();
        // Handed over only while it holds a skill: Claude lists its additional directories in
        // the system prompt.
        let custom_skills_dir = self
            .host
            .custom_skills_root()
            .filter(|root| custom_skills::has_skills(root))
            .map(|root| root.display().to_string());
        let default_selection;
        let model_selection = match selection {
            Some(selection) => selection,
            None => {
                default_selection = ModelSelection {
                    instance_id: self.instance().instance_id.clone(),
                    model: String::new(),
                    options: None,
                };
                &default_selection
            }
        };
        // Claude Code asks about compacting a session it resumes after a long pause.
        let dialog_kinds = json!(["resume_return"]);
        let start = options::query_start(&OptionsInput {
            model_selection,
            catalog: Some(&catalog),
            native_thread_id,
            title: input["appThread"]["title"].as_str(),
            resume: should_resume,
            resume_session_at: resume_session_at.as_deref(),
            cwd,
            workspace: runtime_policy
                .get("workspace")
                .filter(|value| !value.is_null()),
            scratch: runtime_policy["scratch"] == true,
            attachments_dir: Some(&attachments_dir),
            custom_skills_dir: custom_skills_dir.as_deref(),
            settings: Some(&instance_settings),
            prompt_suggestions: false,
            sdk_settings,
            environment: Some(&environment),
            mcp_servers: overrides.mcp_servers.as_ref(),
            agent_feedback: input["agentFeedback"].as_str().or(Some("off")),
            device_tools_available: device_tools,
            native_subagents: keeps_native_subagents(&input["appThread"]),
            tools: query_policy.tools.as_deref(),
            allowed_tools: overrides.allowed_tools.as_deref(),
            disallowed_tools: None,
            permission_mode: Some(&query_policy.permission_mode),
            // Every mode installs it: questions and ask rules reach it even under bypass.
            callbacks: Callbacks {
                can_use_tool: true,
                on_elicitation: true,
                on_user_dialog: true,
            },
            on_stop: false,
            supported_dialog_kinds: Some(&dialog_kinds),
            allow_dangerously_skip_permissions: query_policy.allow_dangerously_skip_permissions,
            append_system_prompt_file_text: append_text.as_deref(),
            tool_search_override: tool_search,
        });
        let permission_mode = start
            .options
            .get("permissionMode")
            .and_then(Value::as_str)
            .unwrap_or(&query_policy.permission_mode)
            .to_owned();
        let pid = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let callbacks = Arc::new(super::live::Callbacks {
            pid: pid.clone(),
            session: self.this.clone(),
        });
        self.report_startup_phase(&mut self.lock(), Some("launch"));
        let session = self.this.clone();
        let on_startup_phase: runner::StartupPhase = Arc::new(move |phase| {
            if let Some(session) = session.upgrade() {
                session.report_startup_phase(&mut session.lock(), phase);
            }
        });
        let opened = runner::open(
            &self.host.sdk(),
            callbacks,
            OpenRequest {
                thread_id: thread_id.to_owned(),
                start,
                resume,
                on_startup_phase: Some(on_startup_phase),
            },
        )
        .await;
        self.report_startup_phase(&mut self.lock(), None);
        let query = opened.map_err(StartFailure::Runner)?;

        let (closed_sender, closed) = tokio::sync::watch::channel(false);
        let number = {
            let mut state = self.lock();
            state.next_query += 1;
            let number = state.next_query;
            state
                .opened_native_threads
                .insert(native_thread_id.to_owned());
            // A new session took this turn's title at spawn; a resume keeps its stored one.
            if !should_resume && let Some(title) = input["appThread"]["title"].as_str() {
                state
                    .applied_session_titles
                    .insert(native_thread_id.to_owned(), title.to_owned());
            }
            let ledger = if should_resume {
                self.shared
                    .lock()
                    .model_ledgers
                    .get(native_thread_id)
                    .cloned()
            } else {
                Some(Default::default())
            };
            // What the thread still lists ran in a process before this one.
            self.end_process_work(&mut state, native_thread_id, "active");
            state.live_native_thread = Some(native_thread_id.to_owned());
            state.live = Some(LiveQuery {
                pid,
                number,
                native_thread_id: native_thread_id.to_owned(),
                control: query.control.clone(),
                policy_key,
                query_identity,
                api_model_id: compiled
                    .as_ref()
                    .map(|compiled| compiled.api_model_id.clone())
                    .unwrap_or_default(),
                selection: compiled,
                launch_settings,
                stopping: false,
                received_init: false,
                claude_code_version: None,
                opened_permission_mode: permission_mode.clone(),
                permission_mode,
                last_turn: None,
                model_ledger: ledger,
                end: EndClassifier::new(),
                closed,
                echo_mode: super::state::EchoMode::Unknown,
                check_mcp_sign_ins: false,
                result_mcp_statuses: None,
                result_new_window: false,
                requested: false,
            });
            number
        };
        self.pump(number, should_resume, query.events, closed_sender);
        Ok(number)
    }

    /// The SDK's setting sources: a custom Claude home is not the host's `user` source.
    fn setting_sources(&self) -> Vec<String> {
        let sources: &[&str] = if self.instance().custom_home {
            &["project", "local"]
        } else {
            &["user", "project", "local"]
        };
        sources.iter().map(|source| (*source).to_owned()).collect()
    }

    /// Full access that settings turned off runs with approval checks, said once per thread.
    fn announce_bypass_downgrade(
        &self,
        turn: &mut ActiveTurn,
        query_policy: &QueryPolicy,
        continuation: bool,
    ) {
        if continuation
            || policy::permission_mode(&turn.input["runtimePolicy"]) != "bypassPermissions"
            || query_policy.permission_mode == "bypassPermissions"
        {
            return;
        }
        let thread_id = turn.thread_id().to_owned();
        if !self.shared.lock().announce_bypass_downgrade(thread_id) {
            return;
        }
        let native_item_id = format!("bypass-policy-downgrade:{}", turn.provider_turn_id);
        let notice = "Claude bypass permissions could not be confirmed here, so Full access is running with approval checks.";
        let ordinal = turn.item_ordinal(&native_item_id);
        self.emit_turn_item(tern_server_provider::schema::object(json!({
            "id": ids::provider_item(DRIVER, &native_item_id),
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "nodeId": turn.root_node_id(),
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
            "nativeItemRef": super::text::native_ref(&native_item_id, "weak"),
            "parentItemId": null,
            "ordinal": ordinal,
            "type": "system_notice",
            "status": "completed",
            "title": notice,
            "message": notice,
            "startedAt": turn.started_at,
            "completedAt": turn.started_at,
            "updatedAt": turn.started_at,
        })));
    }

    /// `interruptTurn`: Claude is told to stop and its query closed; the turn ends as
    /// interrupted once the query's frames end. A CLI that does not confirm the Stop in time is
    /// killed, and the turn ends without it, where upstream leaves the turn open: an open turn
    /// would refuse every later one.
    pub(crate) async fn interrupt_turn(&self, input: Value) -> Result<Value, AdapterError> {
        let require_active = input["requireActiveTurn"] == true;
        // Keep Start from reusing this query between the turn ID check and the interrupt.
        let _transition = if require_active {
            Some(self.transition.lock().await)
        } else {
            None
        };
        let provider_thread_id = input["providerThread"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let provider_turn_id = input["providerTurnId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let fail = |cause: Tagged| {
            adapter_error::interrupt(DRIVER, &provider_thread_id, &provider_turn_id, &cause)
                .into_adapter_error()
        };
        let (number, control, mut closed) = {
            let mut state = self.lock();
            let active = state
                .active_turn
                .as_ref()
                .map(|turn| turn.provider_turn_id.clone());
            if require_active && active.as_deref() != Some(provider_turn_id.as_str()) {
                return Ok(Value::Null);
            }
            if active.is_none() && input["requestRuntimeRestart"] == true {
                let native = input["providerThread"]["nativeThreadRef"]["nativeId"].as_str();
                match state.live.as_mut() {
                    Some(live) if Some(live.native_thread_id.as_str()) == native => {
                        live.stopping = true;
                        (live.number, live.control.clone(), live.closed.clone())
                    }
                    _ => return Ok(Value::Null),
                }
            } else {
                let Some(live) = state.live.as_ref() else {
                    return Err(fail(adapter_error::protocol(
                        DRIVER,
                        format!("Claude provider thread {provider_thread_id} has no live query."),
                    )));
                };
                if active.as_deref() != Some(provider_turn_id.as_str()) {
                    return Err(fail(adapter_error::protocol(
                        DRIVER,
                        format!("Claude provider turn {provider_turn_id} is not the active turn."),
                    )));
                }
                let live = (live.number, live.control.clone(), live.closed.clone());
                if let Some(turn) = state.active_turn.as_mut() {
                    turn.interrupted = true;
                }
                live
            }
        };
        let answered = tokio::time::timeout(STOP_CONFIRM_TIMEOUT, async {
            if *closed.borrow() {
                return;
            }
            // Teardown can close the CLI between the check and the write. One that refuses the
            // interrupt can still close.
            if let Err(error) = control.control(Control::Interrupt).await
                && !*closed.borrow()
            {
                tracing::warn!(provider_turn_id, %error, "Claude did not take the interrupt");
            }
        })
        .await
        .is_ok();
        let confirmed = answered
            && tokio::time::timeout(STOP_CONFIRM_TIMEOUT, async {
                if !*closed.borrow() {
                    let _ = control.close(false).await;
                }
                let _ = closed.wait_for(|closed| *closed).await;
            })
            .await
            .is_ok();
        if !confirmed {
            tracing::warn!(
                provider_turn_id,
                "Claude did not confirm the Stop in time; killing its CLI"
            );
            self.kill_query(number).await;
        }
        Ok(Value::Null)
    }
}

/// `providerTurnPayload`.
pub(crate) fn provider_turn_payload(
    turn: &ActiveTurn,
    status: &str,
    completed_at: Option<&str>,
) -> Map<String, Value> {
    let mut payload = tern_server_provider::schema::object(json!({
        "id": turn.provider_turn_id,
        "providerThreadId": turn.provider_thread_id(),
        "nodeId": turn.root_node_id(),
        "runAttemptId": turn.input.get("attemptId").cloned().unwrap_or(Value::Null),
        "nativeTurnRef": super::text::native_ref(
            turn.native_message_cursor.as_deref().unwrap_or(&turn.native_turn_id),
            "weak",
        ),
        "ordinal": turn.provider_turn_ordinal(),
        "status": status,
        "startedAt": turn.started_at,
        "completedAt": completed_at,
    }));
    if let Some(model) = &turn.executed_model {
        payload.insert("model".into(), json!(model));
    }
    payload
}
