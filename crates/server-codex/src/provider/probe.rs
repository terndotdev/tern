//! A status check's app-server (`probeCodexAppServerProvider`, `withCodexAppServerClient` and
//! the discovery deadline in `CodexProvider.ts`): it starts, says who is signed in, and within
//! the check's time lists the models, the skills, its config and the login's usage.
//!
//! The answer comes back at once, and the process stops later: Codex runs `git` (and `ssh`) for
//! plugin marketplaces at launch and does not wait for them, so killing it mid-fetch strands
//! `ssh` in an agent request. It runs in a process group of its own (on Windows in a job), and is
//! stopped once nothing else runs in there, or after a minute.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use super::launch;
use super::{models, usage};
use crate::{Client, Error, Event};

/// How long the probe's own discovery stops short of the check's time.
const DISCOVERY_MARGIN: Duration = Duration::from_millis(250);
/// How long Codex may take to write a catalog newer than the probe.
const CATALOG_REFRESH_TIMEOUT: Duration = Duration::from_secs(3);
const CATALOG_REFRESH_POLL: Duration = Duration::from_millis(100);
/// How long the process may finish its startup work after the probe answered.
const STARTUP_WORK_GRACE: Duration = Duration::from_secs(60);
const STARTUP_WORK_POLL: Duration = Duration::from_millis(500);

/// The version in `initialize`'s `userAgent`, as `codex_cli_rs/0.166.0 (...)` writes it.
#[expect(
    clippy::expect_used,
    reason = "the fixed short regex uses supported syntax"
)]
static USER_AGENT_VERSION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"/(\S+)").expect("a valid pattern"));

/// How long Codex gets to answer where a check goes on without the answer. A test whose stand-in
/// must answer gives it longer, so that a slow computer does not change what it reads.
#[derive(Clone, Copy, Debug)]
pub struct Waits {
    /// For `config/read`, without which a check does not ask for the usage.
    pub config: Duration,
    /// For a Codex on `PATH` to say its version and that it has an app-server, before tern looks
    /// for one of its own.
    pub local: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            config: Duration::from_secs(3),
            local: Duration::from_secs(5),
        }
    }
}

/// What a check found about the login.
#[derive(Clone, Debug)]
pub enum RateLimits {
    /// `account/rateLimits/read`'s answer.
    Read(Value),
    /// Why it could not be read, in words for the person.
    Failed(String),
}

/// `CodexAppServerProviderSnapshot`.
#[derive(Clone, Debug, Default)]
pub struct ProbeSnapshot {
    /// `account/read`'s answer.
    pub account: Value,
    pub version: Option<String>,
    /// None when Codex did not list its models within the check's time.
    pub models: Option<Vec<Value>>,
    pub endpoint: Option<String>,
    pub native_usage: bool,
    pub rate_limits: Option<RateLimits>,
    pub service_tier: Option<String>,
    /// None while Codex's config is unread.
    pub daybreak_enabled: Option<bool>,
    pub cyber_unavailable: bool,
    pub skills: Vec<Value>,
    /// The hooks Codex runs from its own layers (`parse_hooks`).
    pub hooks: Vec<Value>,
}

/// How a probe's app-server starts.
pub struct Launch {
    pub binary_path: String,
    /// `app-server` and its arguments.
    pub args: Vec<String>,
    pub home_path: Option<String>,
    pub cwd: PathBuf,
    /// The probe's environment, before the originator and `CODEX_HOME`.
    pub environment: HashMap<String, String>,
    /// Held until the process stops, such as a managed instance's token grant.
    pub guard: Option<Box<dyn Send>>,
    /// The skill folders it gets beside its own (`crate::skill_roots`), so its list has them.
    pub skill_roots: Vec<PathBuf>,
}

/// Why a probe failed.
#[derive(Debug)]
pub enum ProbeError {
    /// The executable did not start.
    Spawn,
    /// It started, then failed, in upstream's words.
    Failed(String),
}

