//! Which `acpRegistry` instances the Rust adapter runs, and how it starts their agent: the
//! generic flavor of `makeAcpRegistryAdapterV2` for a `source: "local"` instance, spawned as
//! `AcpRegistrySupport.resolve` spawns a local command.
//!
//! An instance from the ACP registry and a command that is not an absolute path to a file do not
//! run ([`refusal`]). Upstream gives some commands a flavor of their own (omp, OpenCode, Copilot,
//! Kimi and others); tern runs them on the generic flavor like any other local agent.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::Value;
pub(crate) use tern_server_provider::instance_environment::{
    expand_home_path, merge_instance_environment,
};

/// The driver whose instances this module reads.
pub const DRIVER: &str = "acpRegistry";

/// Why an agent from the ACP registry does not run.
pub const REGISTRY_AGENT: &str = "tern runs only local ACP agents.";
/// Why a local agent whose command is not an absolute path to a file does not run.
pub const UNSUPPORTED_COMMAND: &str =
    "tern runs a local ACP agent only from an absolute path to a plain ACP command.";

/// A local instance the Rust adapter runs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LocalInstance {
    /// The absolute executable.
    pub command: PathBuf,
    pub args: Vec<String>,
    /// The agent's environment: the server's, with the instance's variables over it.
    pub env: HashMap<String, String>,
    /// `authMethodId`, when set.
    pub auth_method_id: Option<String>,
    /// `customModels`' slugs (`readCustomModelEntries`).
    pub custom_models: Vec<String>,
}

/// The instance `entry` (a `providerInstances` value of the settings, secrets materialized) as
/// the generic adapter runs it, or `None` when it does not run ([`refusal`]). `host` is the
/// environment the server's agents start from, which upstream's spawn starts from.
pub(crate) fn generic_local_instance(
    entry: &Value,
    host: &HashMap<String, String>,
) -> Option<LocalInstance> {
    if entry["driver"] != DRIVER {
        return None;
    }
    let config = &entry["config"];
    if config["source"] != "local" {
        return None;
    }
    let command_path = config["commandPath"].as_str()?.trim();
    let command = PathBuf::from(command_path);
    if command_path.is_empty() || !command.is_absolute() || !command.is_file() {
        return None;
    }
    let args: Vec<String> = config["commandArgs"]
        .as_array()
        .map(|args| {
            args.iter()
                .filter_map(|arg| arg.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Some(LocalInstance {
        command,
        args,
        env: merge_instance_environment(&entry["environment"], host),
        auth_method_id: config["authMethodId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
        custom_models: custom_model_slugs(&config["customModels"]),
    })
}

/// Whether the Rust adapter runs `entry`, an `acpRegistry` entry of the settings: a local
/// agent at an absolute path to its program.
pub fn runs_local_agent(entry: &Value) -> bool {
    generic_local_instance(entry, &HashMap::new()).is_some()
}

/// Why the Rust adapter does not run `entry`, an `acpRegistry` entry of the settings, or `None`
/// when it does.
pub fn refusal(entry: &Value) -> Option<&'static str> {
    if entry["config"]["source"] != "local" {
        return Some(REGISTRY_AGENT);
    }
    (!runs_local_agent(entry)).then_some(UNSUPPORTED_COMMAND)
}

/// [`refusal`] with what the person can do about it, for a session that cannot open.
pub(crate) fn refusal_advice(entry: &Value) -> &'static str {
    match refusal(entry) {
        Some(REGISTRY_AGENT) => {
            "tern runs only local ACP agents. Choose another provider for this thread."
        }
        _ => {
            "tern runs a local ACP agent only from an absolute path to its program. Set the agent's command to that path in Settings, Providers, then try again."
        }
    }
}

/// `readCustomModelEntries(...).map((entry) => entry.slug)`.
fn custom_model_slugs(value: &Value) -> Vec<String> {
    let mut slugs: Vec<String> = Vec::new();
    for raw in value.as_array().into_iter().flatten() {
        let slug = match raw {
            Value::String(slug) => Some(slug.as_str()),
            Value::Object(record) => record.get("slug").and_then(Value::as_str),
            _ => None,
        };
        let Some(slug) = slug.map(str::trim).filter(|slug| !slug.is_empty()) else {
            continue;
        };
        if !slugs.iter().any(|known| known == slug) {
            slugs.push(slug.to_owned());
        }
    }
    slugs
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn entry(command: &str, args: Value) -> Value {
        json!({
            "driver": "acpRegistry",
            "config": { "source": "local", "commandPath": command, "commandArgs": args },
        })
    }

    fn host() -> HashMap<String, String> {
        HashMap::from([
            ("HOME".to_owned(), "/home/me".to_owned()),
            ("PATH".to_owned(), "/bin".to_owned()),
        ])
    }

    #[test]
    fn a_local_absolute_command_runs_in_rust() {
        let instance = generic_local_instance(&entry("/bin/sh", json!(["agent.ts"])), &host())
            .expect("generic");
        assert_eq!(instance.command, PathBuf::from("/bin/sh"));
        assert_eq!(instance.args, ["agent.ts"]);
        assert_eq!(instance.env["PATH"], "/bin");
    }

    #[test]
    fn registry_agents_and_relative_commands_do_not_run() {
        let mut registry = entry("/bin/sh", json!([]));
        registry["config"]["source"] = json!("registry");
        assert!(generic_local_instance(&registry, &host()).is_none());
        assert_eq!(refusal(&registry), Some(REGISTRY_AGENT));
        let relative = entry("sh", json!([]));
        assert!(generic_local_instance(&relative, &host()).is_none());
        assert_eq!(refusal(&relative), Some(UNSUPPORTED_COMMAND));
        assert!(refusal_advice(&relative).contains("Settings, Providers"));
        // A command upstream gives a flavor of its own runs on the generic one.
        let command_code = entry("/bin/sh", json!(["/x/node_modules/command-code/bin.js"]));
        assert!(generic_local_instance(&command_code, &host()).is_some());
        assert_eq!(refusal(&command_code), None);
    }

    #[test]
    fn the_instances_variables_go_over_the_hosts() {
        let mut configured = entry("/bin/sh", json!([]));
        configured["environment"] = json!([
            { "name": "CODEX_HOME", "value": "~/codex" },
            { "name": "PATH", "value": "/opt/bin" },
            { "name": "SECRET", "value": { "ref": "x" } },
        ]);
        configured["config"]["customModels"] = json!([" a ", { "slug": "b" }, "a", ""]);
        configured["config"]["authMethodId"] = json!("token");
        let instance = generic_local_instance(&configured, &host()).unwrap();
        assert_eq!(instance.env["CODEX_HOME"], "/home/me/codex");
        assert_eq!(instance.env["PATH"], "/opt/bin");
        assert!(!instance.env.contains_key("SECRET"));
        assert_eq!(instance.custom_models, ["a", "b"]);
        assert_eq!(instance.auth_method_id.as_deref(), Some("token"));
    }
}
