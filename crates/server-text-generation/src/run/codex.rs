//! `runCodexJson` (`CodexTextGeneration.ts`): `codex exec` in a read-only sandbox with the
//! output's JSON schema and last message in temporary files, the user's MCP servers, plugins,
//! apps and hooks turned off, and the prompt on standard input.
//!
//! The launch carries `binary`, `env`, `model`, `reasoningEffort`, `serviceTier`, and the
//! launch arguments `codex mcp list` (`mcpListLaunchArgs`) and `codex exec`
//! (`execLaunchArgs`) take.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value};

use super::{Failure, Request, Runners, Spec, cli_error, environment, failure_detail, strings};
use crate::TextGenerationError;

const TIMEOUT: Duration = Duration::from_secs(180);
const MCP_LIST_TIMEOUT: Duration = Duration::from_secs(10);
// A launch-arg mcp_servers={...} table replaces ours and can re-enable dotted names.
#[expect(
    clippy::expect_used,
    reason = "the fixed pattern uses a word boundary, the literal key and optional whitespace before an equals sign"
)]
static MCP_TABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bmcp_servers\s*=").expect("a valid regex"));

// Plugins/apps add MCP servers; use trailing config overrides because --disable loses to user
// -c flags. Codex also reads the legacy connectors key for apps.
const NO_PLUGIN_ARGS: [&str; 6] = [
    "--config",
    "features.connectors=false",
    "--config",
    "features.plugins=false",
    "--config",
    "features.apps=false",
];

pub(super) async fn run(
    runners: &Runners,
    launch: &Value,
    request: &Request<'_>,
) -> Result<Value, TextGenerationError> {
    let operation = request.operation;
    let images = image_paths(&runners.attachments_dir, request.attachments).await;
    let write_error = |_| operation.error("Failed to write temp file");
    let schema = temp_file("codex-schema", request.json_schema).map_err(write_error)?;
    let output = temp_file("codex-output", "").map_err(write_error)?;
    let command = Command {
        launch,
        request,
        env: environment(launch),
        schema: schema.1.clone(),
        output: output.1.clone(),
        images,
    };
    tokio::time::timeout(TIMEOUT, command.run())
        .await
        .map_err(|_| operation.error("Codex CLI request timed out."))??;
    let text = tokio::fs::read_to_string(&output.1)
        .await
        .map_err(|_| operation.error("Failed to read Codex output file."))?;
    // Both folders go with `schema` and `output` when they drop.
    serde_json::from_str(&text)
        .map_err(|_| operation.error("Codex returned invalid structured output."))
}

/// A file in a temporary folder of its own, which the folder's drop removes.
fn temp_file(name: &str, contents: &str) -> std::io::Result<(tempfile::TempDir, PathBuf)> {
    let dir = tempfile::Builder::new()
        .prefix(&format!("tern-{name}-{}-", std::process::id()))
        .tempdir()?;
    let path = dir.path().join(name);
    std::fs::write(&path, contents)?;
    Ok((dir, path))
}

/// `materializeImageAttachments`: the stored files of the request's images.
async fn image_paths(attachments_dir: &str, attachments: &[Value]) -> Vec<String> {
    let mut paths = Vec::new();
    for attachment in attachments.iter().filter(|a| a["type"] == "image") {
        let Some(path) = tern_server_assets::names::resolve(attachments_dir, attachment) else {
            continue;
        };
        if !Path::new(&path).is_absolute() {
            continue;
        }
        if tokio::fs::metadata(&path)
            .await
            .is_ok_and(|metadata| metadata.is_file())
        {
            paths.push(path);
        }
    }
    paths
}

struct Command<'a> {
    launch: &'a Value,
    request: &'a Request<'a>,
    env: Map<String, Value>,
    schema: PathBuf,
    output: PathBuf,
    images: Vec<String>,
}