/// The app-server client's error in upstream's words (`effect-codex-app-server/errors.ts`).
pub fn error_message(error: &Error) -> String {
    match error {
        Error::Rpc(reply) => reply.message.clone(),
        Error::Closed => "Codex App Server process exited".into(),
        Error::Decode(method) => {
            format!("Codex App Server protocol operation 'decode' failed for method '{method}'.")
        }
        Error::FrameTooLarge => "Codex App Server protocol operation 'read' failed.".into(),
        Error::Transport(_) => "Codex App Server transport operation 'read' failed.".into(),
        Error::Timeout(_) | Error::Busy | Error::Encode => {
            "Codex App Server transport operation 'write' failed.".into()
        }
        other => other.to_string(),
    }
}

/// A probe's app-server, stopped when dropped once its startup work is done.
pub struct Opened {
    client: Option<Client>,
    /// In a mutex only so the app-server can be shared across tasks.
    guard: std::sync::Mutex<Option<Box<dyn Send>>>,
    pub initialize: Value,
}

impl Opened {
    pub fn client(&self) -> &Client {
        #[expect(
            clippy::expect_used,
            reason = "construction stores Some and only Drop takes it"
        )]
        let client = self.client.as_ref().expect("the client lives until drop");
        client
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let Some(client) = self.client.take() else {
            return;
        };
        let guard = self
            .guard
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    let _ = tokio::time::timeout(STARTUP_WORK_GRACE, idle(&client)).await;
                    drop(client);
                    drop(guard);
                });
            }
            Err(_) => {
                drop(client);
                drop(guard);
            }
        }
    }
}

/// Waits until nothing but the app-server itself runs of what it started.
async fn idle(client: &Client) {
    while platform::is_busy(client).await {
        tokio::time::sleep(STARTUP_WORK_POLL).await;
    }
}

#[cfg(unix)]
mod platform {
    use crate::Client;

    /// `codexProcessGroupIsBusy`: a failed `pgrep` counts as idle.
    pub(super) async fn is_busy(client: &Client) -> bool {
        let Some(pid) = client.pid() else {
            return false;
        };
        let Ok(output) = tokio::process::Command::new("pgrep")
            .args(["-g", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
        else {
            return false;
        };
        String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            let line = line.trim();
            !line.is_empty() && line.parse::<u32>().ok() != Some(pid)
        })
    }

    pub(super) fn own_group(command: &mut tokio::process::Command) {
        command.process_group(0);
    }
}

#[cfg(windows)]
mod platform {
    use crate::Client;

    /// A job that cannot be read counts as idle.
    pub(super) async fn is_busy(client: &Client) -> bool {
        client.tree().running().is_ok_and(|programs| programs > 1)
    }

    /// [`Client::spawn`] already runs it in a job of its own.
    pub(super) fn own_group(_command: &mut tokio::process::Command) {}
}

/// `buildCodexInitializeParams` with tern's name.
pub fn initialize_params(version: &str) -> Value {
    json!({
        "clientInfo": { "name": "tern", "title": "tern", "version": version },
        "capabilities": { "experimentalApi": true },
    })
}

/// `withCodexAppServerClient`: starts and initializes an app-server in its own process group.
pub async fn open(launch: Launch, version: &str) -> Result<Opened, ProbeError> {
    let environment = launch::process_environment(&launch.environment, launch.home_path.as_deref());
    let mut command = launch::command(&launch.binary_path, &launch.args, &environment, &launch.cwd);
    platform::own_group(&mut command);
    let (client, incoming) = Client::spawn(command).map_err(|_| ProbeError::Spawn)?;
    tokio::spawn(drain(incoming));
    let mut opened = Opened {
        client: Some(client),
        guard: std::sync::Mutex::new(launch.guard),
        initialize: Value::Null,
    };
    opened.initialize = opened
        .client()
        .request("initialize", initialize_params(version))
        .await
        .map_err(|error| ProbeError::Failed(error_message(&error)))?;
    opened
        .client()
        .notify("initialized", Value::Null)
        .await
        .map_err(|error| ProbeError::Failed(error_message(&error)))?;
    crate::skill_roots::hand(opened.client(), &launch.skill_roots).await;
    Ok(opened)
}

/// Reads what the app-server sends so its reader never stalls; a probe answers no question.
async fn drain(mut incoming: crate::Incoming) {
    while let Some(event) = incoming.recv().await {
        if let Event::Request { method, .. } = event {
            tracing::debug!(%method, "a Codex status probe ignored a request");
        }
    }
}

