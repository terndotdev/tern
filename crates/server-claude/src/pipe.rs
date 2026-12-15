//! The pipe to the Claude agent SDK: what the adapter asks of the SDK and what the SDK reports,
//! with the Node program that runs it (`bridge/src/claude`) behind [`node::NodePipe`].
//!
//! Node owns `query()`, its prompt queue and controls, the SDK's session file functions and
//! `resolveSettings`, and nothing else (`docs/bridge-to-rust.md`, "Where the Node adapter's
//! protocol ends"). Every option is built here and every message is read here.
//!
//! - [`ClaudeSdk`]: starting a query, probing the CLI, reading settings and session files.
//! - [`Query`]: one running query, its events and its [`QueryControl`].
//! - [`QueryCallbacks`]: what the SDK asks of the query's owner (`canUseTool`, elicitations,
//!   user dialogs, hooks) and the CLI's process id before it runs.

pub mod node;

#[cfg(any(test, feature = "testing"))]
pub mod fake;

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

/// The protocol the adapter and its Node program speak (`CLAUDE_PROTOCOL_VERSION` in
/// `bridge/src/claude/protocol.ts`). Bump both with any change to a method, its params or its
/// answer.
pub const PROTOCOL_VERSION: u64 = 3;

/// The error a call that needs the SDK answers with while it is not installed
/// (`ErrorCode.sdkMissing` in `bridge/src/protocol.ts`).
pub const SDK_MISSING: i64 = -32010;

/// The methods, by side.
pub mod method {
    /// Requests the adapter sends.
    pub const INITIALIZE: &str = "initialize";
    pub const SHUTDOWN: &str = "shutdown";
    pub const PROBE: &str = "claude.probe";
    pub const SETTINGS: &str = "claude.settings";
    pub const QUERY_START: &str = "query.start";
    pub const QUERY_INPUT: &str = "query.input";
    pub const QUERY_CONTROL: &str = "query.control";
    pub const QUERY_CLOSE: &str = "query.close";
    pub const SESSION_MESSAGES: &str = "sessions.messages";
    pub const SESSION_FORK: &str = "sessions.fork";
    pub const SUBAGENT_MESSAGES: &str = "sessions.subagentMessages";

    /// Notifications the Node program sends.
    pub const MESSAGE: &str = "query.message";
    pub const ENDED: &str = "query.ended";

    /// Requests the Node program sends.
    pub const SPAWNED: &str = "query.spawned";
    pub const CAN_USE_TOOL: &str = "query.canUseTool";
    pub const ELICITATION: &str = "query.elicitation";
    pub const USER_DIALOG: &str = "query.userDialog";
    pub const HOOK: &str = "query.hook";
}

/// Why the SDK did not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SdkError {
    /// The Node program could not be started, or speaks another protocol.
    Unavailable(String),
    /// The call needs the Claude Agent SDK, which is not installed ([`crate::sdk`]).
    Missing,
    /// The call reached the SDK and failed, with its message.
    Failed {
        method: &'static str,
        message: String,
    },
    /// The query is not running (it ended, or was never started).
    NotRunning,
    /// The pipe closed before the answer came.
    Closed,
}

impl std::fmt::Display for SdkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(reason) => write!(f, "Claude's adapter is not available: {reason}"),
            Self::Missing => f.write_str(SDK_MISSING_MESSAGE),
            Self::Failed { method, message } => write!(f, "{method} failed: {message}"),
            Self::NotRunning => f.write_str("the Claude query is not running"),
            Self::Closed => f.write_str("Claude's adapter stopped before it answered"),
        }
    }
}

impl std::error::Error for SdkError {}

/// What a call that needs the SDK says while it is not installed.
pub const SDK_MISSING_MESSAGE: &str =
    "The Claude Agent SDK is not installed. Install it from Claude Code in tern's settings.";

/// An answer from the SDK.
pub type SdkAnswer<T = Value> = BoxFuture<'static, Result<T, SdkError>>;

/// Which of the SDK's callbacks a query installs. Each becomes a request to the query's
/// [`QueryCallbacks`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Callbacks {
    pub can_use_tool: bool,
    pub on_elicitation: bool,
    pub on_user_dialog: bool,
}

/// What a query starts with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QueryStart {
    /// The SDK's `Options`, every one built by the adapter (no callbacks among them).
    pub options: Map<String, Value>,
    pub callbacks: Callbacks,
    /// The hooks to install, by event (`SubagentStart`, `Stop`, ...): each a list of matchers
    /// without their callbacks (`{matcher?, timeout?}`), answered by [`QueryCallbacks::hook`].
    pub hooks: Map<String, Value>,
}

