//! What tern's Antigravity driver sets and decides around `agy acp`, ported from upstream's
//! `AntigravityAcpSupport.ts`: version gates, the runtime options it starts the agent with,
//! permission and session modes, which requests run unasked, and which model a session runs.
//! `buildAntigravityPrompt` is in [`super::prompt`].

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};
use tern_server_acp_core::model::js::js_trim;
use tern_server_acp_core::model::{AcpSessionModeState, find_model_config_option};
use tern_server_acp_core::policy::{
    AcpPermissionDisposition, AcpRuntimePolicy, acp_permission_disposition, unknown_record,
};
use tern_server_acp_core::rpc::AcpError;
use tern_server_acp_core::runtime::{AcpRuntime, config::WriteOptions};
use tern_server_provider::tern_mcp_tools::{is_tern_mcp_tool, own_approval_tool};
use tern_server_wire::own_tools::SERVER;

/// `ANTIGRAVITY_DEFAULT_MODEL`: the selection that leaves the model to the agent.
pub const ANTIGRAVITY_DEFAULT_MODEL: &str = "antigravity-default";
/// `TOOL_SEARCH` and `TOOL_CALL` of `McpToolExposure.ts`: the proxy's own tools.
const TOOL_SEARCH: &str = "tool_search";
const TOOL_CALL: &str = "tool_call";

/// `OPEN_MODEL_ACCESS_RELEASE`: `agy acp` 1.5.1 offers every model to every ACP client; older
/// runtimes allowlist editors.
pub const OPEN_MODEL_ACCESS_RELEASE: [f64; 3] = [1.0, 5.0, 1.0];
// `agy acp` 1.5.0 steers a running turn with the next prompt; the 1.4 harness queues it.
const PROMPT_STEERING_RELEASE: [f64; 3] = [1.0, 5.0, 0.0];

#[expect(
    clippy::expect_used,
    reason = "the short literal uses supported regex syntax"
)]
static VERSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:v|agy_acp_server_)?([0-9]+)\.([0-9]+)\.([0-9]+)(?:$|[+\-\s_(])")
        .expect("valid regex")
});

/// `parseAntigravityVersion`. Parts are JavaScript numbers, so a long one rounds as upstream's
/// does.
fn parse_version(version: Option<&str>) -> Option<[f64; 3]> {
    let captures = VERSION.captures(js_trim(version.unwrap_or("")))?;
    let part = |index: usize| captures[index].parse::<f64>().unwrap_or(f64::INFINITY);
    let parts = [part(1), part(2), part(3)];
    parts.iter().all(|part| part.is_finite()).then_some(parts)
}

fn at_least(version: [f64; 3], release: [f64; 3]) -> bool {
    for (part, wanted) in version.into_iter().zip(release) {
        if part != wanted {
            return part > wanted;
        }
    }
    true
}

/// `antigravitySteersWithPrompt`: whether the agent, by its `initialize` answer, steers a running
/// turn with a prompt sent mid-turn.
pub fn antigravity_steers_with_prompt(initialize: &Value) -> bool {
    parse_version(initialize["agentInfo"]["version"].as_str())
        .is_some_and(|version| at_least(version, PROMPT_STEERING_RELEASE))
}

/// Whether the reported version opened model access to all clients. An unrecognized report
/// gives no evidence either way.
pub fn antigravity_serves_tern(version: &str) -> Option<bool> {
    parse_version(Some(version)).map(|version| at_least(version, OPEN_MODEL_ACCESS_RELEASE))
}

/// `antigravityAppendsSystemPrompt`: whether the agent takes text appended to its system prompt.
pub fn antigravity_appends_system_prompt(initialize: &Value) -> bool {
    initialize["agentCapabilities"]["_meta"]["antigravity"]["systemPrompt"]["append"] == true
}

/// `antigravitySessionMeta`: the `session/new` `_meta` that appends to the system prompt, for
/// conversational sessions of an agent that takes it.
pub fn antigravity_session_meta(
    initialize: &Value,
    system_prompt_append: Option<&str>,
) -> Option<Value> {
    let append = system_prompt_append.filter(|_| antigravity_appends_system_prompt(initialize))?;
    Some(json!({ "antigravity": { "systemPrompt": { "append": append } } }))
}