/// `withCodexDiscoveryDeadline`: `work` within `cap` and the deadline; none when out of time.
async fn within<T>(
    deadline: Instant,
    cap: Option<Duration>,
    work: impl Future<Output = T>,
) -> Option<T> {
    let mut remaining = deadline.saturating_duration_since(Instant::now());
    if let Some(cap) = cap {
        remaining = remaining.min(cap);
    }
    if remaining.is_zero() {
        return None;
    }
    tokio::time::timeout(remaining, work).await.ok()
}

/// `requestAllCodexModels`: every page of `model/list`.
pub async fn list_models(client: &Client) -> Result<Vec<Value>, Error> {
    let mut listed = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let params = match &cursor {
            Some(cursor) => json!({ "cursor": cursor }),
            None => json!({}),
        };
        let response = client.request("model/list", params).await?;
        listed.extend(models::parse_model_list(&response));
        cursor = response["nextCursor"]
            .as_str()
            .filter(|cursor| !cursor.is_empty())
            .map(str::to_owned);
        if cursor.is_none() {
            return Ok(listed);
        }
    }
}

/// When `models_cache.json` in `codex_home` was last fetched, in milliseconds.
fn catalog_fetched_at(codex_home: &Path) -> Option<i64> {
    let text = std::fs::read_to_string(codex_home.join("models_cache.json")).ok()?;
    let stamp: Value = serde_json::from_str(&text).ok()?;
    tern_server_wire::time::parse_millis(stamp["fetched_at"].as_str()?)
}

/// `requestCodexChatGptModels`: the backend tailors the catalog to each originator and Codex
/// refreshes it at startup, so the list waits for a write newer than this process.
async fn chatgpt_models(
    client: &Client,
    codex_home: &Path,
    spawned_at: i64,
    deadline: Instant,
) -> Result<Option<Vec<Value>>, Error> {
    let Some(first) = within(deadline, None, list_models(client)).await else {
        return Ok(None);
    };
    let first = first?;
    let refreshed = within(deadline, Some(CATALOG_REFRESH_TIMEOUT), async {
        while catalog_fetched_at(codex_home).is_none_or(|fetched| fetched < spawned_at) {
            tokio::time::sleep(CATALOG_REFRESH_POLL).await;
        }
    })
    .await;
    if refreshed.is_none() {
        tracing::warn!(
            "Codex did not refresh its model catalog in time; using the cached catalog."
        );
        return Ok(Some(first));
    }
    match within(deadline, None, list_models(client)).await {
        Some(second) => second.map(Some),
        None => Ok(Some(first)),
    }
}

/// The hooks of a `hooks/list` answer that Codex runs: on, and trusted or managed, from any layer
/// but the session's, where tern's own go (`tern_server_provider::custom_hooks`). Each is named by
/// its event as the hooks files write it, such as `PreToolUse`.
pub fn parse_hooks(response: &Value) -> Vec<Value> {
    let mut hooks: Vec<Value> = Vec::new();
    let listed = response["data"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| entry["hooks"].as_array().into_iter().flatten());
    for hook in listed {
        let runs = hook["enabled"] != json!(false)
            && matches!(hook["trustStatus"].as_str(), Some("trusted" | "managed"))
            && hook["source"] != "sessionFlags";
        let (Some(event), Some(command)) = (hook["eventName"].as_str(), hook["command"].as_str())
        else {
            continue;
        };
        if !runs || command.is_empty() {
            continue;
        }
        let mut chars = event.chars();
        let event: String = chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect())
            .unwrap_or_default();
        let mut row = json!({ "event": event, "command": command });
        if let Some(matcher) = hook["matcher"]
            .as_str()
            .filter(|matcher| !matcher.is_empty())
        {
            row["matcher"] = json!(matcher);
        }
        if !hooks.contains(&row) {
            hooks.push(row);
        }
    }
    hooks
}

