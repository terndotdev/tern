//! Antigravity's flavor of the ACP adapter, ported from upstream's
//! `makeAntigravityAcpAdapterFlavor` (`AntigravityAdapterV2.ts`) with `makeAntigravityAcpRuntime`
//! (`AntigravityAcpSupport.ts`) and the existing mode of tern's bridge
//! (`bridge/src/antigravityLocal.ts`): every hook calls the helpers this module's siblings port.
//!
//! A managed instance starts what the provider registry prepares (`prepareSpawn`), under its
//! lease and sign-in gate, and the registry checks the version the agent reports
//! (`startCompatible`). Either mode tells the registry of each session's start, the events it
//! watches and a sign-in the agent needs, and reads the `/goal` command and the default model
//! off its snapshot ([`super::host`]).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_acp_core::capabilities::acp_provider_capabilities;
use tern_server_acp_core::elicitation::ElicitationQuestionForm;
use tern_server_acp_core::errors::Failure;
use tern_server_acp_core::flavor::{
    AttachmentPromptInput, CommandHold, Flavor, FlavorRuntime, McpToolExposure, PermissionQuestion,
    PromptOutcomeCheck, RuntimeUpdates, SubagentStatus, SubagentUpdate, ToolCallFiles,
    TranscriptEntry, TranscriptRequest,
};
use tern_server_acp_core::model::{AcpParsedSessionEvent, AcpToolCallState, AcpToolCallStatus};
use tern_server_acp_core::policy::{AcpPermissionDisposition, AcpRuntimePolicy};
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::{
    AcpRuntime, CancelBehavior, Options, ResumeMethod, RuntimeEvent, StartResult,
};
use tern_server_provider::instructions::PULL_REQUEST_LINKING_INSTRUCTIONS;
use tern_server_provider::{custom_hooks, custom_skills};

use super::auth::{
    antigravity_stderr_handler, antigravity_stdout_filter, is_antigravity_sign_in_required_error,
};
use super::host::{AntigravityHost, PreparedSpawn, snapshot_supports_native_goals};
use super::local::{ANTIGRAVITY_DRIVER, AntigravityInstance, SetupMode, local_agy_environment};
use super::native::launches::{
    ANTIGRAVITY_SUBAGENT_BATCH_TITLE, antigravity_subagent_launches,
    describe_antigravity_subagent_launches,
};
use super::native::{AppDataDir, activity, child_work, turn_outcome};
use super::{
    ANTIGRAVITY_DEFAULT_MODEL, AntigravityReadRepair, AntigravitySignIn, AntigravitySubagentCall,
    AntigravityUpdateStepsPlans, DiskAttachments, antigravity_appends_system_prompt,
    antigravity_approval_options, antigravity_command_outlives_prompt, antigravity_model_selection,
    antigravity_own_approval_tool, antigravity_permission_disposition, antigravity_permission_mode,
    antigravity_runtime_mode_for_session_mode, antigravity_runtime_options,
    antigravity_session_meta, antigravity_session_mode, antigravity_steers_with_prompt,
    antigravity_subagent_output, antigravity_swarm_add_child_session_id,
    antigravity_swarm_add_model, antigravity_tool_outlives_prompt, build_antigravity_prompt,
    classify_antigravity_subagent_tool_call, extract_antigravity_elicitation_form,
    extract_antigravity_user_input_question, make_antigravity_user_input_response,
    normalize_antigravity_session_update, normalize_antigravity_tool_call_with,
    read_antigravity_client_text_file, read_antigravity_pre_edit_file,
};

/// `postSettleCommandHold.timeout`: agy sometimes loses the end of a background command, which
/// would hold the turn forever; this still leaves long commands room.
const COMMAND_HOLD: Duration = Duration::from_secs(30 * 60);