/// Who signs agy in, which decides whether tern ever sends it `authenticate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AntigravitySignIn<'a> {
    /// tern's managed profile, signed in with `authenticate` and this method before each session,
    /// as upstream does. A sign-in link agy prints goes through tern's browser helper to the
    /// provider's sign-in flow, or fails the runtime as "sign in first".
    Managed(&'a str),
    /// The user's own agy (`setupMode: "existing"`), signed in with `agy acp --login`
    /// ([`crate::login`]) when the user asks for it, from tern or in a terminal. `authenticate`
    /// is agy's interactive sign-in: whenever the saved login needs checking again it starts
    /// Google's OAuth and opens the default browser itself, and the user's agy has no browser
    /// helper of tern's to catch it. The saved login serves `session/new` without it, so tern
    /// never sends it, not even when `session/new` reports that a sign-in is required: that error
    /// ends the runtime, and the user signs in again.
    Existing,
}

/// The runtime options `makeAntigravityAcpRuntime` sets over the adapter's. The stdout and stderr
/// handlers for the sign-in URL and `transformSessionUpdate`
/// ([`super::normalize_antigravity_session_update`]) come with the flavor.
#[derive(Debug, Clone, PartialEq)]
pub struct AntigravityRuntimeOptions {
    /// The method `authenticate` names; none when tern never sends it.
    pub auth_method_id: Option<String>,
    pub authenticate_eagerly: bool,
    /// `Some(false)` when an auth-required `session/new` fails the start instead of signing in.
    pub authenticate_on_auth_required: Option<bool>,
    /// `resumeMethod: "resume"`.
    pub resume_with_resume: bool,
    /// `cancelBehavior: "wait-for-prompt"`.
    pub cancel_waits_for_prompt: bool,
    pub client_info: Value,
    pub client_capabilities: Value,
}

/// `makeAntigravityAcpRuntime`'s options. `sign_in` says whether tern signs agy in;
/// `client_file_reads` serves `fs/read_text_file` from tern instead of the agent's own reader;
/// `client_capabilities` are the adapter's.
pub fn antigravity_runtime_options(
    sign_in: AntigravitySignIn<'_>,
    client_file_reads: bool,
    client_capabilities: Option<&Value>,
    version: &str,
) -> AntigravityRuntimeOptions {
    let mut capabilities = client_capabilities
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    // Advertising writes swaps the agent's diff edits for whole-file client_edit_file.
    capabilities.insert(
        "fs".to_owned(),
        json!({ "readTextFile": client_file_reads, "writeTextFile": false }),
    );
    capabilities.insert("terminal".to_owned(), json!(false));
    let (auth_method_id, authenticate_eagerly, authenticate_on_auth_required) = match sign_in {
        AntigravitySignIn::Managed(method) => (Some(method.to_owned()), true, None),
        AntigravitySignIn::Existing => (None, false, Some(false)),
    };
    AntigravityRuntimeOptions {
        auth_method_id,
        authenticate_eagerly,
        authenticate_on_auth_required,
        resume_with_resume: true,
        cancel_waits_for_prompt: true,
        // `agy` puts `<name>/<version>` in the `User-Agent` it sends Google's Code Assist. Releases
        // before `OPEN_MODEL_ACCESS_RELEASE` served only allowlisted editors, and tern refuses
        // those, so the name is tern's own.
        client_info: json!({ "name": "tern", "title": "tern", "version": version }),
        client_capabilities: Value::Object(capabilities),
    }
}

/// `antigravityPermissionMode`: the session mode for a runtime mode.
pub fn antigravity_permission_mode(runtime_mode: &str) -> Option<&'static str> {
    match runtime_mode {
        "full-access" => Some("yolo"),
        "auto-accept-edits" => Some("auto_edit"),
        "auto" => Some("auto"),
        "approval-required" => Some("default"),
        _ => None,
    }
}

/// `antigravitySessionMode`: the agy CLI rejects `yolo` and `auto_edit`, and sessions without
/// native Auto reject `auto`. Those stay in `default`, where it asks before acting and tern
/// answers from the live runtime policy, so permission changes apply on the next turn without a
/// restart.
pub fn antigravity_session_mode(mode_id: &str, mode_state: Option<&AcpSessionModeState>) -> String {
    let offers_auto =
        mode_state.is_some_and(|state| state.available_modes.iter().any(|mode| mode.id == "auto"));
    match mode_id {
        "auto" if offers_auto => "auto",
        "auto" | "yolo" | "auto_edit" => "default",
        other => other,
    }
    .to_owned()
}

/// `antigravityRuntimeModeForSessionMode`: the runtime mode a session mode grants; the inverse of
/// [`antigravity_permission_mode`].
pub fn antigravity_runtime_mode_for_session_mode(mode_id: &str) -> Option<&'static str> {
    match mode_id {
        "yolo" => Some("full-access"),
        "auto_edit" => Some("auto-accept-edits"),
        "auto" => Some("auto"),
        "default" => Some("approval-required"),
        _ => None,
    }
}