/// `parseCodexSkillsListResponse`: the skills of `cwd`, else every listed folder's.
pub fn parse_skills(response: &Value, cwd: &str) -> Vec<Value> {
    let entries = response["data"].as_array().cloned().unwrap_or_default();
    let skills: Vec<Value> = match entries.iter().find(|entry| entry["cwd"] == cwd) {
        Some(entry) => entry["skills"].as_array().cloned().unwrap_or_default(),
        None => entries
            .iter()
            .flat_map(|entry| entry["skills"].as_array().cloned().unwrap_or_default())
            .collect(),
    };
    skills
        .iter()
        .map(|skill| {
            let mut parsed = json!({
                "name": skill["name"], "path": skill["path"], "enabled": skill["enabled"],
            });
            let text = |value: &Value| {
                value
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
            };
            if let Some(description) = text(&skill["description"]) {
                parsed["description"] = json!(description);
            }
            if let Some(scope) = text(&skill["scope"]) {
                parsed["scope"] = json!(scope);
            }
            if let Some(name) = text(&skill["interface"]["displayName"]) {
                parsed["displayName"] = json!(name);
            }
            let short = if skill["shortDescription"].is_null() {
                &skill["interface"]["shortDescription"]
            } else {
                &skill["shortDescription"]
            };
            if let Some(short) = text(short) {
                parsed["shortDescription"] = json!(short);
            }
            parsed
        })
        .collect()
}

/// `readCodexRateLimits`: usage is extra, so a failure or a slow answer only costs the usage.
pub async fn read_rate_limits(client: &Client, deadline: Instant) -> RateLimits {
    match within(
        deadline,
        None,
        client.request("account/rateLimits/read", Value::Null),
    )
    .await
    {
        None => RateLimits::Failed(usage::ReadFailure::Other.message()),
        Some(Ok(response)) => RateLimits::Read(response),
        Some(Err(error)) => RateLimits::Failed(usage::ReadFailure::of(&error).message()),
    }
}

/// What the probe's discovery reads beside the login.
pub struct Discovery {
    pub timeout: Duration,
    /// How long `config/read` may take ([`Waits::config`]).
    pub config_timeout: Duration,
    /// A managed instance's usage is ChatGPT's, not Codex's quota.
    pub skip_native_usage: bool,
}

/// `probeCodexAppServerProvider` on an opened app-server.
pub async fn probe(
    opened: &Opened,
    spawned_at: i64,
    started: Instant,
    discovery: &Discovery,
    cwd: &Path,
) -> Result<ProbeSnapshot, ProbeError> {
    let client = opened.client();
    let failed = |error: Error| ProbeError::Failed(error_message(&error));
    let version = opened.initialize["userAgent"]
        .as_str()
        .and_then(|agent| USER_AGENT_VERSION.captures(agent))
        .and_then(|captures| captures.get(1))
        .map(|version| version.as_str().to_owned());
    let account = client
        .request("account/read", json!({}))
        .await
        .map_err(failed)?;
    if account["account"].is_null() && account["requiresOpenaiAuth"] == true {
        return Ok(ProbeSnapshot {
            account,
            version,
            models: Some(Vec::new()),
            ..ProbeSnapshot::default()
        });
    }
    let deadline = started + discovery.timeout.saturating_sub(DISCOVERY_MARGIN);
    let cwd_text = cwd.display().to_string();
    let skills = within(
        deadline,
        None,
        client.request("skills/list", json!({ "cwds": [cwd_text] })),
    );
    let hooks = within(
        deadline,
        None,
        client.request("hooks/list", json!({ "cwds": [cwd_text] })),
    );
    let codex_home = PathBuf::from(opened.initialize["codexHome"].as_str().unwrap_or_default());
    let listed = async {
        if account["account"]["type"] == "chatgpt" {
            chatgpt_models(client, &codex_home, spawned_at, deadline).await
        } else {
            match within(deadline, None, list_models(client)).await {
                Some(models) => models.map(Some),
                None => Ok(None),
            }
        }
    };
    let config_and_usage = async {
        let config = within(
            deadline,
            Some(discovery.config_timeout),
            client.request("config/read", json!({ "includeLayers": false })),
        )
        .await
        .and_then(|read| {
            read.inspect_err(|error| tracing::debug!(%error, "Codex config read failed."))
                .ok()
        })
        .map(|response| response["config"].clone());
        let native = !discovery.skip_native_usage
            && config
                .as_ref()
                .is_some_and(|config| usage::spends_native_quota(&account, config));
        let rate_limits = if native {
            Some(read_rate_limits(client, deadline).await)
        } else {
            None
        };
        (config, native, rate_limits)
    };
    let (skills, hooks, listed, (config, native_usage, rate_limits)) =
        tokio::join!(skills, hooks, listed, config_and_usage);
    let models = listed.map_err(failed)?;
    let skills = match skills {
        Some(Ok(response)) => parse_skills(&response, &cwd_text),
        Some(Err(error)) => return Err(failed(error)),
        None => Vec::new(),
    };
    // A Codex that predates `hooks/list` only lists none.
    let hooks = match hooks {
        Some(Ok(response)) => parse_hooks(&response),
        Some(Err(error)) => {
            tracing::debug!(%error, "Codex did not list its hooks.");
            Vec::new()
        }
        None => Vec::new(),
    };
    let api_key = account["account"]["type"] == "apiKey";
    Ok(ProbeSnapshot {
        endpoint: config.as_ref().and_then(usage::custom_endpoint),
        native_usage,
        rate_limits,
        version,
        models,
        service_tier: config
            .as_ref()
            .and_then(|config| config["service_tier"].as_str())
            .map(str::to_owned),
        daybreak_enabled: config.as_ref().map(|config| config["daybreak"] == true),
        cyber_unavailable: api_key
            && config
                .as_ref()
                .is_none_or(|config| config["features"]["api_key_cyber_access_programs"] == false),
        skills,
        hooks,
        account,
    })
}

