//! The capabilities probe (`probeClaudeCapabilities` in `provider/ClaudeProvider.ts`) over
//! tern's pipe to the Claude agent SDK: Claude Code starts with a prompt that never comes, so
//! nothing reaches the model, and reports its account, models and commands, then its usage
//! limits and settings when asked.

use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_claude::adapter::instance::Instance as ClaudeSettings;
use tern_server_claude::pipe::{ClaudeSdk, Probe, SdkError};

use super::models::{self, EffortCaps};

/// Bedrock's start, with `awsAuthRefresh`, takes longer than a first-party sign-in
/// (`CAPABILITIES_PROBE_TIMEOUT_MS`).
pub const TIMEOUT: Duration = Duration::from_secs(25);

/// Where a managed `managed-mcp.json` would be, which excludes other MCP config and forbids
/// `--strict-mcp-config`.
fn managed_mcp_config() -> &'static str {
    if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode/managed-mcp.json"
    } else if cfg!(windows) {
        "C:\\Program Files\\ClaudeCode\\managed-mcp.json"
    } else {
        "/etc/claude-code/managed-mcp.json"
    }
}

/// `buildClaudeCapabilitiesProbeQueryOptions`. Hooks are off so a health check never runs
/// SessionStart, and no MCP server starts.
pub fn options(instance: &ClaudeSettings, cwd: &str) -> Map<String, Value> {
    let mut env = instance.environment.clone();
    env.insert("MISE_OFFLINE".into(), json!("1"));
    // Claude.ai's MCP servers are found outside the files `mcpServers` replaces.
    env.insert("ENABLE_CLAUDEAI_MCP_SERVERS".into(), json!("false"));
    // Without it, Windows walks the process tree on every check.
    env.remove("FORCE_CODE_TERMINAL");
    env.insert("CLAUDE_CODE_AUTO_CONNECT_IDE".into(), json!("0"));
    env.insert("CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL".into(), json!("1"));
    let mut options = Map::new();
    options.insert("persistSession".into(), json!(false));
    options.insert(
        "pathToClaudeCodeExecutable".into(),
        json!(instance.settings.binary_path),
    );
    options.insert("settingSources".into(), json!(["user", "project", "local"]));
    options.insert("settings".into(), json!({ "disableAllHooks": true }));
    options.insert("allowedTools".into(), json!([]));
    options.insert("mcpServers".into(), json!({}));
    if !std::path::Path::new(managed_mcp_config()).exists() {
        options.insert("strictMcpConfig".into(), json!(true));
    }
    options.insert("env".into(), Value::Object(env));
    options.insert("cwd".into(), json!(cwd));
    options
}

/// `resolveProviderProbeTimeoutMs`: `T3CODE_CLAUDE_PROBE_TIMEOUT_MS` may only lengthen a
/// deadline.
pub fn timeout(instance: &ClaudeSettings, default: Duration) -> Duration {
    instance
        .environment
        .get("T3CODE_CLAUDE_PROBE_TIMEOUT_MS")
        .and_then(Value::as_str)
        .and_then(|text| text.trim().parse::<u64>().ok())
        .map(Duration::from_millis)
        .filter(|timeout| *timeout > default && timeout.as_millis() <= 2_147_483_647)
        .unwrap_or(default)
}

/// What the probe found (`ClaudeCapabilitiesProbe`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Capabilities {
    pub email: Option<String>,
    pub workspace_id: Option<String>,
    pub subscription_type: Option<String>,
    pub token_source: Option<String>,
    pub api_key_source: Option<String>,
    /// `firstParty`, `bedrock` and so on; only `firstParty` signs in with OAuth.
    pub api_provider: Option<String>,
    pub slash_commands: Vec<Value>,
    /// The CLI's models (`init.models`), when it listed any.
    pub models: Option<Vec<Value>>,
    /// `{rate_limits_available, rate_limits}` of a usage read that answered; none when it failed.
    pub usage: Option<Value>,
    pub usage_checked_at: Option<String>,
    pub effort_caps: Option<Vec<EffortCaps>>,
}

impl Capabilities {
    /// `withoutUsage`: a fallback keeps the account, never the limits.
    pub fn without_usage(mut self) -> Self {
        self.usage = None;
        self.usage_checked_at = None;
        self
    }
}