// Only calls that name tern's server: before agy 1.5.8 "Running <tool>" names no server, so another
// MCP server's tool of the same name would pass.
#[expect(
    clippy::expect_used,
    reason = "the short literal uses supported regex syntax"
)]
static TERN_MCP_TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Run mcp_tern_([A-Za-z0-9_]+)\??$").expect("valid regex"));
// call_mcp_tool is the one call whose rawInput names a server and tool; in every other call
// rawInput is the tool's own arguments.
#[expect(
    clippy::expect_used,
    reason = "the short literal uses supported regex syntax"
)]
static PROXIED_MCP_TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^MCP Tool ([A-Za-z0-9_]+)\??$").expect("valid regex"));

/// `isAntigravityT3McpTool`.
fn is_tern_tool(tool: &str, arguments: Option<&serde_json::Map<String, Value>>) -> bool {
    if is_tern_mcp_tool(tool) || tool == TOOL_SEARCH {
        return true;
    }
    if tool != TOOL_CALL {
        return false;
    }
    let target = arguments
        .and_then(|arguments| arguments.get("name"))
        .and_then(Value::as_str)
        .map_or("", js_trim);
    !target.is_empty() && target != TOOL_CALL && target != TOOL_SEARCH && is_tern_mcp_tool(target)
}

/// The tool of tern's own MCP server a permission request names by its server, and its arguments.
fn tern_mcp_call(request: &Value) -> Option<(String, Option<&Value>)> {
    let tool_call = &request["toolCall"];
    let title = tool_call["title"].as_str().map_or("", js_trim);
    let raw_input = unknown_record(tool_call.get("rawInput"));
    let field = |key: &str| raw_input.and_then(|input| input.get(key));
    if let Some(captures) = PROXIED_MCP_TITLE.captures(title) {
        let tool = &captures[1];
        return (field("ServerName").and_then(Value::as_str) == Some(SERVER)
            && field("ToolName").and_then(Value::as_str) == Some(tool))
        .then(|| (tool.to_owned(), field("Arguments")));
    }
    if field("CommandLine").is_some_and(Value::is_string) {
        return None;
    }
    TERN_MCP_TITLE
        .captures(title)
        .map(|captures| (captures[1].to_owned(), tool_call.get("rawInput")))
}

/// `isAntigravityT3McpRequest`: a permission request for one of tern's own MCP tools, named by its
/// server.
fn is_tern_mcp_request(request: &Value) -> bool {
    tern_mcp_call(request).is_some_and(|(tool, input)| is_tern_tool(&tool, unknown_record(input)))
}

/// The tool of tern's own server an approval is for, as `tern.<tool>`.
pub fn antigravity_own_approval_tool(request: &Value) -> Option<String> {
    let (tool, input) = tern_mcp_call(request)?;
    own_approval_tool(SERVER, &tool, input)
}

/// `antigravityPermissionDisposition`. `request` is the permission request's params as sent.
pub fn antigravity_permission_disposition(
    policy: &AcpRuntimePolicy,
    request: &Value,
) -> AcpPermissionDisposition {
    let disposition = acp_permission_disposition(policy, request);
    if disposition == AcpPermissionDisposition::Deny {
        return AcpPermissionDisposition::Deny;
    }
    let mode = policy.runtime_mode.as_str();
    let never_asks = policy
        .approval_policy
        .as_ref()
        .is_none_or(|approval| approval == "never");
    // tern authorizes its own MCP server, so Auto and Auto-accept edits run it unasked, as Claude
    // does.
    if matches!(mode, "auto" | "auto-accept-edits") && never_asks && is_tern_mcp_request(request) {
        return AcpPermissionDisposition::Allow;
    }
    // agy's Auto has already reviewed what it sends; the user decides unless the sandbox forbids
    // it.
    if mode == "auto" {
        AcpPermissionDisposition::Ask
    } else {
        disposition
    }
}

/// The live model option, with legacy agy's uncategorized `model` option as a fallback.
fn model_config(config_options: &[Value]) -> Option<&Value> {
    find_model_config_option(Some(config_options)).or_else(|| {
        config_options
            .iter()
            .find(|option| option["id"] == "model" && option["type"] == "select")
    })
}