impl Command<'_> {
    fn binary(&self) -> &str {
        self.launch["binary"]
            .as_str()
            .filter(|binary| !binary.is_empty())
            .unwrap_or("codex")
    }

    /// `runCodexCommand`.
    async fn run(&self) -> Result<(), TextGenerationError> {
        let operation = self.request.operation;
        let enabled = self.enabled_mcp_servers().await;
        let servers_off = mcp_servers_off(&enabled);
        let exec_launch_args = strings(&self.launch["execLaunchArgs"]);
        let launch_args_set_table = exec_launch_args.iter().any(|arg| MCP_TABLE.is_match(arg));
        let mut args: Vec<String> = vec!["exec".into()];
        // Before launch args: a later table would replace servers their -c flags define.
        if let Some(off) = &servers_off {
            args.extend(["--config".into(), off.clone()]);
        }
        args.extend(exec_launch_args);
        // A user's MCP server could act on the text-generation prompt.
        args.extend(NO_PLUGIN_ARGS.map(String::from));
        if let Some(off) = servers_off.as_ref().filter(|_| launch_args_set_table) {
            args.extend(["--config".into(), off.clone()]);
        }
        // After launch args, so a launch arg's enabled=true cannot turn a server back on.
        args.extend(mcp_server_off_flags(&enabled));
        args.extend(
            [
                "--ephemeral",
                "--skip-git-repo-check",
                "-s",
                "read-only",
                "--model",
            ]
            .map(String::from),
        );
        args.push(self.launch["model"].as_str().unwrap_or_default().to_owned());
        let effort = self.launch["reasoningEffort"].as_str().unwrap_or_default();
        args.extend([
            "--config".into(),
            format!("model_reasoning_effort=\"{effort}\""),
        ]);
        // Current Codex gives hooks precedence over the historical codex_hooks alias.
        args.extend(
            [
                "--config",
                "features.codex_hooks=false",
                "--config",
                "features.hooks=false",
            ]
            .map(String::from),
        );
        if let Some(tier) = self.launch["serviceTier"]
            .as_str()
            .filter(|tier| !tier.is_empty())
        {
            args.extend(["--config".into(), format!("service_tier=\"{tier}\"")]);
        }
        args.extend([
            "--output-schema".into(),
            self.schema.display().to_string(),
            "--output-last-message".into(),
            self.output.display().to_string(),
        ]);
        for image in &self.images {
            args.extend(["--image".into(), image.clone()]);
        }
        args.push("-".into());
        let finished = super::process::run(
            Spec {
                program: self.binary(),
                args: &args,
                env: &self.env,
                cwd: Path::new(self.request.cwd),
                stdin: Some(self.request.prompt.as_bytes()),
            },
            TIMEOUT,
        )
        .await
        .map_err(|failure| match failure {
            Failure::Spawn(error) => cli_error(
                "codex",
                operation,
                &error,
                "Failed to spawn Codex CLI process",
            ),
            Failure::Io(error) => cli_error(
                "codex",
                operation,
                &error,
                "Failed to collect process output",
            ),
            Failure::TimedOut => operation.error("Codex CLI request timed out."),
        })?;
        if finished.code == 0 {
            return Ok(());
        }
        let detail = failure_detail(&finished);
        Err(operation.error(if detail.is_empty() {
            format!("Codex CLI command failed with code {}.", finished.code)
        } else {
            format!("Codex CLI command failed: {detail}")
        }))
    }

    /// `listEnabledMcpServers`: the servers `codex mcp list` reports on; none when it fails, so
    /// text generation keeps them.
    async fn enabled_mcp_servers(&self) -> Vec<String> {
        let mut args = strings(&self.launch["mcpListLaunchArgs"]);
        args.extend(NO_PLUGIN_ARGS.map(String::from));
        args.extend(["mcp", "list", "--json"].map(String::from));
        let result = super::process::run(
            Spec {
                program: self.binary(),
                args: &args,
                env: &self.env,
                cwd: Path::new(self.request.cwd),
                stdin: None,
            },
            MCP_LIST_TIMEOUT,
        )
        .await;
        let reason = match result {
            Ok(finished) if finished.code == 0 => match decode_servers(&finished.stdout) {
                Some(names) => return names,
                None => "decode",
            },
            Ok(_) => "exit",
            Err(Failure::TimedOut) => "timeout",
            Err(_) => "spawn",
        };
        tracing::warn!(
            reason,
            "codex mcp list failed; text generation keeps its MCP servers"
        );
        Vec::new()
    }
}

/// The enabled servers in `codex mcp list --json`, or `None` when it is not that list.
fn decode_servers(stdout: &str) -> Option<Vec<String>> {
    let servers: Vec<Value> = serde_json::from_str(stdout).ok()?;
    let mut names = Vec::new();
    for server in &servers {
        let name = server.get("name")?.as_str()?;
        if server.get("enabled")?.as_bool()? {
            names.push(name.to_owned());
        }
    }
    Some(names)
}

/// `codexMcpServersOff`: `mcp_servers={}` merges instead of replacing, so each named entry is
/// disabled, its name quoted.
fn mcp_servers_off(names: &[String]) -> Option<String> {
    (!names.is_empty()).then(|| {
        let entries: Vec<String> = names
            .iter()
            .map(|name| format!("{}={{enabled=false}}", Value::String(name.clone())))
            .collect();
        format!("mcp_servers={{{}}}", entries.join(","))
    })
}

/// `codexMcpServerOffFlags`: Codex splits -c keys at the first "=" and on every dot, so only
/// those names take a dotted flag.
fn mcp_server_off_flags(names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|name| !name.contains('.') && !name.contains('='))
        .flat_map(|name| {
            [
                "--config".to_owned(),
                format!("mcp_servers.{name}.enabled=false"),
            ]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_override_requires_the_whole_key_followed_by_an_equals_sign() {
        assert!(MCP_TABLE.is_match("mcp_servers={docs={enabled=true}}"));
        assert!(MCP_TABLE.is_match("mcp_servers \t= {}"));
        assert!(!MCP_TABLE.is_match("other_mcp_servers={}"));
        assert!(!MCP_TABLE.is_match("mcp_servers.docs.enabled=true"));
        assert!(!MCP_TABLE.is_match("mcp_servers"));
    }

    #[test]
    fn enabled_servers_are_turned_off_by_table_and_by_flag() {
        let names = ["docs".to_owned(), "a.b".to_owned()];
        assert_eq!(
            mcp_servers_off(&names).as_deref(),
            Some(r#"mcp_servers={"docs"={enabled=false},"a.b"={enabled=false}}"#)
        );
        assert_eq!(mcp_servers_off(&[]), None);
        assert_eq!(
            mcp_server_off_flags(&names),
            ["--config", "mcp_servers.docs.enabled=false"]
        );
    }

    #[test]
    fn only_a_list_of_servers_names_the_enabled_ones() {
        let stdout = r#"[{"name":"docs","enabled":true},{"name":"off","enabled":false}]"#;
        assert_eq!(decode_servers(stdout), Some(vec!["docs".to_owned()]));
        assert_eq!(decode_servers(r#"[{"name":"docs"}]"#), None);
        assert_eq!(decode_servers("nope"), None);
    }
}
