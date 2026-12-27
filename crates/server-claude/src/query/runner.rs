//! Opening a query as upstream's `layerQueryRunner` does it, the part that is not the SDK's own:
//! a resumed session's history read before it opens, the environment the CLI gets, tern's and the
//! user's MCP servers sent once the CLI booted (so their credentials stay out of its arguments),
//! and what a query that ended with an error failed with.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_provider::adapter_error::Cause;
use tern_server_provider::failure::{provider_process_exit_guidance, redact_text};

use crate::pipe::{
    ClaudeSdk, Control, HistoryCall, HistoryTarget, Query, QueryCallbacks, QueryEnd, QueryStart,
    SdkError,
};

/// The variable the server's port scanner reads to tell which thread started a process
/// (`AGENT_THREAD_ENV`, `tern-server-terminals`' `process::AGENT_THREAD_ENV`).
pub const AGENT_THREAD_ENV: &str = "TERN_THREAD_ID";

/// The SDK has no deadline for a control request, and the CLI waits up to 30 seconds for each
/// MCP server.
pub const MCP_REGISTRATION_TIMEOUT: Duration = Duration::from_secs(90);

/// The SDK leaves the CLI's boot unbounded, and it takes about a minute on a host whose CPUs are
/// heavily oversubscribed.
pub const BOOT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Claude Code's refusal of bypass permissions as root, which it explains only on stderr.
pub const ROOT_REFUSAL: &str =
    "--dangerously-skip-permissions cannot be used with root/sudo privileges for security reasons";

/// Claude Code's answer to a resume whose session store is gone, as a result error and on stderr.
pub const CONVERSATION_NOT_FOUND: &str = "No conversation found with session ID:";

/// Why a query failed (`ClaudeAgentSdkQueryRunnerError`'s cause).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunnerFailure {
    /// The SDK or its pipe failed.
    Sdk(String),
    /// The CLI did not finish starting, or registering its MCP tools, in time.
    McpRegistrationTimeout { phase: &'static str },
    /// The CLI refused to run bypass permissions as root.
    RootRefusal,
    /// The session to resume is gone.
    ConversationNotFound,
    /// The CLI exited before its first message.
    StartupExit { status: String, guidance: String },
    /// The SDK's iteration threw, with its message and, when the CLI exited, its exit as
    /// `(status, errorClass)`.
    Ended {
        message: String,
        exit: Option<(String, String)>,
    },
}

/// `ClaudeAgentSdkQueryRunnerError`: a query that could not open, or that ended with an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerError {
    pub method: &'static str,
    pub failure: RunnerFailure,
}

impl RunnerError {
    pub(crate) fn sdk(method: &'static str, error: &SdkError) -> Self {
        Self {
            method,
            failure: RunnerFailure::Sdk(error.to_string()),
        }
    }

    /// A query that ended because the session to resume is gone.
    pub(crate) fn conversation_missing() -> Self {
        Self {
            method: "fromAsyncIterable",
            failure: RunnerFailure::ConversationNotFound,
        }
    }

    /// `claudeProcessExitFailure`: the failure's message and code when the CLI exited after it
    /// started.
    pub fn process_exit_failure(&self) -> Option<(String, String)> {
        match &self.failure {
            RunnerFailure::Ended {
                exit: Some((status, code)),
                ..
            } => Some((format!("{status}."), code.clone())),
            _ => None,
        }
    }

    /// The failure as a log line: its method, its kind and its text, credentials redacted, since
    /// the SDK's message for an exit carries the CLI's output.
    pub fn log_text(&self) -> String {
        let detail = match &self.failure {
            RunnerFailure::Sdk(message) => format!("the SDK failed: {message}"),
            RunnerFailure::McpRegistrationTimeout { phase } => format!("{phase} timed out"),
            RunnerFailure::RootRefusal => "Claude Code refused to run as root".to_owned(),
            RunnerFailure::ConversationNotFound => "the conversation to resume is gone".to_owned(),
            RunnerFailure::StartupExit { status, .. } => format!("{status} before it started"),
            RunnerFailure::Ended { message, .. } => message.clone(),
        };
        redact_text(&format!("{}: {detail}", self.method))
    }