/// `antigravityModelOptions`: the model choices, flattened out of their groups.
pub fn antigravity_model_options(config_options: &[Value]) -> Vec<&Value> {
    let Some(options) = model_config(config_options).and_then(|model| model["options"].as_array())
    else {
        return Vec::new();
    };
    options
        .iter()
        .flat_map(|entry| match entry.get("value") {
            Some(_) => vec![entry],
            None => entry["options"]
                .as_array()
                .map(|group| group.iter().collect())
                .unwrap_or_default(),
        })
        .collect()
}

/// `antigravityThinkingConfig`: runtime 1.4 reports thinking as its own option; 1.3 encoded it in
/// the model id.
pub fn antigravity_thinking_config(config_options: Option<&[Value]>) -> Option<&Value> {
    config_options?
        .iter()
        .find(|option| option["category"] == "thought_level")
        .filter(|option| option["type"] == "select")
}

/// `legacyAntigravityFamily`: runtime 1.4 lists `gemini-3.8-flash` where 1.3 listed
/// `gemini-3.8-flash-high`. The agent still accepts the old ids, so they pass through; the
/// current model may have no thinking option.
fn legacy_family(config_options: &[Value], model: &str) -> Option<String> {
    let mut families: Vec<&str> = antigravity_model_options(config_options)
        .into_iter()
        .filter_map(|option| option["value"].as_str())
        .filter(|family| model.starts_with(&format!("{family}-")))
        .collect();
    families.sort_by_key(|family| std::cmp::Reverse(family.len()));
    families.first().map(|family| (*family).to_owned())
}

fn offers(config_options: &[Value], model: &str) -> bool {
    antigravity_model_options(config_options)
        .iter()
        .any(|option| option["value"] == model)
}

/// What [`antigravity_model_selection`] sends the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AntigravityModelSelection {
    /// Nothing; the session runs the model it has, if it reports one.
    Keep(Option<String>),
    /// `setModel` with the model.
    SetModel(String),
    /// A model id saved on runtime 1.3, sent to the live model option as an unlisted value.
    SetLegacy { value: String, family: String },
}

impl AntigravityModelSelection {
    /// Apply the selection to the live session and return the model it runs.
    pub async fn apply(self, runtime: &AcpRuntime) -> Result<Option<String>, AcpError> {
        match self {
            Self::Keep(model) => Ok(model),
            Self::SetModel(model) => {
                runtime.set_model(&model).await?;
                Ok(Some(model))
            }
            Self::SetLegacy { value, family } => {
                runtime
                    .set_model_with_options(
                        &value,
                        WriteOptions {
                            allow_unlisted_value: true,
                            ..WriteOptions::default()
                        },
                    )
                    .await?;
                Ok(Some(family))
            }
        }
    }

    /// The model the session runs once it is applied.
    pub fn model(&self) -> Option<&str> {
        match self {
            Self::Keep(current) => current.as_deref(),
            Self::SetModel(model) => Some(model),
            Self::SetLegacy { family, .. } => Some(family),
        }
    }
}

/// `applyAntigravityAcpModelSelection`'s decision, which the flavor carries out: never replace a
/// saved selection with the default a cold resume returns. `model` is the selection's,
/// `default_model` the manifest's.
pub fn antigravity_model_selection(
    config_options: &[Value],
    model: Option<&str>,
    default_model: Option<&str>,
) -> Result<AntigravityModelSelection, AcpError> {
    let current = model_config(config_options)
        .and_then(|model| model["currentValue"].as_str())
        .map(str::to_owned);
    let explicit = model.filter(|model| !model.is_empty() && *model != ANTIGRAVITY_DEFAULT_MODEL);
    // `resolveAntigravityModel`.
    let resolved = match explicit {
        Some(model) => Some(model.to_owned()),
        None => default_model
            .filter(|default| {
                !default.is_empty()
                    && (offers(config_options, default)
                        || legacy_family(config_options, default).is_some())
            })
            .map(str::to_owned)
            .or_else(|| current.clone()),
    };
    let Some(resolved) =
        resolved.filter(|resolved| explicit.is_some() || Some(resolved) != current.as_ref())
    else {
        return Ok(AntigravityModelSelection::Keep(current));
    };
    if offers(config_options, &resolved) {
        return Ok(AntigravityModelSelection::SetModel(resolved));
    }
    if let Some(family) = legacy_family(config_options, &resolved) {
        return Ok(AntigravityModelSelection::SetLegacy {
            value: resolved,
            family,
        });
    }
    Err(AcpError::invalid_params(format!(
        "Antigravity model '{resolved}' is unavailable for this Google account. Select an \
         available model."
    )))
}
