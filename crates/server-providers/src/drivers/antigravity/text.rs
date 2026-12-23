//! Antigravity's text generation (`AntigravityTextGeneration.ts`): a throwaway agy session in a
//! temporary folder, managed or the user's own, that may only answer. Every tool, permission,
//! question, file, terminal and extension request is refused and fails the generation, and so
//! does tool work it reports; only its own session's text counts, up to 128,000 characters. The
//! session's files are removed after, and a folder agy wrote more than its empty skill folders
//! into fails it too.

use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{Map, Value, json};
use tern_server_acp_antigravity::auth::{
    ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE, is_antigravity_sign_in_required_error,
};
use tern_server_acp_antigravity::{antigravity_model_selection, antigravity_thinking_config};
use tern_server_acp_core::model::collect_session_config_option_values;
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::config::{ConfigValue, WriteOptions};
use tern_server_acp_core::runtime::prompt::PromptHooks;
use tern_server_acp_core::runtime::{AcpRuntime, ClientHandler, RuntimeEvent};
use tern_server_text_generation::{Operation, Runner, TextGenerationError};
use tern_server_wire::schema::{js_trim, utf16_len};
use tokio::sync::watch;

use super::catalog::{Purpose, disposable_with};
use super::sessions::Failure;
use super::{AntigravityInstance, Core, LOCAL_SIGN_IN, text_generation_available};
use crate::auth::flow::Stop;

const TIMEOUT: Duration = Duration::from_secs(180);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_OUTPUT_UNITS: usize = 128_000;

const FAILED: &str = "Antigravity text generation failed.";
const UNAVAILABLE: &str = "Antigravity text generation is unavailable for profiles with global hooks or MCP configuration. Select another system model.";
const TOOL_REQUESTED: &str = "Antigravity text generation requested a tool or user input.";
const PERMISSION_REQUESTED: &str =
    "Antigravity text generation requested a tool permission or user input.";
const INPUT_REQUESTED: &str = "Antigravity text generation requested user input.";
const TOOL_WORK: &str = "Antigravity attempted tool work during text generation.";
const OUTPUT_LIMIT: &str = "Antigravity text generation exceeded the output limit.";
const TOOLS_DISABLED: &str = "Tools and user input are disabled for text generation.";

/// The requests that ask for a file, a terminal or a tool.
const TOOL_METHODS: [&str; 7] = [
    "fs/read_text_file",
    "fs/write_text_file",
    "terminal/create",
    "terminal/output",
    "terminal/wait_for_exit",
    "terminal/kill",
    "terminal/release",
];

impl AntigravityInstance {
    /// The runner of a text generation for `selection`, holding `guard` (the installation gate)
    /// until it ends.
    pub fn text_runner(&self, selection: Value, guard: Option<Box<dyn Send>>) -> Box<dyn Runner> {
        Box::new(TextRunner {
            core: self.core.clone(),
            selection,
            _guard: guard,
        })
    }
}

struct TextRunner {
    core: Arc<Core>,
    selection: Value,
    _guard: Option<Box<dyn Send>>,
}

impl Runner for TextRunner {
    fn label(&self) -> &'static str {
        "Antigravity"
    }

    fn run(
        self: Box<Self>,
        operation: Operation,
        prompt: String,
    ) -> BoxFuture<'static, Result<String, TextGenerationError>> {
        Box::pin(async move {
            let result = run(&self.core, operation, self.selection.clone(), prompt).await;
            drop(self);
            result
        })
    }
}

/// `runAntigravityJson` up to the decode: under the sign-in gate (`withProcess`) for a managed
/// instance, in 180 seconds.
async fn run(
    core: &Arc<Core>,
    operation: Operation,
    selection: Value,
    prompt: String,
) -> Result<String, TextGenerationError> {
    // Registered before the work starts, so a sign-in that begins meanwhile stops it.
    let running: Arc<OnceLock<tokio::task::AbortHandle>> = Arc::default();
    let stop: Stop = {
        let running = running.clone();
        Arc::new(move || {
            if let Some(work) = running.get() {
                work.abort();
            }
            Box::pin(async {})
        })
    };
    let _admitted = core.admit(stop).map_err(|detail| operation.error(detail))?;
    let mut work = tokio::spawn(helper(core.clone(), operation, selection, prompt));
    let _ = running.set(work.abort_handle());
    match tokio::time::timeout(TIMEOUT, &mut work).await {
        Err(_) => {
            // The work stops where it waits, and its runtime is closed as it drops.
            work.abort();
            Err(operation.error("Antigravity text generation timed out."))
        }
        Ok(Err(_)) => Err(operation.error(FAILED)),
        Ok(Ok(result)) => result,
    }
}