    /// Whether the session to resume is gone, so the next resume starts a fresh one.
    pub fn conversation_not_found(&self) -> bool {
        self.failure == RunnerFailure::ConversationNotFound
    }

    fn cause(&self, live: bool) -> Value {
        let tagged = |tag: &str, message: String, fields: Value| {
            let mut out = Map::new();
            out.insert("_tag".into(), json!(tag));
            if let Value::Object(fields) = fields {
                out.extend(fields);
            }
            if live {
                out.insert("message".into(), json!(message));
            }
            Value::Object(out)
        };
        match &self.failure {
            RunnerFailure::Sdk(message) | RunnerFailure::Ended { message, .. } => json!(message),
            RunnerFailure::McpRegistrationTimeout { phase } => tagged(
                "ClaudeMcpRegistrationTimeoutError",
                if *phase == "initialize" {
                    "Claude timed out while starting up. Retry the turn; if it keeps failing, check Claude and the server logs."
                } else {
                    "Claude timed out while registering its MCP tools. Retry the turn; if it keeps failing, check Claude and the server logs."
                }
                .to_owned(),
                json!({ "phase": phase }),
            ),
            RunnerFailure::RootRefusal => tagged(
                "ClaudeCodeRootRefusalError",
                format!("Claude Code exited before it started: {ROOT_REFUSAL}"),
                json!({}),
            ),
            RunnerFailure::ConversationNotFound => tagged(
                "ClaudeConversationNotFoundError",
                "Claude Code could not find this conversation to resume. Send the message again to continue in a new Claude session with this thread's history.".to_owned(),
                json!({}),
            ),
            RunnerFailure::StartupExit { status, guidance } => tagged(
                "ClaudeCodeStartupExitError",
                format!("{status} before it started. {guidance}"),
                json!({ "status": status, "guidance": guidance }),
            ),
        }
    }
}

impl Cause for RunnerError {
    fn encode(&self) -> Value {
        json!({
            "_tag": "ClaudeAgentSdkQueryRunnerError",
            "method": self.method,
            "cause": self.cause(false),
        })
    }

    fn live(&self) -> Value {
        json!({
            "_tag": "ClaudeAgentSdkQueryRunnerError",
            "method": self.method,
            "cause": self.cause(true),
            "message": "Claude Agent SDK query failed.",
        })
    }
}

/// `claudeHistoryEndsOnFailedRequest`: the placeholder reply the CLI records for a failed
/// request.
pub fn history_ends_on_failed_request(messages: &[Value]) -> bool {
    messages.last().is_some_and(|last| {
        last["type"] == "assistant" && last["message"]["model"] == "<synthetic>"
    })
}

/// `claudeMessagesBeforeTrailingAborts`: Claude's reply-on-resume drops the abort rows a Stop
/// left before it reads the saved history.
fn messages_before_trailing_aborts(messages: &[Value]) -> usize {
    let mut end = messages.len();
    let mut tool_interrupted = false;
    while end > 0 {
        let message = &messages[end - 1];
        let content = &message["message"]["content"];
        let blocks = match content {
            Value::String(text) => vec![json!({ "type": "text", "text": text })],
            Value::Array(blocks) => blocks.clone(),
            _ => Vec::new(),
        };
        if message["type"] != "user" || blocks.is_empty() {
            break;
        }
        let interrupted = |block: &Value| {
            block["type"] == "text"
                && matches!(
                    block["text"].as_str(),
                    Some(
                        "[Request interrupted by user]"
                            | "[Request interrupted by user for tool use]"
                    )
                )
        };
        if blocks.iter().all(interrupted) {
            tool_interrupted |= blocks
                .iter()
                .any(|block| block["text"] == "[Request interrupted by user for tool use]");
            end -= 1;
            continue;
        }
        let refused_tool = |block: &Value| {
            block["type"] == "tool_result"
                && block["is_error"] == true
                && block["content"].as_str().is_some_and(|content| {
                    content.starts_with("The user doesn't want to proceed with this tool use.")
                })
        };
        if tool_interrupted && blocks.iter().all(refused_tool) {
            end -= 1;
            continue;
        }
        break;
    }
    end
}

