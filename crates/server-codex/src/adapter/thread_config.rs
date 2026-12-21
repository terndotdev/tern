//! App-server configuration for one application thread. The prepared MCP
//! session belongs to the application thread that opened this adapter session.

use std::path::PathBuf;

use serde_json::{Map, Value, json};
use tern_server_provider::custom_hooks;
use tern_server_wire::own_tools;

use crate::Session;

/// The names tern's own MCP server is registered under, and so the ones Codex gives for it.
pub(super) const OWN_SERVERS: [&str; 2] = [own_tools::SERVER, own_tools::DIRECT_SERVER];
const THREAD_ENV: &str = "TERN_THREAD_ID";
const DIRECT_TOOLS: &[&str] = &["tern_thread_wait", "delegate_task"];
const AGENT_TOOL_TIMEOUT_SECS: u64 = 65 * 60;

#[derive(Clone)]
pub(super) struct ThreadConfig {
    thread: Option<String>,
    mcp: Value,
    /// The folder of the hooks the user writes in tern (`CodexHost::hooks_root`).
    hooks_root: Option<PathBuf>,
}

impl ThreadConfig {
    pub(super) fn from_session(input: &mut Value) -> Self {
        let thread = input["threadId"].as_str().map(str::to_owned);
        let mcp = input
            .as_object_mut()
            .and_then(|fields| fields.shift_remove("mcpSession"))
            .unwrap_or_default();
        Self {
            thread,
            mcp,
            hooks_root: None,
        }
    }

    pub(super) fn with_hooks(mut self, root: Option<PathBuf>) -> Self {
        self.hooks_root = root;
        self
    }

    pub(super) async fn for_thread(
        &self,
        session: &Session,
        thread: &str,
        cwd: &str,
    ) -> Map<String, Value> {
        let stdio = session
            .client()
            .request("config/read", json!({"cwd": cwd, "includeLayers": false}))
            .await
            .ok()
            .and_then(|value| value["config"]["mcp_servers"].as_object().cloned())
            .unwrap_or_default();
        let mut config = self.settings(thread, &stdio);
        // Read as each thread starts or resumes, so a new thread runs the hooks saved last. They
        // carry the trust Codex asks of a hook, and run beside the hooks of Codex's own layers.
        if let Some(hooks) = self
            .hooks_root
            .as_deref()
            .and_then(custom_hooks::read_codex)
        {
            config.insert("hooks".into(), Value::Object(hooks));
        }
        config
    }

    fn settings(&self, thread: &str, stdio: &Map<String, Value>) -> Map<String, Value> {
        let mut config = Map::from_iter([
            ("tools.update_plan.enabled".into(), json!(true)),
            ("mcp_optional_startup_grace_ms".into(), json!(10_000)),
            (
                "features.concurrent_reasoning_summaries".into(),
                json!(true),
            ),
            (
                format!("shell_environment_policy.set.{THREAD_ENV}"),
                json!(thread),
            ),
        ]);
        for (name, server) in stdio {
            if valid_server_name(name) && server["command"].is_string() {
                config.insert(
                    format!("mcp_servers.{name}.env.{THREAD_ENV}"),
                    json!(thread),
                );
            }
        }

        if self.thread.as_deref() != Some(thread)
            || !self.mcp["endpoint"].is_string()
            || !self.mcp["authorizationHeader"].is_string()
        {
            // A fork or unload-time operation can target a different app thread.
            // Do not inherit either credential-bearing server from its source.
            config.insert("mcp_servers.tern.enabled".into(), json!(false));
            config.insert("mcp_servers.tern-direct.enabled".into(), json!(false));
            return config;
        }
        if let (Some(endpoint), Some(header)) = (
            self.mcp["endpoint"].as_str(),
            self.mcp["authorizationHeader"].as_str(),
        ) {
            for (name, mut server) in tool_servers(&self.mcp["tools"]["servers"]) {
                config.shift_remove(&format!("mcp_servers.{name}.env.{THREAD_ENV}"));
                if let Some(env) = server.get_mut("env").and_then(Value::as_object_mut) {
                    env.insert(THREAD_ENV.into(), json!(thread));
                }
                config.insert(format!("mcp_servers.{name}"), server);
            }
            let mut server = json!({
                "url": endpoint,
                "tool_timeout_sec": AGENT_TOOL_TIMEOUT_SECS,
                "http_headers": { "Authorization": header },
            });
            for name in OWN_SERVERS {
                config.shift_remove(&format!("mcp_servers.{name}.env.{THREAD_ENV}"));
            }
            let mut direct = server.clone();
            server["disabled_tools"] = json!(DIRECT_TOOLS);
            direct["enabled_tools"] = json!(DIRECT_TOOLS);
            direct["omit_tools_from"] = json!(["code_mode", "deferred"]);
            config.insert("mcp_servers.tern".into(), server);
            config.insert("mcp_servers.tern-direct".into(), direct);
        }
        if let Some(disabled) = self.mcp["tools"]["disabledSkills"].as_array() {
            let skills: Vec<_> = disabled
                .iter()
                .filter_map(Value::as_str)
                .map(|name| json!({"name": name, "enabled": false}))
                .collect();
            if !skills.is_empty() {
                config.insert("skills".into(), json!({"config": skills}));
            }
        }
        config
    }
}

fn valid_server_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('.')
}

fn tool_servers(value: &Value) -> impl Iterator<Item = (&str, Value)> {
    value.as_array().into_iter().flatten().filter_map(|server| {
        let name = server["name"]
            .as_str()
            .filter(|name| valid_server_name(name))?;
        let transport = &server["transport"];
        let settings = match transport["type"].as_str()? {
            "stdio" => json!({
                "command": transport["command"].as_str()?,
                "args": transport["args"].as_array()?,
                "env": variables(&transport["env"]),
            }),
            "http" => json!({
                "url": transport["url"].as_str()?,
                "http_headers": variables(&transport["headers"]),
            }),
            _ => return None,
        };
        Some((name, settings))
    })
}

fn variables(values: &Value) -> Map<String, Value> {
    values
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            Some((
                entry["name"].as_str()?.into(),
                json!(entry["value"].as_str()?),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests;
