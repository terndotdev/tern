//! The SDK options a Claude query starts with (`makeClaudeQueryOptions` and its helpers in
//! `ClaudeAdapterV2.ts`), every one built here so the Node program only passes them on.

use serde_json::{Map, Value, json};
use tern_server_provider::instructions::orchestration::{
    TERN_DEVICE_TOOL_INSTRUCTIONS_WITH_TOOL_SEARCH, tern_orchestration_instructions,
};
use tern_server_provider::instructions::runtime::{
    RuntimeInstructionsInput, build_runtime_instructions,
};
use tern_server_provider::model_options::ModelSelection;

use super::cli_args;
use super::policy::McpOverrides;
use crate::model::{ModelCatalog, compile};
use crate::pipe::{Callbacks, QueryStart};

/// The name tern's MCP server is registered under, and so the one Claude gives its tools.
pub const TERN_MCP_SERVER: &str = "tern";

/// Every tern MCP tool, pre-approved outside a read-only sandbox.
pub const TERN_MCP_TOOL_WILDCARD: &str = "mcp__tern__*";

/// The tern MCP tools a read-only sandbox pre-approves: the ones annotated read-only.
pub const READ_ONLY_TERN_MCP_ALLOWED_TOOLS: [&str; 24] = [
    "mcp__tern__orchestrator_capabilities",
    "mcp__tern__list_scheduled_tasks",
    "mcp__tern__tern_background_wait",
    "mcp__tern__tern_thread_list",
    "mcp__tern__tern_thread_wait",
    "mcp__tern__tern_worktree_status",
    "mcp__tern__tern_worktree_list",
    "mcp__tern__tern_project_list",
    "mcp__tern__tern_project_read",
    "mcp__tern__tern_thread_search",
    "mcp__tern__tern_preview_list",
    "mcp__tern__tern_environment_read",
    "mcp__tern__tern_environment_links",
    "mcp__tern__tern_mcp_servers_read",
    "mcp__tern__tern_theme_read",
    "mcp__tern__html_preview",
    "mcp__tern__html_render",
    "mcp__tern__send_to_user",
    "mcp__tern__tern_submit_output",
    "mcp__tern__list_workflows",
    "mcp__tern__workflow_guide",
    "mcp__tern__read_workflow_definition",
    "mcp__tern__list_workflow_runs",
    "mcp__tern__read_workflow_run",
];

/// `request_secret` can wait an hour, past Claude's default 60 s MCP timeout.
pub const TERN_MCP_TOOL_TIMEOUT_MS: u64 = 65 * 60 * 1_000;

// Claude Code defers MCP tools behind ToolSearch, so the agent only finds tern_background_wait
// when the system prompt says when to reach for it.
const BACKGROUND_WAIT_INSTRUCTIONS: &str = "

### Background work you wait on

To wait for a background command or Monitor you started (tests, a build), call `tern_background_wait` with its task ID before you end your turn. Do not mark work you leave running, or PRs. tern MCP tools are deferred: load one with ToolSearch before you call it.
";

// Claude 5.1+ returns text written before a tool call as a progress update, which the API
// returns only as a summary.
const SEND_TO_USER_INSTRUCTIONS: &str = "
### Text the user must read mid-turn

Text you write before a tool call may reach the user only as a one-line summary. When the user must read something in full before your turn ends, such as a draft, a code block, or what a question you're about to ask refers to, send it with `send_to_user`. Put everything else in your final reply.
";

/// The instance's settings the options read (`ClaudeSettings`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstanceSettings {
    pub binary_path: String,
    pub launch_args: String,
    pub auto_compact_window: String,
}

/// The SDK's `settings` option: a file path, or settings.
#[derive(Debug, Clone, PartialEq)]
pub enum SdkSettings {
    File(String),
    Object(Map<String, Value>),
}

/// A thread's MCP session as the options use it: tern's server and the user's own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpSession {
    /// `http://host:port/mcp`.
    pub endpoint: String,
    /// `Bearer <token>`.
    pub authorization_header: String,
    /// The user's enabled servers, secrets in place (`ResolvedMcpServer`s, by name).
    pub servers: Vec<Value>,
    /// Skills hidden from the agent.
    pub disabled_skills: Vec<String>,
}

/// `mcpServerVariableRecord`: a redacted variable with no value is left out.
fn variable_record(variables: &Value) -> Map<String, Value> {
    let mut record = Map::new();
    for variable in variables.as_array().into_iter().flatten() {
        let value = variable["value"].as_str().unwrap_or_default();
        if variable["valueRedacted"] == json!(true) && value.is_empty() {
            continue;
        }
        if let Some(name) = variable["name"].as_str() {
            record.insert(name.to_owned(), json!(value));
        }
    }
    record
}

/// `claudeUserMcpServers`.
fn user_mcp_servers(servers: &[Value]) -> Map<String, Value> {
    let mut out = Map::new();
    for server in servers {
        let Some(name) = server["name"].as_str() else {
            continue;
        };
        let transport = &server["transport"];
        let entry = if transport["type"] == "stdio" {
            json!({
                "type": "stdio",
                "command": transport["command"],
                "args": transport["args"].as_array().cloned().unwrap_or_default(),
                "env": variable_record(&transport["env"]),
            })
        } else {
            json!({
                "type": "http",
                "url": transport["url"],
                "headers": variable_record(&transport["headers"]),
            })
        };
        out.insert(name.to_owned(), entry);
    }
    out
}