/// `claudeResumeSessionAt`: where a resume picks up, behind the rows a Stop left.
pub fn resume_session_at(messages: &[Value]) -> Option<String> {
    let end = messages_before_trailing_aborts(messages);
    if end == messages.len() {
        return None;
    }
    messages
        .get(end.checked_sub(1)?)
        .and_then(|message| message["uuid"].as_str())
        .map(str::to_owned)
}

/// Told each step of a query's start the person waits on: `Some("mcp")` while the CLI registers
/// its MCP servers, `None` once that step is over (`onStartupPhase`).
pub type StartupPhase = Arc<dyn Fn(Option<&'static str>) + Send + Sync>;

/// What a query is opened with.
#[derive(Clone)]
pub struct OpenRequest {
    pub thread_id: String,
    /// The options, with `mcpServers` among them; they are sent once the CLI booted.
    pub start: QueryStart,
    /// The turn resumes an interrupted turn of the session.
    pub resume: bool,
    pub on_startup_phase: Option<StartupPhase>,
}

/// The environment the CLI runs with (`queryOptions.env` in upstream's runner).
fn query_env(options: &Map<String, Value>, thread_id: &str, resumes_interrupted: bool) -> Value {
    let mut env = options
        .get("env")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(|| {
            std::env::vars()
                .map(|(name, value)| (name, Value::String(value)))
                .collect()
        });
    // The CLI would rerun a failed request by itself, then run the resume prompt as a second
    // turn.
    if resumes_interrupted {
        env.insert("CLAUDE_CODE_RESUME_INTERRUPTED_TURN".into(), json!("1"));
        env.insert("CLAUDE_CODE_RESUME_REASON".into(), json!("user_resume"));
    }
    // Jobs the agent starts inherit the thread, so port discovery can attribute their servers.
    env.insert(AGENT_THREAD_ENV.into(), json!(thread_id));
    Value::Object(env)
}

/// Opens a query, sends its MCP servers once the CLI booted, and on a timeout there retries
/// once: a fresh session under a new id, since a fresh id may already have a transcript.
pub async fn open(
    sdk: &Arc<dyn ClaudeSdk>,
    callbacks: Arc<dyn QueryCallbacks>,
    request: OpenRequest,
) -> Result<Query, RunnerError> {
    match open_once(sdk, callbacks.clone(), &request).await {
        Err(RunnerError {
            failure: RunnerFailure::McpRegistrationTimeout { .. },
            ..
        }) => {
            let mut retry = request.clone();
            if !retry.start.options.contains_key("resume") {
                retry
                    .start
                    .options
                    .insert("sessionId".into(), json!(uuid::Uuid::new_v4().to_string()));
            }
            open_once(sdk, callbacks, &retry).await
        }
        opened => opened,
    }
}

async fn open_once(
    sdk: &Arc<dyn ClaudeSdk>,
    callbacks: Arc<dyn QueryCallbacks>,
    request: &OpenRequest,
) -> Result<Query, RunnerError> {
    let mut options = request.start.options.clone();
    let mcp_servers = options.remove("mcpServers");
    let mut resumes_interrupted = false;
    if request.resume
        && let Some(session_id) = options.get("resume").and_then(Value::as_str)
    {
        let target = HistoryTarget {
            session_id: session_id.to_owned(),
            dir: options
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::to_owned),
            config_dir: options
                .get("env")
                .and_then(|env| env.get("CLAUDE_CONFIG_DIR"))
                .and_then(Value::as_str)
                .map(str::to_owned),
        };
        let messages = sdk
            .history(HistoryCall::Messages, target)
            .await
            .map_err(|error| RunnerError::sdk("getSessionMessages", &error))?;
        let messages = messages.as_array().cloned().unwrap_or_default();
        let boundary = match options.get("resumeSessionAt").and_then(Value::as_str) {
            None => messages.len(),
            Some(at) => messages
                .iter()
                .position(|message| message["uuid"] == at)
                .map_or(0, |index| index + 1),
        };
        let history = &messages[..boundary];
        resumes_interrupted = !history_ends_on_failed_request(history);
        if let Some(at) = resume_session_at(history) {
            options.insert("resumeSessionAt".into(), json!(at));
        }
    }
    let env = query_env(&options, &request.thread_id, resumes_interrupted);
    options.insert("env".into(), env);
    let query = sdk
        .start(
            QueryStart {
                options,
                callbacks: request.start.callbacks,
                hooks: request.start.hooks.clone(),
            },
            callbacks,
        )
        .await
        .map_err(|error| RunnerError::sdk("query", &error))?;
    let Some(servers) = mcp_servers else {
        return Ok(query);
    };
    match register_mcp_servers(&query, servers, request.on_startup_phase.as_ref()).await {
        Ok(()) => Ok(query),
        Err(error) => {
            // The SDK's disposal can return before the CLI exits; wait for it, so the old CLI
            // cannot take the retried prompt.
            let _ = tokio::time::timeout(Duration::from_secs(10), query.control.close(true)).await;
            Err(error)
        }
    }
}