/// A whole check's probe: the outcome a row is built from. An app-server that fails after it
/// started still reports its version through `codex --version`.
pub async fn run(
    launch: Launch,
    discovery: Discovery,
    server_version: &str,
) -> super::status::Outcome {
    use super::status::Outcome;
    let fallback = (
        launch.binary_path.clone(),
        launch.home_path.clone(),
        launch.cwd.clone(),
        launch.environment.clone(),
    );
    let spawned_at = jiff::Timestamp::now().as_millisecond();
    let started = Instant::now();
    let cwd = launch.cwd.clone();
    let work = async {
        let opened = open(launch, server_version).await?;
        probe(&opened, spawned_at, started, &discovery, &cwd).await
    };
    match tokio::time::timeout(discovery.timeout, work).await {
        Err(_) => Outcome::TimedOut,
        Ok(Ok(snapshot)) => Outcome::Answered(Box::new(snapshot)),
        Ok(Err(ProbeError::Spawn)) => Outcome::SpawnFailed,
        Ok(Err(ProbeError::Failed(message))) => {
            let (binary, home, cwd, environment) = fallback;
            let version = launch::cli_version(&binary, home.as_deref(), &cwd, &environment).await;
            Outcome::Failed { message, version }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_hooks_codex_runs_from_its_own_layers_are_listed() {
        let hook = |source: &str, trust: &str, command: &str| {
            json!({ "eventName": "preToolUse", "matcher": "^Bash$", "command": command,
                    "source": source, "trustStatus": trust, "enabled": true })
        };
        let mut off = hook("user", "trusted", "off");
        off["enabled"] = json!(false);
        let response = json!({ "data": [{ "cwd": "/srv", "hooks": [
            hook("user", "trusted", "a"), hook("system", "managed", "b"),
            hook("user", "untrusted", "c"), hook("sessionFlags", "trusted", "d"), off,
        ]}, { "cwd": "/other", "hooks": [hook("user", "trusted", "a")] }]});
        assert_eq!(
            parse_hooks(&response),
            [
                json!({ "event": "PreToolUse", "matcher": "^Bash$", "command": "a" }),
                json!({ "event": "PreToolUse", "matcher": "^Bash$", "command": "b" }),
            ]
        );
    }

    #[test]
    fn skills_read_from_the_asked_folder_with_their_interface_names() {
        let response = json!({ "data": [
            { "cwd": "/other", "skills": [{ "name": "x", "path": "/x", "enabled": true }] },
            { "cwd": "/srv", "skills": [{ "name": "y", "path": "/y", "enabled": false,
                "description": "", "scope": "user",
                "interface": { "displayName": "Why", "shortDescription": "short" } }] },
        ] });
        assert_eq!(
            parse_skills(&response, "/srv"),
            [
                json!({ "name": "y", "path": "/y", "enabled": false, "scope": "user",
                     "displayName": "Why", "shortDescription": "short" })
            ]
        );
        assert_eq!(parse_skills(&response, "/nowhere").len(), 2);
    }
}