/// `claudeMcpQueryOverrides`: tern's server and the user's, and the tools to pre-approve for
/// headless modes, only the read-only ones in a read-only sandbox. The user's servers are not
/// pre-approved: full access already skips the prompt, so an allow rule would only bypass the
/// modes that ask.
pub fn mcp_query_overrides(
    session: Option<&McpSession>,
    read_only_sandbox: bool,
    allowed_tools: Option<&[String]>,
) -> McpOverrides {
    let Some(session) = session else {
        return McpOverrides {
            allowed_tools: allowed_tools.map(<[String]>::to_vec),
            ..McpOverrides::default()
        };
    };
    let mcp_allowed: Vec<String> = if read_only_sandbox {
        READ_ONLY_TERN_MCP_ALLOWED_TOOLS.map(str::to_owned).to_vec()
    } else {
        vec![TERN_MCP_TOOL_WILDCARD.to_owned()]
    };
    let mut allowed: Vec<String> = Vec::new();
    for tool in allowed_tools
        .into_iter()
        .flatten()
        .chain(mcp_allowed.iter())
    {
        if !allowed.contains(tool) {
            allowed.push(tool.clone());
        }
    }
    let mut servers = user_mcp_servers(&session.servers);
    servers.insert(
        TERN_MCP_SERVER.into(),
        json!({
            "type": "http",
            "url": session.endpoint,
            "headers": { "Authorization": session.authorization_header },
            "timeout": TERN_MCP_TOOL_TIMEOUT_MS,
        }),
    );
    // The flag settings outrank the user's and project's files, so an "off" here hides the skill
    // from the model and the slash menu whatever those files say.
    let sdk_settings = (!session.disabled_skills.is_empty()).then(|| {
        let overrides: Map<String, Value> = session
            .disabled_skills
            .iter()
            .map(|name| (name.clone(), json!("off")))
            .collect();
        let mut settings = Map::new();
        settings.insert("skillOverrides".into(), Value::Object(overrides));
        settings
    });
    McpOverrides {
        allowed_tools: Some(allowed),
        mcp_servers: Some(servers),
        sdk_settings,
    }
}

/// `withThreadSkillSettings`: `--settings` with the thread's skill switches on top, so a skill
/// either one turns off stays off, and with the hooks of both, the launch argument's first.
pub fn with_thread_skill_settings(
    launch: Option<Map<String, Value>>,
    thread: Option<Map<String, Value>>,
) -> Option<Map<String, Value>> {
    match (launch, thread) {
        (Some(mut launch), Some(thread)) => {
            let mut skills = launch
                .get("skillOverrides")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if let Some(Value::Object(thread_skills)) = thread.get("skillOverrides") {
                skills.extend(thread_skills.clone());
            }
            let mut hooks = launch
                .get("hooks")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if let Some(Value::Object(thread_hooks)) = thread.get("hooks") {
                for (event, groups) in thread_hooks {
                    let added = groups.as_array().cloned().unwrap_or_default();
                    match hooks.get_mut(event) {
                        Some(Value::Array(launch_groups)) => launch_groups.extend(added),
                        _ => {
                            hooks.insert(event.clone(), Value::Array(added));
                        }
                    }
                }
            }
            launch.extend(thread);
            launch.insert("skillOverrides".into(), Value::Object(skills));
            if !hooks.is_empty() {
                launch.insert("hooks".into(), Value::Object(hooks));
            }
            Some(launch)
        }
        (launch, thread) => launch.or(thread),
    }
}

/// Adds the hooks the user writes in tern (Claude Code's `hooks` setting, from
/// `tern_server_provider::custom_hooks`) to the flag settings a query starts with. Claude Code
/// runs them beside the hooks of the user's and the project's settings files, and a change to
/// them starts a new query, as they load when the CLI starts.
pub fn with_custom_hooks(overrides: &mut McpOverrides, hooks: Option<Map<String, Value>>) {
    if let Some(hooks) = hooks.filter(|hooks| !hooks.is_empty()) {
        overrides
            .sdk_settings
            .get_or_insert_with(Map::new)
            .insert("hooks".into(), Value::Object(hooks));
    }
}

/// Claude Code 2.1.310's integer reading for `auto:N`: scientific notation counts only when it
/// is a whole number, grouped digits (`1_000`, `1,000`, `1 000`) are joined, and anything else is
/// read as `parseInt` reads it.
fn parse_claude_integer(text: &str) -> f64 {
    let value = tern_server_provider::js::js_trim(text);
    if value.chars().count() <= 32 && is_scientific(value) {
        let number = tern_server_provider::js::number(value);
        return if number.fract() == 0.0 {
            number
        } else {
            f64::NAN
        };
    }
    if value.chars().count() <= 32
        && let Some(joined) = grouped_digits(value)
    {
        return parse_int(&joined);
    }
    parse_int(value)
}

