//! Which `acpRegistry` instances the Rust adapter runs, and how it starts their agent: the
//! generic flavor of `makeAcpRegistryAdapterV2` for a `source: "local"` instance, spawned as
//! `AcpRegistrySupport.resolve` spawns a local command.
//!
//! An instance from the registry, a command that is not an absolute path to a file, and the
//! commands upstream gives a flavor of its own (Antigravity, omp, OpenCode, Copilot, Kimi,
//! claude-agent-acp, Droid, GLM, Mistral Vibe and Command Code) stay on the bridge's adapter.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// The command names upstream gives a flavor of its own (`makeAcpRegistryAdapterV2`), and
/// Command Code's, which takes T3's MCP server over HTTP (`prefersHttpMcpTransport`).
static FLAVORED_COMMANDS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(?i)^(?:agy|antigravity)(?:\.(?:exe|cmd|bat))?$",
        r"(?i)^omp(\.exe|\.cmd)?$",
        r"(?i)^opencode(?:-v2)?(\.exe|\.cmd)?$",
        r"(?i)^copilot(\.exe|\.cmd)?$",
        r"(?i)^kimi(\.exe|\.cmd)?$",
        r"(?i)^claude-agent-acp(\.exe|\.cmd)?$",
        r"(?i)^(?:factory-)?droid(\.exe|\.cmd)?$",
        r"(?i)^glm(?:-acp-agent)?(\.exe|\.cmd)?$",
        r"(?i)^(?:mistral-)?vibe(?:-acp)?(\.exe|\.cmd)?$",
        r"(?i)^(?:cmdc|command-code|commandcode)(?:\.exe)?$",
    ]
    .iter()
    .map(|pattern| Regex::new(pattern).expect("the pattern compiles"))
    .collect()
});

/// Command Code's entry points, which `prefersHttpMcpTransport` finds among the arguments.
static COMMAND_CODE_ENTRY_POINTS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(?i)(?:^|[\\/])node_modules[\\/]command-code[\\/]",
        r"(?i)(?:^|[\\/])command-code[\\/]dist[\\/](?:index|cli)\.mjs$",
    ]
    .iter()
    .map(|pattern| Regex::new(pattern).expect("the pattern compiles"))
    .collect()
});

/// The variables whose `~` a spawn would not expand (`HOME_PATH_VARIABLES`).
const HOME_PATH_VARIABLES: [&str; 3] = ["CODEX_HOME", "CLAUDE_CONFIG_DIR", "GROK_HOME"];

/// A local instance the Rust adapter runs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LocalInstance {
    /// The absolute executable.
    pub command: PathBuf,
    pub args: Vec<String>,
    /// The agent's environment: the bridge's, with the instance's variables over it.
    pub env: HashMap<String, String>,
    /// `authMethodId`, when set.
    pub auth_method_id: Option<String>,
    /// `customModels`' slugs (`readCustomModelEntries`).
    pub custom_models: Vec<String>,
}

/// The instance `entry` (a `providerInstances` value of the settings, secrets materialized) as
/// the generic adapter runs it, or `None` when it stays on the bridge. `host` is the environment
/// the bridge runs with, which upstream's spawn starts from.
pub(crate) fn generic_local_instance(
    entry: &Value,
    host: &HashMap<String, String>,
) -> Option<LocalInstance> {
    if entry["driver"] != "acpRegistry" {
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
    let name = command_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(command_path);
    if FLAVORED_COMMANDS
        .iter()
        .any(|pattern| pattern.is_match(name))
        || args.iter().any(|arg| {
            COMMAND_CODE_ENTRY_POINTS
                .iter()
                .any(|pattern| pattern.is_match(arg))
        })
    {
        return None;
    }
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

/// `mergeProviderInstanceEnvironment`: the instance's variables with a value over `host`.
pub(crate) fn merge_instance_environment(
    environment: &Value,
    host: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut merged = host.clone();
    let home = host.get("HOME").map(PathBuf::from).unwrap_or_default();
    for variable in environment.as_array().into_iter().flatten() {
        let (Some(name), Some(value)) = (variable["name"].as_str(), variable["value"].as_str())
        else {
            continue;
        };
        let value = if HOME_PATH_VARIABLES.contains(&name) {
            expand_home_path(value, &home)
        } else {
            value.to_owned()
        };
        merged.insert(name.to_owned(), value);
    }
    merged
}

/// `expandHomePath`.
pub(crate) fn expand_home_path(value: &str, home: &Path) -> String {
    if value == "~" {
        return home.display().to_string();
    }
    match value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        Some(rest) => home.join(rest).display().to_string(),
        None => value.to_owned(),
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
    fn registry_relative_and_flavored_commands_stay_on_the_bridge() {
        let mut registry = entry("/bin/sh", json!([]));
        registry["config"]["source"] = json!("registry");
        assert!(generic_local_instance(&registry, &host()).is_none());
        assert!(generic_local_instance(&entry("sh", json!([])), &host()).is_none());
        for flavored in [
            "copilot",
            "kimi.exe",
            "opencode-v2",
            "agy",
            "mistral-vibe-acp",
        ] {
            assert!(
                FLAVORED_COMMANDS
                    .iter()
                    .any(|pattern| pattern.is_match(flavored))
            );
        }
        assert!(
            generic_local_instance(
                &entry("/bin/sh", json!(["/x/node_modules/command-code/bin.js"])),
                &host()
            )
            .is_none()
        );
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