/// Why the run failed, before it is said in words.
enum Fail {
    Text(TextGenerationError),
    Acp(AcpError),
}

impl From<TextGenerationError> for Fail {
    fn from(error: TextGenerationError) -> Self {
        Self::Text(error)
    }
}

async fn helper(
    core: Arc<Core>,
    operation: Operation,
    selection: Value,
    prompt: String,
) -> Result<String, TextGenerationError> {
    let profile = core.profile_directory().to_path_buf();
    let available = tokio::task::spawn_blocking(move || text_generation_available(&profile))
        .await
        .unwrap_or(false);
    if !available {
        return Err(operation.error(UNAVAILABLE));
    }
    let state = Arc::new(TextState::new(operation));
    let mut disposable = disposable_with(&core, None, Purpose::Text, state.clone())
        .await
        .map_err(|failure| failure_error(operation, core.managed(), failure))?;
    let events = disposable
        .events
        .take()
        .map(|events| tokio::spawn(acknowledge(events)));
    let started = match disposable.start().await {
        Ok(started) => Ok(started),
        Err(Failure::Acp(error)) if is_antigravity_sign_in_required_error(&error) => {
            if core.managed() {
                core.clear_account();
            } else {
                core.local_signed_out();
            }
            Err(Failure::Acp(error))
        }
        Err(failure) => Err(failure),
    };
    let result = match started {
        Err(failure) => Err(failure_error(operation, core.managed(), failure)),
        Ok(started) => {
            let default_model = core.default_model();
            generate(
                &disposable.runtime,
                &state,
                &started.session_id,
                &selection,
                default_model.as_deref(),
                &prompt,
            )
            .await
            .map_err(|fail| match fail {
                Fail::Text(error) => error,
                Fail::Acp(error) => acp_error(operation, core.managed(), &error),
            })
        }
    };
    disposable.stop_agent().await;
    if let Some(events) = events {
        events.abort();
    }
    let checked = match result {
        Err(error) => Err(error),
        Ok(raw) => {
            let cwd = disposable.cwd().map(std::path::Path::to_path_buf);
            let clean = match cwd {
                Some(cwd) => tokio::task::spawn_blocking(move || only_runtime_directories(&cwd))
                    .await
                    .unwrap_or(false),
                None => false,
            };
            if !clean {
                Err(operation.error("Antigravity wrote files during text generation."))
            } else if raw.is_empty() {
                Err(operation.error("Antigravity returned empty text generation output."))
            } else {
                Ok(raw)
            }
        }
    };
    disposable.close().await;
    checked
}

/// Acknowledges the runtime's barriers, as upstream's event stream does; nothing else of the
/// events matters here.
async fn acknowledge(mut events: tokio::sync::mpsc::UnboundedReceiver<RuntimeEvent>) {
    while let Some(event) = events.recv().await {
        if let RuntimeEvent::Barrier(acknowledge) = event {
            let _ = acknowledge.send(());
        }
    }
}

/// A failed start, as upstream's error mapping says it.
fn failure_error(operation: Operation, managed: bool, failure: Failure) -> TextGenerationError {
    match failure {
        Failure::Setup { detail, .. } => operation.error(detail),
        Failure::Refused(_) => operation.error(FAILED),
        Failure::Acp(error) => acp_error(operation, managed, &error),
    }
}

/// A sign-in agy asks for is made in the provider's settings for a managed instance, and with
/// `agy acp --login` in a terminal for the user's own agy.
fn acp_error(operation: Operation, managed: bool, error: &AcpError) -> TextGenerationError {
    if !is_antigravity_sign_in_required_error(error) {
        operation.error(FAILED)
    } else if managed {
        operation.error(ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE)
    } else {
        operation.error(LOCAL_SIGN_IN)
    }
}