/// `/^[+-]?(\d+(\.\d*)?|\.\d+)[eE][+-]?\d+$/`.
fn is_scientific(value: &str) -> bool {
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    let Some((mantissa, exponent)) = unsigned.split_once(['e', 'E']) else {
        return false;
    };
    let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match mantissa.split_once('.') {
        None => digits(mantissa),
        Some((whole, fraction)) => {
            (digits(whole) && fraction.bytes().all(|b| b.is_ascii_digit()))
                || (whole.is_empty() && digits(fraction))
        }
    };
    mantissa_ok && digits(exponent)
}

/// `/^[+-]?\d{1,3}([_,   ])\d{3}(?:\1\d{3})*$/`, joined.
fn grouped_digits(value: &str) -> Option<String> {
    let (sign, unsigned) = match value.chars().next()? {
        c @ ('+' | '-') => (Some(c), &value[1..]),
        _ => (None, value),
    };
    let separator = unsigned
        .chars()
        .find(|c| matches!(c, '_' | ',' | '\u{A0}' | '\u{202F}' | ' '))?;
    let groups: Vec<&str> = unsigned.split(separator).collect();
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    let valid = groups.len() >= 2
        && (1..=3).contains(&groups[0].len())
        && digits(groups[0])
        && groups[1..]
            .iter()
            .all(|group| group.len() == 3 && digits(group));
    valid.then(|| {
        let mut joined: String = sign.map(String::from).unwrap_or_default();
        joined.extend(groups);
        joined
    })
}

/// `Number.parseInt(text, 10)`: leading space, a sign, then the digits up to the first other
/// character.
fn parse_int(text: &str) -> f64 {
    let text = tern_server_provider::js::js_trim_start(text);
    let (sign, rest) = match text.chars().next() {
        Some('-') => (-1.0, &text[1..]),
        Some('+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return f64::NAN;
    }
    digits.parse::<f64>().map_or(f64::NAN, |value| sign * value)
}

/// `claudeToolSearchOverride`: Claude Code's automatic tool search sends every MCP schema in
/// full while they fit under a share of the context window, which tern's tools do on 1M models.
/// `auto:0` already means on and `auto:100` off.
pub fn tool_search_override(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return false;
    };
    if value == "auto" {
        return true;
    }
    let Some(percent) = value.strip_prefix("auto:") else {
        return false;
    };
    let percent = parse_claude_integer(percent);
    // Claude Code treats an unreadable auto:N as auto, and clamps N to 0..100.
    if percent.is_nan() {
        return true;
    }
    let clamped = percent.clamp(0.0, 100.0);
    clamped > 0.0 && clamped < 100.0
}

/// `claudeQueryEnvironment`: a delegated child follows the user's `subagentPromptCacheTtl` as a
/// native subagent would, and a resumed session waits for its MCP servers before its first
/// request, or Claude Code tells the agent they disconnected. Explicit instance values win.
pub fn query_environment(
    environment: &Map<String, Value>,
    is_subagent_thread: bool,
    subagent_prompt_cache_ttl: Option<&str>,
    resume: bool,
) -> Map<String, Value> {
    let mut environment = environment.clone();
    if is_subagent_thread
        && let Some(ttl) = subagent_prompt_cache_ttl
        && !environment.contains_key("CLAUDE_CODE_PROMPT_CACHE_TTL")
    {
        environment.insert("CLAUDE_CODE_PROMPT_CACHE_TTL".into(), json!(ttl));
    }
    if resume && !environment.contains_key("MCP_CONNECTION_NONBLOCKING") {
        environment.insert("MCP_CONNECTION_NONBLOCKING".into(), json!("0"));
    }
    environment
}

/// What `makeClaudeQueryOptions` takes.
#[derive(Debug, Clone)]
pub struct OptionsInput<'a> {
    pub model_selection: &'a ModelSelection,
    pub catalog: Option<&'a ModelCatalog>,
    pub native_thread_id: &'a str,
    pub title: Option<&'a str>,
    pub resume: bool,
    pub resume_session_at: Option<&'a str>,
    pub cwd: Option<&'a str>,
    /// The runtime policy's `workspace`: the thread's other folders, listed in the system
    /// prompt and granted as directories.
    pub workspace: Option<&'a Value>,
    /// Whether the thread belongs to the No project, so its system prompt explains the scratch
    /// folder.
    pub scratch: bool,
    pub attachments_dir: Option<&'a str>,
    /// The folder of the skills the user writes in tern, whose `.claude/skills` Claude reads as
    /// an additional directory's.
    pub custom_skills_dir: Option<&'a str>,
    pub settings: Option<&'a InstanceSettings>,
    pub prompt_suggestions: bool,
    pub sdk_settings: Option<SdkSettings>,
    pub environment: Option<&'a Map<String, Value>>,
    pub mcp_servers: Option<&'a Map<String, Value>>,
    pub agent_feedback: Option<&'a str>,
    /// The thread's tern MCP session holds the `device` capability.
    pub device_tools_available: bool,
    /// `keeps_native_subagents` of the thread.
    pub native_subagents: bool,
    /// The tools Claude may use; `None` is Claude Code's own set.
    pub tools: Option<&'a [String]>,
    pub allowed_tools: Option<&'a [String]>,
    pub disallowed_tools: Option<&'a [String]>,
    pub permission_mode: Option<&'a str>,
    pub callbacks: Callbacks,
    /// Install the `Stop` hook.
    pub on_stop: bool,
    pub supported_dialog_kinds: Option<&'a Value>,
    pub allow_dangerously_skip_permissions: bool,
    /// What `--append-system-prompt-file` names, read.
    pub append_system_prompt_file_text: Option<&'a str>,
    /// Turn tool search on through the flag settings, since a user's settings env beats the
    /// process env in Claude Code.
    pub tool_search_override: bool,
}