/// Antigravity's flavor for one instance.
pub(crate) struct Antigravity {
    instance_id: String,
    instance: AntigravityInstance,
    host: Arc<dyn AntigravityHost>,
    /// A managed instance's profile, as its first spawn reported it.
    managed_profile: Arc<Mutex<Option<PathBuf>>>,
    /// The lease of the managed runtime prepared last, whose start a sign-in failure ends.
    managed_lease: Arc<Mutex<Option<String>>>,
    /// The server's attachments folder, which the agent may read through tern.
    attachments_dir: String,
    /// `clientInfo.version`: the server's version, as upstream sends its own.
    client_version: String,
    /// [`AntigravityFlavorDriver::custom_skills_root`](super::driver::AntigravityFlavorDriver).
    custom_skills_root: Option<PathBuf>,
    /// [`AntigravityFlavorDriver::custom_hooks_root`](super::driver::AntigravityFlavorDriver).
    custom_hooks_root: Option<PathBuf>,
    /// [`AntigravityFlavorDriver::silence_limit`](super::driver::AntigravityFlavorDriver).
    silence_limit: Arc<dyn Fn() -> Duration + Send + Sync>,
    clock: turn_outcome::Clock,
}

impl Antigravity {
    pub(crate) fn new(
        instance_id: &str,
        instance: AntigravityInstance,
        host: Arc<dyn AntigravityHost>,
        attachments_dir: String,
        client_version: String,
        silence_limit: Arc<dyn Fn() -> Duration + Send + Sync>,
    ) -> Self {
        Self {
            instance_id: instance_id.to_owned(),
            instance,
            host,
            managed_profile: Arc::default(),
            managed_lease: Arc::default(),
            attachments_dir,
            client_version,
            custom_skills_root: None,
            custom_hooks_root: None,
            silence_limit,
            clock: turn_outcome::system_clock(),
        }
    }

    /// The flavor handing its sessions the skills in `root`.
    pub(crate) fn with_custom_skills(mut self, root: Option<PathBuf>) -> Self {
        self.custom_skills_root = root;
        self
    }

    pub(crate) fn with_custom_hooks(mut self, root: Option<PathBuf>) -> Self {
        self.custom_hooks_root = root;
        self
    }

    /// `profileDirectory`: the user's `GEMINI_HOME`, or the managed profile once known (before
    /// a first spawn there is nothing of the instance's to read).
    fn profile(&self) -> PathBuf {
        match self.instance.mode {
            SetupMode::Existing => self.instance.gemini_home.clone(),
            SetupMode::Managed => self
                .managed_profile
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
                .unwrap_or_default(),
        }
    }

    /// The app data folder agy keeps its sessions in: `antigravity-acp` in the profile tern
    /// manages, and `antigravity-cli` for the user's own agy, which runs without
    /// `--app-data-dir` (where the bridge reads `antigravity-acp` for everything but the prompt
    /// outcome and so finds nothing).
    fn app_data(&self) -> AppDataDir {
        match self.instance.mode {
            SetupMode::Existing => AppDataDir::Local,
            SetupMode::Managed => AppDataDir::Managed,
        }
    }

    /// A managed instance's runtime: the registry's spawn under its lease, the version check at
    /// the handshake, and the process stopped when the registry stops it.
    fn managed_runtime(
        &self,
        options: Options,
    ) -> BoxFuture<'static, Result<FlavorRuntime, AcpError>> {
        let host = self.host.clone();
        let instance_id = self.instance_id.clone();
        let client_version = self.client_version.clone();
        let profile = self.managed_profile.clone();
        let current_lease = self.managed_lease.clone();
        let thread_env = thread_environment(&options, &self.instance);
        Box::pin(async move {
            let prepared = host
                .prepare_spawn(&instance_id, &options.cwd, thread_env)
                .await?;
            *profile.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(PathBuf::from(&prepared.profile_directory));
            *current_lease.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(prepared.lease_id.clone());
            let lease = Arc::new(Lease {
                host: host.clone(),
                lease_id: prepared.lease_id.clone(),
            });
            let updates = Arc::new(AntigravityUpdates::new());
            let PreparedSpawn {
                command,
                args,
                env,
                lease_id,
                stop,
                auth_method,
                ..
            } = prepared;
            let launch = Launch {
                command,
                args,
                env,
                auth_method: Some(auth_method),
            };
            let mut options = runtime_options(options, launch, &client_version, &updates);
            options.hooks.after_initialize = Some(Arc::new(move |initialize: &Value| {
                let version = initialize["agentInfo"]["version"]
                    .as_str()
                    .map(str::to_owned);
                host.check_version(&lease_id, version)
            }));
            options.hooks.stop = stop;
            options.hooks.keep = Some(lease);
            Ok(FlavorRuntime {
                options,
                updates: Some(updates),
            })
        })
    }

    /// `antigravityClientFileRoots`.
    fn client_file_roots(&self, cwd: Option<&str>) -> Vec<String> {
        match cwd {
            Some(cwd) => vec![cwd.to_owned(), self.attachments_dir.clone()],
            None => vec![self.attachments_dir.clone()],
        }
    }
}

