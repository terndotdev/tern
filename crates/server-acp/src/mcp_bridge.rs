//! How an ACP agent reaches the thread's MCP server (`AcpMcpStdioBridge.ts`), as two
//! `tern-server` subcommands the agent runs:
//!
//! - `acp-mcp-bridge`: the stdio MCP server in the agent's `mcpServers`, relaying to the
//!   thread's HTTP endpoint ([`stdio`]).
//! - `acp-mcp-call <tool> <arguments-json | ->`: one tool call from the agent's terminal, for
//!   agents that do not offer the session's MCP tools to their model ([`call`]).
//!
//! Both read the endpoint from `TERN_ACP_MCP_ENDPOINT` and `TERN_ACP_MCP_AUTHORIZATION`, which the
//! adapter sets (`adapter::mcp`).

mod call;
mod http;
mod stdio;

pub(crate) use http::TOOL_EXPOSURE_HEADER;

use std::fmt;

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub use call::{call_tool, terminal_result};
pub use stdio::{StdioBridge, parse_tool_exposure, run_stdio_bridge};

/// `AcpMcpBridgeError`.
#[derive(Debug, Clone)]
pub struct BridgeError {
    pub message: String,
    /// The JSON-RPC error the endpoint answered with, when it answered.
    pub rpc_error: Option<Value>,
}

impl BridgeError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            rpc_error: None,
        }
    }

    pub(crate) fn of(error: impl fmt::Display) -> Self {
        Self::new(error.to_string())
    }
}

impl fmt::Display for BridgeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for BridgeError {}

/// What the subcommands read from the environment.
#[derive(Debug, Clone, Default)]
pub struct Environment {
    pub endpoint: Option<String>,
    pub authorization: Option<String>,
    pub tool_exposure: Option<String>,
}

impl Environment {
    pub fn from_env() -> Self {
        Self {
            endpoint: std::env::var("TERN_ACP_MCP_ENDPOINT").ok(),
            authorization: std::env::var("TERN_ACP_MCP_AUTHORIZATION").ok(),
            tool_exposure: std::env::var("TERN_ACP_MCP_TOOL_EXPOSURE").ok(),
        }
    }
}

/// `runAcpMcpCliFastPath`: runs `command` (`acp-mcp-bridge` or `acp-mcp-call`) and returns its
/// exit code: 2 for a usage error, 1 when the call fails.
pub async fn run(
    command: &str,
    args: &[String],
    environment: Environment,
    mut stdin: impl AsyncRead + Unpin,
    mut stdout: impl AsyncWrite + Unpin + Send + 'static,
    mut stderr: impl AsyncWrite + Unpin,
) -> u8 {
    let (Some(endpoint), Some(authorization)) = (environment.endpoint, environment.authorization)
    else {
        let _ = stderr
            .write_all(
                format!(
                    "{command} requires TERN_ACP_MCP_ENDPOINT and TERN_ACP_MCP_AUTHORIZATION.\n"
                )
                .as_bytes(),
            )
            .await;
        return 2;
    };
    if command == "acp-mcp-bridge" {
        let options = StdioBridge {
            endpoint,
            authorization,
            tool_exposure: parse_tool_exposure(environment.tool_exposure.as_deref()),
        };
        return match run_stdio_bridge(options, stdin, stdout).await {
            Ok(()) => 0,
            Err(error) => {
                let _ = stderr.write_all(format!("{error}\n").as_bytes()).await;
                1
            }
        };
    }
    let (Some(tool), Some(arguments)) = (args.first(), args.get(1)) else {
        let _ = stderr
            .write_all(
                b"acp-mcp-call requires <tool> and <arguments-json>, or - to read it from stdin.\n",
            )
            .await;
        return 2;
    };
    let arguments = if arguments == "-" {
        let mut text = Vec::new();
        let _ = stdin.read_to_end(&mut text).await;
        String::from_utf8_lossy(&text).into_owned()
    } else {
        arguments.clone()
    };
    let usage = match serde_json::from_str::<Value>(&arguments) {
        Err(_) => Some("acp-mcp-call arguments must be valid JSON.\n"),
        Ok(Value::Object(_)) => None,
        Ok(_) => Some("acp-mcp-call arguments must be a JSON object.\n"),
    };
    if let Some(usage) = usage {
        let _ = stderr.write_all(usage.as_bytes()).await;
        return 2;
    }
    let arguments: Value = serde_json::from_str(&arguments).unwrap_or_default();
    match call_tool(&endpoint, &authorization, tool, arguments).await {
        Ok(result) => {
            let line = format!("{}\n", terminal_result(result));
            let _ = stdout.write_all(line.as_bytes()).await;
            let _ = stdout.flush().await;
            0
        }
        Err(error) => {
            let _ = stderr.write_all(format!("{error}\n").as_bytes()).await;
            1
        }
    }
}

#[cfg(test)]
mod tests;