/// `makeClaudeQueryOptions`.
pub fn query_start(input: &OptionsInput<'_>) -> QueryStart {
    let default_catalog = ModelCatalog::default();
    let compiled = compile(
        input.model_selection,
        input.catalog.unwrap_or(&default_catalog),
    );
    let mut flags = input
        .settings
        .map(|settings| cli_args::parse(&settings.launch_args))
        .unwrap_or_default();
    // Folded into `additionalDirectories` and `plugins`, or read elsewhere.
    flags.take("add-dir");
    let launch_plugin_dir = flags.take("plugin-dir");
    let launch_permission_mode = flags.take("permission-mode").flatten();
    let launch_skip_permissions = flags.take("dangerously-skip-permissions");
    let launch_append = flags.take("append-system-prompt").flatten();
    flags.take("append-system-prompt-file");
    // The SDK replaces this flag with `settings`, read as `sdk_settings`.
    flags.take("settings");

    // Claude Code overwrites its CLI append text with the SDK's, so the launch argument's text
    // travels in that value: the file's first, its one trailing newline trimmed.
    let file_text = input.append_system_prompt_file_text.map(|text| {
        text.strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            .unwrap_or(text)
            .to_owned()
    });
    let launch_append_texts: Vec<String> = [file_text, launch_append]
        .into_iter()
        .flatten()
        .filter(|text| !text.is_empty())
        .collect();

    let thinking_display = flags.get("thinking-display").cloned();
    let request_thinking_summaries = compiled.settings.always_thinking_enabled != Some(false)
        && thinking_display != Some(Some("omitted".into()));
    if request_thinking_summaries && thinking_display.is_none() {
        flags
            .flags
            .push(("thinking-display".into(), Some("summarized".into())));
    }
    let plugin_directories = input
        .settings
        .map(|settings| cli_args::plugin_directories(&settings.launch_args))
        .unwrap_or_default();
    // A bare --plugin-dir still reaches Claude, which reports the missing path.
    if launch_plugin_dir == Some(None) {
        flags.flags.push(("plugin-dir".into(), None));
    }

    let selection_settings = (!compiled.settings.is_empty()).then(|| compiled.settings.to_json());
    let query_settings: Option<SdkSettings> = match (selection_settings, input.sdk_settings.clone())
    {
        (None, settings) => settings,
        (Some(selection), Some(SdkSettings::Object(mut settings))) => {
            settings.extend(selection);
            Some(SdkSettings::Object(settings))
        }
        (Some(selection), _) => Some(SdkSettings::Object(selection)),
    };
    let auto_compact_window = input
        .settings
        .map(|settings| settings.auto_compact_window.as_str())
        .filter(|window| !window.is_empty());
    let compact_settings = match auto_compact_window {
        None => query_settings,
        Some(window) => {
            let mut settings = match query_settings {
                Some(SdkSettings::Object(settings)) => settings,
                _ => Map::new(),
            };
            settings.insert(
                "autoCompactWindow".into(),
                number_value(tern_server_provider::js::number(window)),
            );
            Some(SdkSettings::Object(settings))
        }
    };
    // Claude Code expands a bare alias to its own model, so a custom model with an alias's name
    // pins the alias to itself.
    let alias_env = compiled.pinned_alias.as_ref().map(|alias| {
        (
            format!("ANTHROPIC_DEFAULT_{}_MODEL", alias.to_uppercase()),
            alias.clone(),
        )
    });
    let needs_env =
        input.tool_search_override || alias_env.is_some() || auto_compact_window.is_some();
    // A settings file path cannot take extra keys, so it goes through unchanged.
    let effective_settings = match compact_settings {
        Some(SdkSettings::File(path)) => Some(SdkSettings::File(path)),
        settings if !needs_env => settings,
        settings => {
            let mut settings = match settings {
                Some(SdkSettings::Object(settings)) => settings,
                _ => Map::new(),
            };
            let mut env = settings
                .get("env")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if let Some((name, alias)) = &alias_env {
                env.insert(name.clone(), json!(alias));
            }
            // Claude Code ranks this variable above the autoCompactWindow setting.
            if let Some(window) = auto_compact_window {
                env.insert("CLAUDE_CODE_AUTO_COMPACT_WINDOW".into(), json!(window));
            }
            if input.tool_search_override {
                env.insert("ENABLE_TOOL_SEARCH".into(), json!("true"));
            }
            settings.insert("env".into(), Value::Object(env));
            Some(SdkSettings::Object(settings))
        }
    };

    let has_tern_mcp = input
        .mcp_servers
        .is_some_and(|servers| servers.contains_key(TERN_MCP_SERVER));
    let device_instructions = input.mcp_servers.is_some() && input.device_tools_available;
    let agent_feedback = if input.mcp_servers.is_none() {
        "off"
    } else {
        input.agent_feedback.unwrap_or("off")
    };

    let mut options = Map::new();
    options.insert("model".into(), json!(compiled.api_model_id));
    // tern names threads; a title skips Claude's own naming request.
    if let Some(title) = input.title {
        options.insert("title".into(), json!(title));
    }
    options.insert(
        "tools".into(),
        match input.tools {
            Some(tools) => json!(tools),
            None => json!({ "type": "preset", "preset": "claude_code" }),
        },
    );
    let permission_mode = launch_permission_mode.unwrap_or_else(|| {
        if matches!(launch_skip_permissions, Some(None))
            || launch_skip_permissions == Some(Some("true".into()))
        {
            "bypassPermissions".to_owned()
        } else {
            input.permission_mode.unwrap_or("default").to_owned()
        }
    });
    options.insert("permissionMode".into(), json!(permission_mode));
    options.insert("includePartialMessages".into(), json!(true));
    options.insert("promptSuggestions".into(), json!(input.prompt_suggestions));
    if let Some(effort) = &compiled.effort {
        options.insert("effort".into(), json!(effort));
    }
    if input.resume {
        options.insert("resume".into(), json!(input.native_thread_id));
    } else {
        options.insert("sessionId".into(), json!(input.native_thread_id));
    }
    if let Some(at) = input.resume_session_at {
        options.insert("resumeSessionAt".into(), json!(at));
    }
    if let Some(tools) = input.allowed_tools {
        options.insert("allowedTools".into(), json!(tools));
    }
    if let Some(tools) = input.disallowed_tools {
        options.insert("disallowedTools".into(), json!(tools));
    }
    if input.allow_dangerously_skip_permissions {
        options.insert("allowDangerouslySkipPermissions".into(), json!(true));
    }
    if request_thinking_summaries {
        options.insert(
            "thinking".into(),
            json!({ "type": "adaptive", "display": "summarized" }),
        );
        options.insert(
            "settings".into(),
            match effective_settings {
                Some(SdkSettings::File(path)) => json!(path),
                Some(SdkSettings::Object(mut settings)) => {
                    settings.insert("showThinkingSummaries".into(), json!(true));
                    Value::Object(settings)
                }
                None => json!({ "showThinkingSummaries": true }),
            },
        );
    } else if let Some(settings) = effective_settings {
        options.insert(
            "settings".into(),
            match settings {
                SdkSettings::File(path) => json!(path),
                SdkSettings::Object(settings) => Value::Object(settings),
            },
        );
    }
    if let Some(kinds) = input.supported_dialog_kinds {
        options.insert("supportedDialogKinds".into(), kinds.clone());
    }
    if let Some(binary) = input
        .settings
        .map(|settings| settings.binary_path.as_str())
        .filter(|binary| !binary.is_empty())
    {
        options.insert("pathToClaudeCodeExecutable".into(), json!(binary));
    }
    if let Some(environment) = input.environment {
        options.insert("env".into(), Value::Object(environment.clone()));
    }
    if let Some(servers) = input.mcp_servers {
        options.insert("mcpServers".into(), Value::Object(servers.clone()));
    }

    let mut runtime_policy = Map::new();
    runtime_policy.insert("cwd".into(), json!(input.cwd));
    if let Some(workspace) = input.workspace {
        runtime_policy.insert("workspace".into(), workspace.clone());
    }
    if input.scratch {
        runtime_policy.insert("scratch".into(), json!(true));
    }
    let runtime_policy = Value::Object(runtime_policy);
    let mut append = build_runtime_instructions(&RuntimeInstructionsInput {
        harness: "Claude Code",
        agent_feedback: Some(agent_feedback),
        runtime_policy: Some(&runtime_policy),
        ..RuntimeInstructionsInput::default()
    });
    if has_tern_mcp {
        append.push_str(tern_orchestration_instructions(input.native_subagents));
        append.push_str(BACKGROUND_WAIT_INSTRUCTIONS);
        append.push_str(SEND_TO_USER_INSTRUCTIONS);
        if device_instructions {
            append.push('\n');
            append.push_str(&TERN_DEVICE_TOOL_INSTRUCTIONS_WITH_TOOL_SEARCH);
            append.push('\n');
        }
    }
    let append = std::iter::once(append)
        .chain(launch_append_texts)
        .collect::<Vec<_>>()
        .join("\n\n");
    options.insert(
        "systemPrompt".into(),
        json!({ "type": "preset", "preset": "claude_code", "append": append }),
    );

    if !plugin_directories.is_empty() {
        options.insert(
            "plugins".into(),
            plugin_directories
                .iter()
                .map(|path| json!({ "type": "local", "path": path }))
                .collect(),
        );
    }
    if !flags.flags.is_empty() {
        let extra: Map<String, Value> = flags
            .flags
            .into_iter()
            .map(|(name, value)| (name, json!(value)))
            .collect();
        options.insert("extraArgs".into(), Value::Object(extra));
    }

    let mut directories: Vec<Value> = Vec::new();
    if let Some(cwd) = input.cwd {
        directories.push(json!(cwd));
    }
    if let Some(roots) = input
        .workspace
        .and_then(|workspace| workspace["extraRoots"].as_array())
    {
        directories.extend(roots.iter().cloned());
    }
    if let Some(dir) = input.attachments_dir {
        directories.push(json!(dir));
    }
    if let Some(dir) = input.custom_skills_dir {
        directories.push(json!(dir));
    }
    if let Some(settings) = input.settings {
        directories.extend(
            cli_args::add_directories(&settings.launch_args)
                .into_iter()
                .map(Value::from),
        );
    }
    if !directories.is_empty() {
        options.insert("additionalDirectories".into(), Value::Array(directories));
    }
    if let Some(cwd) = input.cwd {
        options.insert("cwd".into(), json!(cwd));
    }

    let mut hooks = Map::new();
    if device_instructions {
        hooks.insert("SubagentStart".into(), json!([{}]));
    }
    if input.on_stop {
        hooks.insert("Stop".into(), json!([{}]));
    }
    QueryStart {
        options,
        callbacks: input.callbacks,
        hooks,
    }
}