/// Why the probe has no answer.
#[derive(Clone, Debug, PartialEq)]
pub enum ProbeFailure {
    TimedOut(Duration),
    Failed(String),
    /// The Claude Agent SDK is not installed.
    SdkMissing,
}

/// Runs the probe within `timeout`: `usage` and `settings` read those too.
pub async fn run(
    sdk: &dyn ClaudeSdk,
    options: Map<String, Value>,
    usage: bool,
    settings: bool,
    timeout: Duration,
) -> Result<Capabilities, ProbeFailure> {
    let probe = Probe {
        options,
        usage,
        settings,
        finish: false,
    };
    let answer = tokio::time::timeout(timeout, sdk.probe(probe)).await;
    let checked_at = super::now();
    match answer {
        Err(_) => Err(ProbeFailure::TimedOut(timeout)),
        Ok(Err(SdkError::Missing)) => Err(ProbeFailure::SdkMissing),
        Ok(Err(error)) => {
            tracing::warn!(%error, "Claude capability probe failed.");
            Err(ProbeFailure::Failed(error.to_string()))
        }
        Ok(Ok(answer)) => Ok(read(&answer, &checked_at)),
    }
}

fn trimmed(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The probe's answer, `{init, usage?, settings?}`, read leniently.
pub fn read(answer: &Value, checked_at: &str) -> Capabilities {
    let init = &answer["init"];
    let account = |key: &str| init["account"][key].as_str().map(str::to_owned);
    let usage = answer["usage"].get("ok").map(|ok| {
        let mut usage = Map::new();
        for key in ["rate_limits_available", "rate_limits"] {
            if let Some(value) = ok.get(key) {
                usage.insert(key.into(), value.clone());
            }
        }
        Value::Object(usage)
    });
    Capabilities {
        email: account("email"),
        workspace_id: None,
        subscription_type: account("subscriptionType"),
        token_source: account("tokenSource"),
        api_key_source: account("apiKeySource"),
        api_provider: account("apiProvider"),
        slash_commands: slash_commands(init["commands"].as_array().map(Vec::as_slice)),
        models: init["models"]
            .as_array()
            .filter(|models| !models.is_empty())
            .cloned(),
        usage_checked_at: usage.as_ref().map(|_| checked_at.to_owned()),
        usage,
        effort_caps: answer["settings"].get("ok").and_then(models::effort_caps),
    }
}

/// `parseClaudeInitializationCommands`.
fn slash_commands(commands: Option<&[Value]>) -> Vec<Value> {
    let commands = commands.unwrap_or_default().iter().filter_map(|command| {
        let name = trimmed(&command["name"])?;
        let mut parsed = json!({ "name": name });
        if let Some(description) = trimmed(&command["description"]) {
            parsed["description"] = json!(description);
        }
        if let Some(hint) = trimmed(&command["argumentHint"]) {
            parsed["input"] = json!({ "hint": hint });
        }
        Some(parsed)
    });
    dedupe_slash_commands(commands)
}

/// `COMPACT_SLASH_COMMAND`, which every Claude snapshot offers first.
pub fn compact() -> Value {
    json!({ "name": "compact", "description": "Summarize the conversation and reduce context usage" })
}

/// `dedupeSlashCommands`: one command per name, case aside. The first keeps its place and a
/// later one only fills what it lacks.
pub fn dedupe_slash_commands(commands: impl IntoIterator<Item = Value>) -> Vec<Value> {
    let mut deduped: Vec<Value> = Vec::new();
    for command in commands {
        let Some(name) = trimmed(&command["name"]) else {
            continue;
        };
        let key = name.to_lowercase();
        let existing = deduped.iter_mut().find(|known| {
            known["name"]
                .as_str()
                .is_some_and(|known| known.to_lowercase() == key)
        });
        let Some(existing) = existing else {
            let mut command = command;
            command["name"] = json!(name);
            deduped.push(command);
            continue;
        };
        if trimmed(&existing["description"]).is_none()
            && let Some(description) = command.get("description").filter(truthy_text)
        {
            existing["description"] = description.clone();
        }
        if trimmed(&existing["input"]["hint"]).is_none()
            && let Some(hint) = command["input"].get("hint").filter(truthy_text)
        {
            existing["input"] = json!({ "hint": hint });
        }
    }
    deduped
}

fn truthy_text(value: &&Value) -> bool {
    value.as_str().is_some_and(|text| !text.is_empty())
}