/// What a runtime's agent runs as, and how it signs in.
struct Launch {
    command: String,
    args: Vec<String>,
    env: HashMap<String, String>,
    /// The managed profile's sign-in method; none for the user's own agy, whose sessions never
    /// sign in ([`AntigravitySignIn::Existing`]).
    auth_method: Option<String>,
}

/// The existing mode's launch: `agy acp` with `localAgyEnvironment({ ...processEnvironment,
/// ...threadEnvironment })`, which the adapter's spawn already holds, on the user's own sign-in.
fn local_launch(options: &mut Options, command: PathBuf) -> Launch {
    Launch {
        command: command.display().to_string(),
        args: vec!["acp".to_owned()],
        env: local_agy_environment(&options.spawn.env.take().unwrap_or_default()),
        auth_method: None,
    }
}

/// The thread's variables: what the adapter's spawn adds to the instance's environment.
fn thread_environment(
    options: &Options,
    instance: &AntigravityInstance,
) -> Option<HashMap<String, String>> {
    let thread: HashMap<String, String> = options
        .spawn
        .env
        .iter()
        .flatten()
        .filter(|(key, value)| instance.environment.get(*key) != Some(value))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    (!thread.is_empty()).then_some(thread)
}

/// Ends a managed runtime's lease once the runtime is gone, as closing upstream's runtime scope
/// does.
struct Lease {
    host: Arc<dyn AntigravityHost>,
    lease_id: String,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.host.release(&self.lease_id);
    }
}

/// `makeRuntime`'s options: the adapter's, with `makeAntigravityAcpRuntime`'s over them and the
/// launch's spawn.
fn runtime_options(
    mut options: Options,
    launch: Launch,
    client_version: &str,
    updates: &Arc<AntigravityUpdates>,
) -> Options {
    let sign_in = match &launch.auth_method {
        Some(method) => AntigravitySignIn::Managed(method),
        None => AntigravitySignIn::Existing,
    };
    let antigravity = antigravity_runtime_options(
        sign_in,
        true,
        Some(&options.client_capabilities),
        client_version,
    );
    options.spawn.command = launch.command;
    options.spawn.args = launch.args;
    options.spawn.env = Some(launch.env);
    options.auth_method_id = antigravity.auth_method_id;
    options.authenticate_eagerly = antigravity.authenticate_eagerly;
    options.authenticate_on_auth_required = antigravity.authenticate_on_auth_required;
    options.resume_method = Some(ResumeMethod::Resume);
    options.cancel_behavior = CancelBehavior::WaitForPrompt;
    options.client_info = antigravity.client_info;
    options.client_capabilities = antigravity.client_capabilities;
    options.hooks.session_meta = Some(Arc::new(|initialize: &Value| {
        antigravity_session_meta(initialize, Some(PULL_REQUEST_LINKING_INSTRUCTIONS))
    }));
    options.hooks.stdout = Some(antigravity_stdout_filter());
    options.hooks.on_stderr = Some(Arc::new(antigravity_stderr_handler));
    options.hooks.transform_session_update = Some(Arc::new(normalize_antigravity_session_update));
    options.hooks.session_mode = Some(Arc::new(antigravity_session_mode));
    let reads = updates.clone();
    options.hooks.before_prompt = Some(Arc::new(move || reads.reset()));
    options
}