/// What the `SubagentStart` hook answers: native subagents start from their task, not this
/// session's system prompt, so they get the device instructions here.
pub fn subagent_start_hook_output() -> Value {
    json!({
        "hookSpecificOutput": {
            "hookEventName": "SubagentStart",
            "additionalContext": *TERN_DEVICE_TOOL_INSTRUCTIONS_WITH_TOOL_SEARCH,
        },
    })
}

/// A number as JavaScript writes it in JSON.
fn number_value(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        json!(number as i64)
    } else if number.is_finite() {
        json!(number)
    } else {
        Value::Null
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selection() -> ModelSelection {
        serde_json::from_value(json!({ "instanceId": "claudeAgent", "model": "claude-opus-5-5" }))
            .unwrap()
    }

    fn input<'a>(
        selection: &'a ModelSelection,
        settings: Option<&'a InstanceSettings>,
    ) -> OptionsInput<'a> {
        OptionsInput {
            model_selection: selection,
            catalog: None,
            native_thread_id: "native",
            title: None,
            resume: false,
            resume_session_at: None,
            cwd: Some("/workspace"),
            workspace: None,
            scratch: false,
            attachments_dir: None,
            custom_skills_dir: None,
            settings,
            prompt_suggestions: false,
            sdk_settings: None,
            environment: None,
            mcp_servers: None,
            agent_feedback: None,
            device_tools_available: false,
            native_subagents: false,
            tools: None,
            allowed_tools: None,
            disallowed_tools: None,
            permission_mode: Some("default"),
            callbacks: Callbacks::default(),
            on_stop: false,
            supported_dialog_kinds: None,
            allow_dangerously_skip_permissions: false,
            append_system_prompt_file_text: None,
            tool_search_override: false,
        }
    }

    fn launch(args: &str) -> InstanceSettings {
        InstanceSettings {
            launch_args: args.into(),
            ..InstanceSettings::default()
        }
    }

    #[test]
    fn permission_launch_arguments_fold_into_the_sdks_mode() {
        let selection = selection();
        for (args, expected) in [
            ("--permission-mode acceptEdits", "acceptEdits"),
            ("--dangerously-skip-permissions", "bypassPermissions"),
            (
                "--dangerously-skip-permissions --permission-mode plan",
                "plan",
            ),
            ("--verbose", "default"),
        ] {
            let settings = launch(args);
            let start = query_start(&input(&selection, Some(&settings)));
            assert_eq!(start.options["permissionMode"], expected, "{args}");
            let extra = &start.options["extraArgs"];
            assert!(extra.get("permission-mode").is_none(), "{args}");
            assert!(
                extra.get("dangerously-skip-permissions").is_none(),
                "{args}"
            );
        }
    }

    #[test]
    fn operands_after_a_double_dash_are_not_sdk_flags() {
        let selection = selection();
        let settings = launch("--thinking-display summarized -- --thinking-display omitted");
        let start = query_start(&input(&selection, Some(&settings)));
        assert_eq!(
            start.options["thinking"],
            json!({ "type": "adaptive", "display": "summarized" })
        );
        assert_eq!(
            start.options["extraArgs"],
            json!({ "thinking-display": "summarized" })
        );
        assert_eq!(
            start.options["settings"],
            json!({ "showThinkingSummaries": true })
        );

        let omitted = launch("--thinking-display omitted");
        let start = query_start(&input(&selection, Some(&omitted)));
        assert!(start.options.get("thinking").is_none());
        assert!(start.options.get("settings").is_none());
    }

    #[test]
    fn folders_and_plugins_reach_claude_in_order() {
        let selection = selection();
        let settings = launch(
            r#"--add-dir ../apps ../lib --verbose --add-dir=/shared --plugin-dir ./a --plugin-dir=./b.zip --append-system-prompt "--plugin-dir=./prompt""#,
        );
        let workspace = json!({
            "folders": [{ "name": "api", "path": "/repos/api", "isGitRepository": true }],
            "extraRoots": ["/repos/api"],
        });
        let start = query_start(&OptionsInput {
            workspace: Some(&workspace),
            attachments_dir: Some("/attachments"),
            custom_skills_dir: Some("/userdata/skills"),
            ..input(&selection, Some(&settings))
        });
        assert_eq!(
            start.options["additionalDirectories"],
            json!([
                "/workspace",
                "/repos/api",
                "/attachments",
                "/userdata/skills",
                "../apps",
                "../lib",
                "/shared"
            ])
        );
        assert_eq!(
            start.options["plugins"],
            json!([{ "type": "local", "path": "./a" }, { "type": "local", "path": "./b.zip" }])
        );
        assert_eq!(
            start.options["extraArgs"],
            json!({ "verbose": null, "thinking-display": "summarized" })
        );
        let append = start.options["systemPrompt"]["append"].as_str().unwrap();
        assert!(append.contains("- api (Git repository): /repos/api\n</workspace_folders>"));
        // The launch argument's text follows tern's, after a blank line.
        assert!(append.ends_with("\n\n--plugin-dir=./prompt"));

        // A bare --plugin-dir still reaches Claude, which says the path is missing.
        let bare = launch("--plugin-dir --verbose");
        let start = query_start(&input(&selection, Some(&bare)));
        assert!(start.options.get("plugins").is_none());
        assert_eq!(start.options["extraArgs"]["plugin-dir"], Value::Null);
    }

    #[test]
    fn the_append_file_comes_before_the_inline_text_with_one_newline_trimmed() {
        let selection = selection();
        let settings = launch("--append-system-prompt 'Inline.'");
        let start = query_start(&OptionsInput {
            append_system_prompt_file_text: Some("From file.\n\n"),
            ..input(&selection, Some(&settings))
        });
        let append = start.options["systemPrompt"]["append"].as_str().unwrap();
        assert!(append.ends_with("\n\nFrom file.\n\n\nInline."));
    }

    #[test]
    fn settings_env_carries_the_overrides_claude_code_ranks_above_its_files() {
        let selection = selection();
        let mut sdk = Map::new();
        sdk.insert("env".into(), json!({ "OTHER": "kept" }));
        let settings = InstanceSettings {
            auto_compact_window: "400000".into(),
            ..InstanceSettings::default()
        };
        let start = query_start(&OptionsInput {
            sdk_settings: Some(SdkSettings::Object(sdk)),
            tool_search_override: true,
            ..input(&selection, Some(&settings))
        });
        assert_eq!(
            start.options["settings"],
            json!({
                "env": {
                    "OTHER": "kept",
                    "CLAUDE_CODE_AUTO_COMPACT_WINDOW": "400000",
                    "ENABLE_TOOL_SEARCH": "true",
                },
                "autoCompactWindow": 400000,
                "showThinkingSummaries": true,
            })
        );

        // A settings file path cannot take keys, so it goes through as it is.
        let start = query_start(&OptionsInput {
            sdk_settings: Some(SdkSettings::File("/s.json".into())),
            tool_search_override: true,
            ..input(&selection, None)
        });
        assert_eq!(start.options["settings"], json!("/s.json"));
    }

    #[test]
    fn the_orchestration_instructions_and_device_hook_need_tern_mcp() {
        let selection = selection();
        let mut servers = Map::new();
        servers.insert(TERN_MCP_SERVER.into(), json!({ "type": "http" }));
        let start = query_start(&OptionsInput {
            mcp_servers: Some(&servers),
            device_tools_available: true,
            on_stop: true,
            resume: true,
            ..input(&selection, None)
        });
        assert_eq!(start.options["resume"], "native");
        assert!(start.options.get("sessionId").is_none());
        let append = start.options["systemPrompt"]["append"].as_str().unwrap();
        assert!(append.contains(BACKGROUND_WAIT_INSTRUCTIONS));
        assert!(append.contains(SEND_TO_USER_INSTRUCTIONS));
        assert_eq!(
            start.hooks,
            json!({ "SubagentStart": [{}], "Stop": [{}] })
                .as_object()
                .unwrap()
                .clone()
        );

        let plain = query_start(&input(&selection, None));
        assert_eq!(plain.options["sessionId"], "native");
        let append = plain.options["systemPrompt"]["append"].as_str().unwrap();
        assert!(!append.contains(BACKGROUND_WAIT_INSTRUCTIONS));
        assert!(plain.hooks.is_empty());
    }

    #[test]
    fn a_delegated_child_takes_the_subagent_cache_ttl_unless_set() {
        let env = Map::new();
        let child = query_environment(&env, true, Some("5m"), false);
        assert_eq!(
            child.get("CLAUDE_CODE_PROMPT_CACHE_TTL"),
            Some(&json!("5m"))
        );
        assert!(query_environment(&env, false, Some("5m"), false).is_empty());
        let mut set = Map::new();
        set.insert("CLAUDE_CODE_PROMPT_CACHE_TTL".into(), json!("1h"));
        assert_eq!(
            query_environment(&set, true, Some("5m"), false)["CLAUDE_CODE_PROMPT_CACHE_TTL"],
            "1h"
        );
        // A resumed session waits for its MCP servers.
        assert_eq!(
            query_environment(&env, false, None, true)["MCP_CONNECTION_NONBLOCKING"],
            "0"
        );
    }

    #[test]
    fn tool_search_is_pinned_on_only_for_a_share_claude_would_not_send_in_full() {
        for value in ["auto", "auto:10", "auto:99.5", "auto:x", "auto:Infinity"] {
            assert!(tool_search_override(Some(value)), "{value}");
        }
        for value in [
            "true",
            "false",
            "auto:0",
            "auto:-5",
            "auto:100",
            "auto:1e2",
            "auto:1_000",
            "auto:1,000",
            "AUTO",
        ] {
            assert!(!tool_search_override(Some(value)), "{value}");
        }
        assert!(!tool_search_override(None));
    }

    #[test]
    fn the_mcp_session_adds_terns_server_and_pre_approves_only_its_tools() {
        let session = McpSession {
            endpoint: "http://127.0.0.1:1/mcp".into(),
            authorization_header: "Bearer t".into(),
            servers: vec![
                json!({ "name": "fs", "transport": { "type": "stdio", "command": "fs", "args": ["-v"], "env": [
                    { "name": "TOKEN", "value": "", "valueRedacted": true },
                    { "name": "MODE", "value": "ro" },
                ] } }),
                json!({ "name": "web", "transport": { "type": "http", "url": "https://w", "headers": [] } }),
            ],
            disabled_skills: vec!["deploy".into()],
        };
        let asked = ["Read".to_owned(), TERN_MCP_TOOL_WILDCARD.to_owned()];
        let overrides = mcp_query_overrides(Some(&session), false, Some(&asked));
        assert_eq!(
            overrides.allowed_tools,
            Some(vec!["Read".to_owned(), TERN_MCP_TOOL_WILDCARD.to_owned()])
        );
        assert_eq!(
            Value::Object(overrides.mcp_servers.unwrap()),
            json!({
                "fs": { "type": "stdio", "command": "fs", "args": ["-v"], "env": { "MODE": "ro" } },
                "web": { "type": "http", "url": "https://w", "headers": {} },
                "tern": {
                    "type": "http",
                    "url": "http://127.0.0.1:1/mcp",
                    "headers": { "Authorization": "Bearer t" },
                    "timeout": TERN_MCP_TOOL_TIMEOUT_MS,
                },
            })
        );
        assert_eq!(
            overrides.sdk_settings.map(Value::Object),
            Some(json!({ "skillOverrides": { "deploy": "off" } }))
        );
        let read_only = mcp_query_overrides(Some(&session), true, None);
        assert_eq!(
            read_only.allowed_tools.unwrap().len(),
            READ_ONLY_TERN_MCP_ALLOWED_TOOLS.len()
        );
        assert_eq!(
            mcp_query_overrides(None, false, None),
            McpOverrides::default()
        );
    }

    #[test]
    fn a_skill_either_settings_turn_off_stays_off() {
        let object = |value: Value| value.as_object().cloned();
        let merged = with_thread_skill_settings(
            object(json!({ "model": "x", "skillOverrides": { "a": "off", "b": "on" } })),
            object(json!({ "skillOverrides": { "b": "off" } })),
        );
        assert_eq!(
            merged.map(Value::Object),
            Some(json!({ "model": "x", "skillOverrides": { "a": "off", "b": "off" } }))
        );
        assert_eq!(
            with_thread_skill_settings(None, object(json!({ "k": 1 }))).map(Value::Object),
            Some(json!({ "k": 1 }))
        );
    }

    #[test]
    fn terns_hooks_run_after_the_launch_arguments_own() {
        let object = |value: Value| value.as_object().cloned();
        let mut overrides = McpOverrides::default();
        with_custom_hooks(&mut overrides, object(json!({ "Stop": ["tern"] })));
        with_custom_hooks(&mut overrides, Some(Map::new()));
        let merged = with_thread_skill_settings(
            object(json!({ "hooks": { "Stop": ["own"], "PreToolUse": ["own"] } })),
            overrides.sdk_settings,
        );
        assert_eq!(
            merged.map(|merged| merged["hooks"].clone()),
            Some(json!({ "Stop": ["own", "tern"], "PreToolUse": ["own"] }))
        );
    }

    #[test]
    fn scratch_threads_carry_the_scratch_workspace_instructions() {
        let selection = selection();
        let plain = query_start(&input(&selection, None));
        let plain_append = plain.options["systemPrompt"]["append"].as_str().unwrap();
        assert!(!plain_append.contains("<scratch_workspace>"));

        let scratch = query_start(&OptionsInput {
            scratch: true,
            ..input(&selection, None)
        });
        let scratch_append = scratch.options["systemPrompt"]["append"].as_str().unwrap();
        assert!(
            scratch_append
                .contains(tern_server_provider::instructions::SCRATCH_WORKSPACE_INSTRUCTIONS)
        );
    }
}