/// A control of a running query (the SDK's `Query` methods).
#[derive(Debug, Clone, PartialEq)]
pub enum Control {
    /// `initializationResult()`: the account, models and commands the CLI reported at start.
    InitializationResult,
    Interrupt,
    SetModel(String),
    SetPermissionMode(String),
    ApplyFlagSettings(Value),
    StopTask(String),
    BackgroundTasks(String),
    McpServerStatus,
    ReadMcpResource {
        server: String,
        uri: String,
    },
    ReconnectMcpServer(String),
    /// `setMcpServers`: the servers' credentials reach the CLI on its stdin, not its arguments.
    SetMcpServers(Value),
    /// A control request the SDK has no method for, `{subtype, ...}`: `mcp_call`,
    /// `list_permission_rules`, `rename_session`, `mcp_authenticate`, `mcp_oauth_callback_url`.
    /// The answer is the reply's `response`.
    Request(Value),
}

impl Control {
    /// Its operation and input in `query.control`.
    pub fn encode(&self) -> (&'static str, Value) {
        match self {
            Self::InitializationResult => ("initializationResult", json!({})),
            Self::Interrupt => ("interrupt", json!({})),
            Self::SetModel(model) => ("setModel", json!({ "model": model })),
            Self::SetPermissionMode(mode) => ("setPermissionMode", json!({ "mode": mode })),
            Self::ApplyFlagSettings(settings) => {
                ("applyFlagSettings", json!({ "settings": settings }))
            }
            Self::StopTask(task_id) => ("stopTask", json!({ "taskId": task_id })),
            Self::BackgroundTasks(tool_use_id) => {
                ("backgroundTasks", json!({ "toolUseId": tool_use_id }))
            }
            Self::McpServerStatus => ("mcpServerStatus", json!({})),
            Self::ReadMcpResource { server, uri } => {
                ("readMcpResource", json!({ "server": server, "uri": uri }))
            }
            Self::ReconnectMcpServer(server) => ("reconnectMcpServer", json!({ "server": server })),
            Self::SetMcpServers(servers) => ("setMcpServers", json!({ "servers": servers })),
            Self::Request(request) => ("request", request.clone()),
        }
    }
}

/// How a query's iteration ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueryEnd {
    /// What it failed with; `None` when the CLI finished.
    pub error: Option<QueryFailure>,
    /// The end of what the CLI wrote to stderr, when it ended before its first message. Only a
    /// CLI that fails at start explains itself there; later stderr can hold private text and is
    /// not sent.
    pub stderr: Option<String>,
}

/// The error the SDK's iteration threw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueryFailure {
    /// Its message, which for an exit appends the CLI's stderr.
    pub message: String,
    /// For the CLI's exit, `process_exited_nonzero` or `process_killed_by_signal`.
    pub error_class: Option<String>,
    /// The message without the stderr.
    pub telemetry_message: Option<String>,
}

impl QueryFailure {
    fn from_value(value: &Value) -> Self {
        let text = |name: &str| value.get(name).and_then(Value::as_str).map(str::to_owned);
        Self {
            message: text("message").unwrap_or_default(),
            error_class: text("errorClass"),
            telemetry_message: text("telemetryMessage"),
        }
    }
}

/// What a running query reports, in the order the SDK did.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryEvent {
    /// An `SDKMessage`, as the SDK gave it.
    Message(Value),
    /// The query ended; nothing follows.
    Ended(QueryEnd),
}

/// A callback's failure, which the SDK sees as the callback throwing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackError(pub String);

/// A callback's answer.
pub type CallbackAnswer<T = Value> = BoxFuture<'static, Result<T, CallbackError>>;

/// What the SDK asks of a query's owner. Each request carries the params the Node program sent
/// (`bridge/src/claude/queries.ts`), and each answer is what the SDK callback returns.
pub trait QueryCallbacks: Send + Sync + 'static {
    /// The CLI started with this process id. It waits to run until the answer, so the id can be
    /// recorded first; an error stops it.
    fn spawned(&self, pid: u32) -> CallbackAnswer<()>;

    /// `canUseTool`: `{toolName, input, options}` to a `PermissionResult`.
    fn can_use_tool(&self, request: Value) -> CallbackAnswer;

    /// `onElicitation`: `{request, requestId}` to an `ElicitationResult`.
    fn elicitation(&self, request: Value) -> CallbackAnswer;

    /// `onUserDialog`: `{request, requestId}` to a `UserDialogResult`.
    fn user_dialog(&self, request: Value) -> CallbackAnswer;

    /// A hook: `{event, matcher, input, toolUseId}` to its `HookJSONOutput`.
    fn hook(&self, request: Value) -> CallbackAnswer;
}