async fn register_mcp_servers(
    query: &Query,
    servers: Value,
    on_startup_phase: Option<&StartupPhase>,
) -> Result<(), RunnerError> {
    let timed_out = |phase: &'static str| RunnerError {
        method: phase,
        failure: RunnerFailure::McpRegistrationTimeout { phase },
    };
    // A failed initialization surfaces on the message stream; only its deadline fails here.
    if tokio::time::timeout(
        BOOT_TIMEOUT,
        query.control.control(Control::InitializationResult),
    )
    .await
    .is_err()
    {
        tracing::warn!("Claude did not finish starting up in time");
        return Err(timed_out("initialize"));
    }
    if let Some(report) = on_startup_phase {
        report(Some("mcp"));
    }
    let registered = tokio::time::timeout(
        MCP_REGISTRATION_TIMEOUT,
        query
            .control
            .control(Control::SetMcpServers(servers.clone())),
    )
    .await;
    // A timed-out registration reopens the CLI, which boots before it registers again.
    if let Some(report) = on_startup_phase {
        report(None);
    }
    match registered {
        Err(_) => {
            tracing::warn!("Claude did not register its MCP servers in time");
            Err(timed_out("setMcpServers"))
        }
        Ok(answer) => {
            // Errors can echo headers, so only the servers' names are logged.
            let failed: Vec<String> = match answer {
                Ok(result) => result["errors"]
                    .as_object()
                    .map(|errors| errors.keys().cloned().collect())
                    .unwrap_or_default(),
                Err(_) => servers
                    .as_object()
                    .map(|servers| servers.keys().cloned().collect())
                    .unwrap_or_default(),
            };
            if !failed.is_empty() {
                tracing::warn!(servers = ?failed, "Claude could not reach some MCP servers");
            }
            Ok(())
        }
    }
}

/// How a query ended, as the session reads it.
pub struct EndClassifier {
    /// The query reported a message, so its stderr is no longer its own explanation.
    pub answered: bool,
    /// A result said the session to resume is gone.
    pub conversation_missing: bool,
}

impl EndClassifier {
    pub fn new() -> Self {
        Self {
            answered: false,
            conversation_missing: false,
        }
    }

    /// Notes a message the query reported.
    pub fn saw(&mut self, message: &Value) {
        self.answered = true;
        if message["type"] == "result"
            && message["subtype"] != "success"
            && message["errors"].as_array().is_some_and(|errors| {
                errors
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|error| error.starts_with(CONVERSATION_NOT_FOUND))
            })
        {
            self.conversation_missing = true;
        }
    }

    /// What the query failed with, `None` when it ended cleanly. Only a CLI that fails before
    /// its first message explains itself on stderr; the known root refusal becomes its own
    /// failure, and any other stderr can hold private text, so it stays out of the failure.
    pub fn failure(&self, end: &QueryEnd) -> Option<RunnerError> {
        let error = end.error.as_ref()?;
        let stderr = if self.answered {
            ""
        } else {
            end.stderr.as_deref().unwrap_or_default()
        };
        let startup_exit = (!self.answered)
            .then(|| {
                process_exit(
                    error.error_class.as_deref(),
                    error.telemetry_message.as_deref(),
                )
            })
            .flatten();
        if let Some(status) = &startup_exit {
            // The turn's failure leaves this output out, so the log is where it is kept, its
            // credentials redacted.
            let stderr = redact_text(stderr);
            tracing::warn!(status, stderr, "Claude Code exited before it started");
        }
        let failure = if !self.answered && stderr.contains(ROOT_REFUSAL) {
            RunnerFailure::RootRefusal
        } else if self.conversation_missing
            || (!self.answered && stderr.contains(CONVERSATION_NOT_FOUND))
        {
            RunnerFailure::ConversationNotFound
        } else if let Some(status) = startup_exit {
            RunnerFailure::StartupExit {
                status,
                guidance: provider_process_exit_guidance(Some(&json!(stderr))).to_owned(),
            }
        } else {
            RunnerFailure::Ended {
                message: error.message.clone(),
                exit: process_exit(
                    error.error_class.as_deref(),
                    error.telemetry_message.as_deref(),
                )
                .zip(error.error_class.clone()),
            }
        };
        Some(RunnerError {
            method: "fromAsyncIterable",
            failure,
        })
    }
}