/// `isUUID(4)`.
fn is_native_session_id(id: &str) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed UUID pattern uses valid hexadecimal ranges, small exact counts, literal separators and version and variant fields between anchors"
    )]
    static UUID: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("(?i)^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
            .expect("a valid regex")
    });
    UUID.is_match(id)
}

/// The session's part of the run: its mode and model, the prompt, and the text it answered.
async fn generate(
    runtime: &AcpRuntime,
    state: &TextState,
    session_id: &str,
    selection: &Value,
    default_model: Option<&str>,
    prompt: &str,
) -> Result<String, Fail> {
    let operation = state.operation;
    state.lock().session_id = Some(session_id.to_owned());
    if !is_native_session_id(session_id) {
        return Err(operation
            .error("Antigravity returned an invalid text helper session ID.")
            .into());
    }
    runtime.set_mode("default").await.map_err(Fail::Acp)?;
    select_model(runtime, selection, default_model)
        .await
        .map_err(|_| {
            operation.error("Could not select the Antigravity model for text generation.")
        })?;
    select_thinking(runtime, selection)
        .await
        .map_err(Fail::Acp)?;
    let text = [
        "Use only the input below. Do not use tools, read or write files, run commands, or ask questions.",
        "Return only the requested JSON object.",
        "",
        prompt,
    ]
    .join("\n");
    let mut payload = Map::new();
    payload.insert("prompt".into(), json!([{ "type": "text", "text": text }]));
    let mut rejected = state.rejected.subscribe();
    let answer = tokio::select! {
        answer = runtime.prompt(payload, PromptHooks::default()) => answer,
        _ = async { rejected.wait_for(Option::is_some).await.is_ok() } => {
            let _ = tokio::time::timeout(CANCEL_TIMEOUT, runtime.cancel()).await;
            return Err(state.rejection().unwrap_or_else(|| operation.error(FAILED)).into());
        }
    };
    if let Some(rejection) = state.rejection() {
        return Err(rejection.into());
    }
    let answer = answer.map_err(Fail::Acp)?;
    if answer["stopReason"] == "cancelled" {
        return Err(operation
            .error("Antigravity text generation was cancelled.")
            .into());
    }
    Ok(js_trim(&state.lock().output).to_owned())
}

/// `applyAntigravityAcpModelSelection` with the catalog's default model.
async fn select_model(
    runtime: &AcpRuntime,
    selection: &Value,
    default_model: Option<&str>,
) -> Result<(), AcpError> {
    antigravity_model_selection(
        &runtime.config_options(),
        selection["model"].as_str(),
        default_model,
    )?
    .apply(runtime)
    .await
    .map(drop)
}

/// The selection's thinking level, when the session offers it and it differs; a level the agent
/// refuses as invalid is skipped.
async fn select_thinking(runtime: &AcpRuntime, selection: &Value) -> Result<(), AcpError> {
    let Some(saved) = selection["options"]
        .as_array()
        .filter(|saved| !saved.is_empty())
    else {
        return Ok(());
    };
    let config = runtime.config_options();
    let Some(thinking) = antigravity_thinking_config(Some(&config)) else {
        return Ok(());
    };
    let Some(id) = thinking["id"].as_str() else {
        return Ok(());
    };
    let Some(chosen) = saved
        .iter()
        .find(|option| option["id"] == id)
        .and_then(|option| option["value"].as_str())
    else {
        return Ok(());
    };
    if thinking["currentValue"] == chosen
        || !collect_session_config_option_values(thinking)
            .iter()
            .any(|value| value == chosen)
    {
        return Ok(());
    }
    match runtime
        .set_config_option(
            id,
            ConfigValue::Text(chosen.to_owned()),
            WriteOptions::default(),
        )
        .await
    {
        Err(AcpError::Request { code: -32602, .. }) => {
            tracing::debug!(
                option = id,
                value = chosen,
                "Antigravity rejected the saved thinking level"
            );
            Ok(())
        }
        other => other.map(|_| ()),
    }
}