/// Controls one running query.
pub trait QueryControl: Send + Sync + 'static {
    /// Sends one `SDKUserMessage`; the answer comes once it is queued.
    fn input(&self, message: Value) -> SdkAnswer<()>;

    /// Runs a control.
    fn control(&self, control: Control) -> SdkAnswer;

    /// Ends the query. `kill` stops its CLI's process group first and waits for it to exit, for
    /// a query that failed to start, so the old CLI cannot take a retried prompt.
    fn close(&self, kill: bool) -> SdkAnswer<()>;
}

/// One running query.
pub struct Query {
    /// The id the pipe gave it.
    pub id: String,
    /// What it reports; [`QueryEvent::Ended`] is the last.
    pub events: mpsc::UnboundedReceiver<QueryEvent>,
    pub control: Arc<dyn QueryControl>,
}

/// A read of Claude Code's session files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryCall {
    /// `getSessionMessages`.
    Messages,
    /// `forkSession`, answered with `{sessionId, headMessageId?}`: the fork's head is read
    /// before anything appends to it.
    Fork { up_to_message_id: Option<String> },
    /// `getSubagentMessages`.
    SubagentMessages {
        agent_id: String,
        limit: Option<u32>,
    },
}

/// Which session a [`HistoryCall`] reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryTarget {
    pub session_id: String,
    /// The project folder the session belongs to.
    pub dir: Option<String>,
    /// The Claude home (`CLAUDE_CONFIG_DIR`) the session lives in, when it is not the default.
    pub config_dir: Option<String>,
}

impl HistoryCall {
    /// Its method and params.
    pub fn encode(&self, target: &HistoryTarget) -> (&'static str, Value) {
        let mut params = Map::new();
        params.insert("sessionId".into(), json!(target.session_id));
        if let Some(dir) = &target.dir {
            params.insert("dir".into(), json!(dir));
        }
        if let Some(config_dir) = &target.config_dir {
            params.insert("configDir".into(), json!(config_dir));
        }
        let method = match self {
            Self::Messages => method::SESSION_MESSAGES,
            Self::Fork { up_to_message_id } => {
                if let Some(id) = up_to_message_id {
                    params.insert("upToMessageId".into(), json!(id));
                }
                method::SESSION_FORK
            }
            Self::SubagentMessages { agent_id, limit } => {
                params.insert("agentId".into(), json!(agent_id));
                if let Some(limit) = limit {
                    params.insert("limit".into(), json!(limit));
                }
                method::SUBAGENT_MESSAGES
            }
        };
        (method, Value::Object(params))
    }
}

/// A probe of the CLI: it starts with a prompt that never comes, so nothing reaches the model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Probe {
    /// The SDK's `Options` for it.
    pub options: Map<String, Value>,
    /// Also read the usage limits.
    pub usage: bool,
    /// Also read the CLI's settings.
    pub settings: bool,
    /// The CLI must not be stopped on the way, as it may be renewing its sign-in, whose new
    /// refresh token is single-use: dropping the answer leaves it running, and the answer comes
    /// once it exited on its own, as a finished query's CLI does.
    pub finish: bool,
}

/// The Claude agent SDK, as the adapter reaches it.
pub trait ClaudeSdk: Send + Sync + 'static {
    /// Starts a query. Its prompt is empty until [`QueryControl::input`].
    fn start(&self, start: QueryStart, callbacks: Arc<dyn QueryCallbacks>) -> SdkAnswer<Query>;

    /// Probes the CLI: `{init, usage?, settings?}`, each optional read `{ok}` or `{error}`.
    /// Dropping the answer stops the probe, unless it must finish ([`Probe::finish`]).
    fn probe(&self, probe: Probe) -> SdkAnswer;

    /// `resolveSettings` for `cwd` from `sources`.
    fn settings(&self, cwd: Option<String>, sources: Vec<String>) -> SdkAnswer;

    /// Reads or forks a session's files.
    fn history(&self, call: HistoryCall, target: HistoryTarget) -> SdkAnswer;

    /// The SDK the Node program would run, as it said when it started. Starts it when it is not
    /// running.
    fn sdk(&self) -> SdkAnswer<SdkInfo> {
        Box::pin(async { Err(SdkError::Unavailable("no Node program".into())) })
    }
}

/// The SDK the Node program finds (`initialize`'s `sdkVersion` and `sdkSource`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SdkInfo {
    /// `None` when it finds none.
    pub version: Option<String>,
    /// `installed` for the server's install ([`crate::sdk`]), `local` for `node_modules` beside
    /// the program.
    pub source: Option<String>,
}

impl SdkInfo {
    /// Reads `initialize`'s answer.
    pub fn from_initialize(answer: &Value) -> Self {
        let text = |key: &str| answer[key].as_str().map(str::to_owned);
        Self {
            version: text("sdkVersion"),
            source: text("sdkSource"),
        }
    }
}

#[cfg(test)]
mod tests;