impl Default for EndClassifier {
    fn default() -> Self {
        Self::new()
    }
}

/// `claudeProcessExit`: the CLI's own exit, as the SDK reports it apart from its stderr.
pub fn process_exit(error_class: Option<&str>, telemetry_message: Option<&str>) -> Option<String> {
    matches!(
        error_class,
        Some("process_killed_by_signal" | "process_exited_nonzero")
    )
    .then(|| telemetry_message.map(str::to_owned))
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipe::QueryFailure;

    fn user(text: &str) -> Value {
        json!({ "type": "user", "uuid": text, "message": { "content": text } })
    }

    #[test]
    fn a_resume_picks_up_behind_the_rows_a_stop_left() {
        let messages = vec![
            json!({ "type": "assistant", "uuid": "a1", "message": { "content": [] } }),
            json!({ "type": "user", "uuid": "u2", "message": { "content": [{ "type": "tool_result", "is_error": true, "content": "The user doesn't want to proceed with this tool use. x" }] } }),
            user("[Request interrupted by user for tool use]"),
        ];
        assert_eq!(resume_session_at(&messages).as_deref(), Some("a1"));
        assert_eq!(resume_session_at(&messages[..1]), None);
        assert!(!history_ends_on_failed_request(&messages));
        let failed = [json!({ "type": "assistant", "message": { "model": "<synthetic>" } })];
        assert!(history_ends_on_failed_request(&failed));
    }

    #[test]
    fn an_early_exit_is_explained_without_its_output() {
        let end = |error_class: Option<&str>, stderr: &str| QueryEnd {
            error: Some(QueryFailure {
                message: format!("Claude Code process exited with code 1\n{stderr}"),
                error_class: error_class.map(str::to_owned),
                telemetry_message: Some("Claude Code process exited with code 1".into()),
            }),
            stderr: Some(stderr.to_owned()),
        };
        let fresh = EndClassifier::new();
        let failure = fresh
            .failure(&end(Some("process_exited_nonzero"), "secret output"))
            .unwrap();
        assert_eq!(
            failure.failure,
            RunnerFailure::StartupExit {
                status: "Claude Code process exited with code 1".into(),
                guidance: "Check the server logs for the provider's output, then retry the turn."
                    .into(),
            }
        );
        assert!(!failure.encode().to_string().contains("secret output"));
        // The SDK's exit message carries the CLI's output; a log line keeps no credential of it.
        let later = EndClassifier {
            answered: true,
            conversation_missing: false,
        }
        .failure(&end(
            Some("process_exited_nonzero"),
            "Authorization: Bearer sk-ant-secret-token",
        ))
        .unwrap();
        assert!(!later.log_text().contains("sk-ant-secret-token"));
        assert_eq!(
            fresh.failure(&end(None, ROOT_REFUSAL)).unwrap().failure,
            RunnerFailure::RootRefusal
        );
        let mut answered = EndClassifier::new();
        answered.saw(&json!({ "type": "result", "subtype": "error_during_execution", "errors": ["No conversation found with session ID: x"] }));
        assert!(
            answered
                .failure(&end(None, ""))
                .unwrap()
                .conversation_not_found()
        );
        assert!(answered.failure(&QueryEnd::default()).is_none());
    }
}