/// `hasOnlyRuntimeDirectories`: `cwd` holds nothing but the empty skill folders ACP makes before
/// the first prompt, none of them a link.
fn only_runtime_directories(cwd: &std::path::Path) -> bool {
    let Ok(root) = tern_server_paths::canonicalize(cwd) else {
        return false;
    };
    let allowed = [
        root.join(".agents"),
        root.join(".agents").join("skills"),
        root.join(".gemini"),
        root.join(".gemini").join("skills"),
    ];
    let mut directories = vec![root];
    while let Some(directory) = directories.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            return false;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return false;
            };
            let path = entry.path();
            let real = tern_server_paths::canonicalize(&path).ok();
            let is_directory = std::fs::metadata(&path).is_ok_and(|info| info.is_dir());
            if !allowed.contains(&path) || real.as_ref() != Some(&path) || !is_directory {
                return false;
            }
            directories.push(path);
        }
    }
    true
}

/// What the run's agent sent, and the first refusal.
struct TextState {
    operation: Operation,
    inner: Mutex<Collected>,
    rejected: watch::Sender<Option<TextGenerationError>>,
}

#[derive(Default)]
struct Collected {
    session_id: Option<String>,
    output: String,
    output_units: usize,
}

impl TextState {
    fn new(operation: Operation) -> Self {
        Self {
            operation,
            inner: Mutex::default(),
            rejected: watch::channel(None).0,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Collected> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Fails the generation with `detail`, unless it failed already.
    fn reject(&self, detail: &str) {
        let error = self.operation.error(detail);
        self.rejected.send_if_modified(|rejected| {
            if rejected.is_some() {
                return false;
            }
            *rejected = Some(error);
            true
        });
    }

    fn rejection(&self) -> Option<TextGenerationError> {
        self.rejected.borrow().clone()
    }
}

impl ClientHandler for TextState {
    fn request(
        &self,
        _request_id: String,
        method: String,
        _params: Value,
    ) -> BoxFuture<'static, Result<Value, AcpError>> {
        let answer = match method.as_str() {
            "session/request_permission" => {
                self.reject(PERMISSION_REQUESTED);
                Ok(json!({ "outcome": { "outcome": "cancelled" } }))
            }
            "elicitation/create" => {
                self.reject(INPUT_REQUESTED);
                Ok(json!({ "action": "decline" }))
            }
            method if TOOL_METHODS.contains(&method) || method.starts_with('_') => {
                self.reject(TOOL_REQUESTED);
                Err(AcpError::code(-32601, TOOLS_DISABLED))
            }
            method => Err(AcpError::method_not_found(method)),
        };
        Box::pin(async move { answer })
    }

    fn session_update(&self, notification: Value) -> BoxFuture<'static, ()> {
        let update = &notification["update"];
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if kind == "tool_call" || kind == "tool_call_update" {
            self.reject(TOOL_WORK);
            return Box::pin(async {});
        }
        let text = update["content"]["text"].as_str();
        let mut collected = self.lock();
        let ours = collected.session_id.is_some()
            && notification["sessionId"].as_str() == collected.session_id.as_deref();
        if let Some(text) = text.filter(|_| {
            ours && kind == "agent_message_chunk" && update["content"]["type"] == "text"
        }) {
            let units = utf16_len(text);
            if collected.output_units + units > MAX_OUTPUT_UNITS {
                drop(collected);
                self.reject(OUTPUT_LIMIT);
            } else {
                collected.output.push_str(text);
                collected.output_units += units;
            }
        }
        Box::pin(async {})
    }
}

#[cfg(test)]
#[test]
fn fixed_regex_recognizes_only_complete_version_four_session_ids() {
    for variant in ['8', '9', 'a', 'B'] {
        let id = format!("Ab012345-cDEF-4aBc-{variant}123-0123456789Ab");
        assert!(is_native_session_id(&id), "{id}");
    }
    for id in [
        "ab012345-cdef-5abc-8123-0123456789ab",
        "ab012345-cdef-4abc-c123-0123456789ab",
        "ab012345-cdef-4abc-8123-0123456789ag",
        "ab012345-cdef-4abc-8123-0123456789a",
        "ab012345_cdef-4abc-8123-0123456789ab",
        " ab012345-cdef-4abc-8123-0123456789ab",
        "ab012345-cdef-4abc-8123-0123456789ab\n",
    ] {
        assert!(!is_native_session_id(id), "{id}");
    }
}

#[cfg(test)]
mod tests;