/// `makeAntigravityReadRepair` and `makeAntigravityUpdateStepsPlans` of one runtime: repair
/// keeps state across updates, so each runtime has its own.
pub(crate) struct AntigravityUpdates {
    state: Mutex<(AntigravityReadRepair, AntigravityUpdateStepsPlans)>,
}

impl AntigravityUpdates {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new((
                AntigravityReadRepair::new(),
                AntigravityUpdateStepsPlans::new(),
            )),
        }
    }

    /// The `prompt` wrapper's first step.
    fn reset(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .reset();
    }
}

impl RuntimeUpdates for AntigravityUpdates {
    fn update(&self, notification: Value) -> Option<Value> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (reads, plans) = &mut *state;
        plans.apply(reads.repair(notification))
    }

    fn read_attempted(&self, path: &str, served: bool) -> Option<Value> {
        let served = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .attempted(path, served)?;
        Some(json!({
            "sessionId": served.session_id,
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": served.tool_call_id,
                "status": "completed",
            },
        }))
    }
}

/// The files an update's edits name that `normalizeAntigravityToolCall` reads to place the edit:
/// a diff with no patch yet, on a call that is pending or may still be, as an update naming no
/// status keeps the call's own.
fn pending_edit_files(notification: &Value) -> Vec<String> {
    let update = &notification["update"];
    if !matches!(
        update["sessionUpdate"].as_str(),
        Some("tool_call" | "tool_call_update")
    ) || !matches!(update["status"].as_str(), None | Some("pending"))
    {
        return Vec::new();
    }
    update["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| entry["type"] == "diff" && entry.get("patch").is_none())
        .filter_map(|entry| entry["path"].as_str().map(str::to_owned))
        .collect()
}

/// `extractAntigravitySubagentUpdate`: native subagent tools report no child session ids, so
/// children stay read-only; only permission prompts carry the launch.
fn extract_subagent_update(tool_call: &AcpToolCallState) -> Option<SubagentUpdate> {
    if classify_antigravity_subagent_tool_call(tool_call, None)
        != Some(AntigravitySubagentCall::Subagent)
    {
        return None;
    }
    let status = match tool_call.status {
        Some(AcpToolCallStatus::Failed) => SubagentStatus::Failed,
        Some(AcpToolCallStatus::Pending) => SubagentStatus::Pending,
        _ => SubagentStatus::Running,
    };
    let launch = antigravity_subagent_launches(tool_call.data.get("rawInput"))
        .map(|launches| describe_antigravity_subagent_launches(&launches));
    let output = antigravity_subagent_output(tool_call);
    let prompt = launch
        .as_ref()
        .map(|launch| launch.prompt.clone())
        .or_else(|| output.clone())
        .or_else(|| tool_call.detail.clone())
        .or_else(|| tool_call.title.clone())
        .unwrap_or_else(|| ANTIGRAVITY_SUBAGENT_BATCH_TITLE.to_owned());
    let title = launch
        .and_then(|launch| launch.title)
        .unwrap_or_else(|| ANTIGRAVITY_SUBAGENT_BATCH_TITLE.to_owned());
    Some(SubagentUpdate {
        native_task_id: tool_call.tool_call_id.clone(),
        prompt,
        title: Some(title),
        model: antigravity_swarm_add_model(tool_call),
        status,
        child_session_id: antigravity_swarm_add_child_session_id(tool_call),
        result: if status == SubagentStatus::Failed {
            output
        } else {
            None
        },
        suppress_normal_tool: None,
    })
}

impl Flavor for Antigravity {
    fn driver(&self) -> &'static str {
        ANTIGRAVITY_DRIVER
    }

    fn make_runtime(
        &self,
        mut options: Options,
    ) -> BoxFuture<'static, Result<FlavorRuntime, AcpError>> {
        // Only while it holds a skill: an additional directory shows in the agent's prompt.
        if let Some(root) = self
            .custom_skills_root
            .as_ref()
            .filter(|root| custom_skills::has_skills(root))
        {
            options
                .additional_directories
                .push(root.display().to_string());
        }
        // Likewise only while it holds a hook. agy runs a workspace's hooks beside its global
        // ones, in either mode, so nothing of the user's own folder is written.
        if let Some(dir) = self
            .custom_hooks_root
            .as_deref()
            .and_then(custom_hooks::antigravity_session_dir)
        {
            options
                .additional_directories
                .push(dir.display().to_string());
        }
        if self.instance.mode == SetupMode::Managed {
            return self.managed_runtime(options);
        }
        let instance = self.instance.clone();
        let client_version = self.client_version.clone();
        Box::pin(async move {
            let command = tokio::task::spawn_blocking(move || instance.resolve_executable())
                .await
                .map_err(|_| AcpError::transport("The agy executable could not be resolved."))??;
            let launch = local_launch(&mut options, command);
            let updates = Arc::new(AntigravityUpdates::new());
            Ok(FlavorRuntime {
                options: runtime_options(options, launch, &client_version, &updates),
                updates: Some(updates),
            })
        })
    }

    fn requires_sign_in(&self, cause: &Failure) -> bool {
        matches!(cause, Failure::Acp(error) if is_antigravity_sign_in_required_error(error))
    }

    fn extract_subagent_update(&self, tool_call: &AcpToolCallState) -> Option<SubagentUpdate> {
        extract_subagent_update(tool_call)
    }

    fn reports_subagents(&self) -> bool {
        true
    }

    /// `normalizeAntigravityToolCall`, its pending edit's file read off the lock beforehand.
    fn normalize_tool_call(
        &self,
        tool_call: AcpToolCallState,
        files: ToolCallFiles<'_>,
    ) -> AcpToolCallState {
        normalize_antigravity_tool_call_with(tool_call, &|path| files.read(path))
    }

    fn tool_call_files(&self, notification: &Value) -> Vec<String> {
        pending_edit_files(notification)
    }

    fn read_tool_call_file(&self, path: &str) -> Option<String> {
        read_antigravity_pre_edit_file(path)
    }

    fn subagents_idle_on_turn_completion(&self) -> bool {
        true
    }

    fn reads_subagent_transcripts(&self) -> bool {
        true
    }

    fn read_subagent_transcript(
        &self,
        request: &TranscriptRequest,
    ) -> Result<Vec<TranscriptEntry>, String> {
        Ok(child_work::read_subagent_transcript(
            &self.profile(),
            self.app_data(),
            request,
        ))
    }

    fn defers_finalize_for_background_work(&self, _initialize: &Value) -> bool {
        true
    }

    fn reply_ends_with_usage_update(&self) -> bool {
        true
    }

    fn has_outliving_tools(&self) -> bool {
        true
    }

    fn tool_outlives_prompt(&self, tool_call: &AcpToolCallState) -> bool {
        antigravity_tool_outlives_prompt(tool_call)
    }

    fn post_settle_command_hold(&self) -> Option<CommandHold> {
        Some(CommandHold {
            timeout: COMMAND_HOLD,
        })
    }

    fn is_held_command(&self, tool_call: &AcpToolCallState) -> bool {
        antigravity_command_outlives_prompt(tool_call)
    }

    fn subagents_outliving_prompt(
        &self,
        session_id: &str,
        native_task_ids: &[String],
    ) -> Option<Vec<String>> {
        Some(activity::read_children_at_work(
            &self.profile(),
            self.app_data(),
            session_id,
            native_task_ids,
        ))
    }

    fn reports_subagents_at_work(&self) -> bool {
        true
    }

    fn has_pending_reply(&self, session_id: &str) -> Option<bool> {
        Some(activity::read_pending_reply(
            &self.profile(),
            self.app_data(),
            session_id,
        ))
    }

    fn enables_post_settle_continuation(&self, _initialize: &Value) -> bool {
        true
    }

    fn wake_on_detached_request(&self) -> bool {
        true
    }

    fn prompt_inactivity_timeout(&self) -> Option<Duration> {
        Some((self.silence_limit)())
    }

    fn harness_name(&self) -> Option<&'static str> {
        Some("Antigravity")
    }

    fn watch_prompt_outcome(&self, session_id: &str) -> Option<Arc<dyn PromptOutcomeCheck>> {
        Some(turn_outcome::watch_prompt_outcome(
            &self.profile(),
            self.app_data(),
            session_id,
            self.clock.clone(),
        ))
    }

    fn usage_limit(&self, text: &str) -> Option<Value> {
        turn_outcome::usage_limit(text, (self.clock)())
    }

    fn watch_prompt_outcome_armed(&self) -> bool {
        true
    }

    fn preserves_runtime_on_settled_interrupt(&self) -> bool {
        true
    }

    fn reads_pending_reply(&self) -> bool {
        true
    }

    fn capabilities(&self) -> Value {
        let mut capabilities = acp_provider_capabilities();
        capabilities["sessions"]["supportsModelSwitchInSession"] = json!(true);
        capabilities["sessions"]["supportsRuntimeModeSwitchInSession"] = json!(true);
        capabilities["tools"]["supportsMcpTools"] = json!(true);
        capabilities["tools"]["supportsBackgroundWait"] = json!(true);
        capabilities["subagents"]["supportsSubagents"] = json!(true);
        capabilities
    }

    /// The snapshot lists `/goal`.
    fn supports_native_goals(&self) -> Option<bool> {
        Some(snapshot_supports_native_goals(
            self.host.provider(&self.instance_id).as_ref(),
        ))
    }

    /// `onSessionEvent`: the configuration options and commands, which the registry keeps.
    fn on_session_event(&self, event: &RuntimeEvent, cwd: &str) {
        let event = match event {
            RuntimeEvent::Parsed(AcpParsedSessionEvent::ConfigOptionsUpdated {
                config_options,
                ..
            }) => json!({ "_tag": "ConfigOptionsUpdated", "configOptions": config_options }),
            RuntimeEvent::Parsed(AcpParsedSessionEvent::AvailableCommandsUpdated {
                available_commands,
                ..
            }) => json!({
                "_tag": "AvailableCommandsUpdated",
                "availableCommands": available_commands,
            }),
            _ => return,
        };
        self.host.session_event(&self.instance_id, event, cwd);
    }

    /// `onSessionStarted`, after each start the adapter makes.
    fn on_session_started(&self, started: &StartResult, cwd: &str, resumed: bool) {
        let mut encoded = json!({
            "sessionId": started.session_id,
            "initializeResult": started.initialize_result,
            "sessionSetupResult": started.session_setup_result,
        });
        if let Some(id) = &started.model_config_id {
            encoded["modelConfigId"] = json!(id);
        }
        self.host
            .session_started(&self.instance_id, encoded, cwd, resumed);
    }

    /// The `start` wrapper's tap: a start the agent needs a sign-in for tells the registry.
    fn on_start_failed(&self, error: &AcpError) {
        if is_antigravity_sign_in_required_error(error) {
            let lease = match self.instance.mode {
                SetupMode::Existing => None,
                SetupMode::Managed => self
                    .managed_lease
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone(),
            };
            self.host.auth_required(&self.instance_id, lease.as_deref());
        }
    }

    fn mcp_over_http(&self) -> bool {
        true
    }

    /// agy freezes its tools per turn, so optional tern tools run through `tool_call`.
    fn defer_mcp_tools(&self) -> Option<McpToolExposure> {
        Some(McpToolExposure::DeferredProxy)
    }

    fn session_carries_pull_request_linking(&self, initialize: &Value) -> bool {
        antigravity_appends_system_prompt(initialize)
    }

    fn supports_image_prompts(&self) -> bool {
        true
    }

    fn builds_attachment_prompt(&self) -> bool {
        true
    }

    /// `buildAntigravityPrompt` without its text block, which the session sends itself.
    fn build_attachment_prompt(
        &self,
        input: AttachmentPromptInput,
    ) -> BoxFuture<'static, Result<Vec<Value>, String>> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let resolve = input.resolve_attachment_path;
                let blocks = build_antigravity_prompt(
                    &DiskAttachments,
                    Some(&input.text),
                    &input.attachments,
                    &|attachment: &Value| resolve(attachment),
                    &input.prompt_capabilities,
                )
                .map_err(|error| error.to_string())?;
                let has_text = !tern_server_acp_core::model::js::js_trim(&input.text).is_empty();
                Ok(if has_text {
                    blocks.into_iter().skip(1).collect()
                } else {
                    blocks
                })
            })
            .await
            .map_err(|error| error.to_string())?
        })
    }

    fn reports_per_turn_prompt_usage(&self) -> bool {
        true
    }

    fn gemini_prompt_usage(&self) -> bool {
        true
    }

    fn executed_model(&self, session_id: &str) -> Option<String> {
        activity::read_executed_model(&self.profile(), self.app_data(), session_id)
    }

    fn reads_executed_model(&self) -> bool {
        true
    }

    fn applies_model_selection(&self) -> bool {
        true
    }

    /// `applyAntigravityAcpModelSelection`, with the snapshot's default model.
    fn apply_model_selection(
        &self,
        runtime: AcpRuntime,
        _setup: StartResult,
        selection: Value,
    ) -> BoxFuture<'static, Result<Option<String>, AcpError>> {
        let default_model = self.host.default_model(&self.instance_id);
        Box::pin(async move {
            let default_model = default_model.await;
            let model = selection["model"]
                .as_str()
                .filter(|model| *model != ANTIGRAVITY_DEFAULT_MODEL);
            antigravity_model_selection(&runtime.config_options(), model, default_model.as_deref())?
                .apply(&runtime)
                .await
        })
    }

    fn session_mode_for_policy(&self, policy: &Value) -> Option<String> {
        antigravity_permission_mode(policy["runtimeMode"].as_str().unwrap_or_default())
            .map(str::to_owned)
    }

    fn maps_session_modes(&self) -> bool {
        true
    }

    fn runtime_mode_for_session_mode(&self, mode_id: &str) -> Option<&'static str> {
        antigravity_runtime_mode_for_session_mode(mode_id)
    }

    fn reads_text_files(&self) -> bool {
        true
    }

    fn read_text_file(
        &self,
        request: Value,
        cwd: Option<String>,
    ) -> BoxFuture<'static, Result<Value, AcpError>> {
        let roots = self.client_file_roots(cwd.as_deref());
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                read_antigravity_client_text_file(&request, cwd.as_deref(), &roots)
            })
            .await
            .map_err(|_| AcpError::internal("Failed to read the file."))?
        })
    }

    fn permission_disposition(
        &self,
        policy: &AcpRuntimePolicy,
        request: &Value,
    ) -> AcpPermissionDisposition {
        antigravity_permission_disposition(policy, request)
    }

    fn approval_options(&self, request: &Value) -> Option<Vec<Value>> {
        Some(antigravity_approval_options(request))
    }

    fn own_approval_tool(&self, request: &Value) -> Option<String> {
        antigravity_own_approval_tool(request)
    }

    fn extract_permission_question(&self, request: &Value) -> Option<PermissionQuestion> {
        let question = extract_antigravity_user_input_question(request)?;
        let request = request.clone();
        Some(PermissionQuestion {
            question,
            respond: Box::new(move |answers| {
                make_antigravity_user_input_response(&request, answers)
            }),
        })
    }

    fn extract_elicitation_form(&self, request: &Value) -> Option<ElicitationQuestionForm> {
        extract_antigravity_elicitation_form(request)
    }

    fn steers_with_prompt(&self, initialize: &Value) -> bool {
        antigravity_steers_with_prompt(initialize)
    }
}
