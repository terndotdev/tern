//! tern's MCP server as the agent gets it (`acpMcpContext`): a stdio entry that runs
//! `tern-server acp-mcp-bridge` ([`crate::mcp_bridge`]) against the thread's MCP endpoint, the
//! MCP-over-ACP entry, an HTTP entry for a flavor that takes it (`mcpOverHttp`), and the
//! variables every process the agent starts inherits.
//! `TERN_ACP_MCP_NODE` is upstream's `T3_ACP_MCP_NODE`, which the agents' instructions use for
//! the terminal fallback (`acp-mcp-call`), and names `tern-server`.
//!
//! The user's own MCP servers (`session.tools.servers`) are resolved in the bridge and do not
//! reach Rust yet, so the generic adapter offers tern's server only.

use std::collections::HashMap;

use serde_json::{Value, json};
use tern_server_acp_core::flavor::McpToolExposure;
use tern_server_acp_core::runtime::Activation;
use tern_server_provider::mcp_sessions::McpSessionConfig;

use crate::mcp_bridge::TOOL_EXPOSURE_HEADER;

/// The program an agent runs for the MCP subcommands (`SelfInvocation`): `tern-server`, or
/// upstream's Node executable with the script it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelfInvocation {
    pub command: String,
    pub entrypoint: Option<String>,
}

impl SelfInvocation {
    /// `selfInvocationArgs`.
    pub(crate) fn args(&self, args: &[&str]) -> Vec<String> {
        self.entrypoint
            .iter()
            .cloned()
            .chain(args.iter().map(|arg| (*arg).to_owned()))
            .collect()
    }
}

/// `AcpMcpContext`.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct McpContext {
    pub servers: Vec<Value>,
    pub acp_servers: Vec<Value>,
    pub http_servers: Vec<Value>,
    /// `processEnvironment`, `None` without an MCP session.
    pub process_environment: Option<HashMap<String, String>>,
}

impl McpContext {
    /// `acpMcpContext`. Only the proxy mode reaches the stdio bridge (`bridgeToolExposure`).
    pub(crate) fn of(
        session: Option<&McpSessionConfig>,
        invocation: &SelfInvocation,
        over_http: bool,
        exposure: Option<McpToolExposure>,
    ) -> Self {
        let Some(session) = session else {
            return Self::default();
        };
        let bridge_exposure = exposure.filter(|mode| *mode == McpToolExposure::DeferredProxy);
        let mut environment = HashMap::from([
            ("TERN_THREAD_ID".to_owned(), session.thread_id.clone()),
            ("TERN_ACP_MCP_ENDPOINT".to_owned(), session.endpoint.clone()),
            (
                "TERN_ACP_MCP_AUTHORIZATION".to_owned(),
                session.authorization_header.clone(),
            ),
            ("TERN_ACP_MCP_NODE".to_owned(), invocation.command.clone()),
        ]);
        if let Some(entrypoint) = &invocation.entrypoint {
            environment.insert("TERN_ACP_MCP_ENTRYPOINT".to_owned(), entrypoint.clone());
        }
        let mut bridge_env = vec![
            json!({ "name": "ELECTRON_RUN_AS_NODE", "value": "1" }),
            json!({ "name": "TERN_ACP_MCP_ENDPOINT", "value": session.endpoint }),
            json!({ "name": "TERN_ACP_MCP_AUTHORIZATION", "value": session.authorization_header }),
        ];
        if let Some(mode) = bridge_exposure {
            bridge_env
                .push(json!({ "name": "TERN_ACP_MCP_TOOL_EXPOSURE", "value": mode.as_str() }));
        }
        let http_servers = if over_http {
            let mut headers =
                vec![json!({ "name": "Authorization", "value": session.authorization_header })];
            if let Some(mode) = exposure {
                headers.push(json!({ "name": TOOL_EXPOSURE_HEADER, "value": mode.as_str() }));
            }
            vec![json!({
                "type": "http",
                "name": "tern",
                "url": session.endpoint,
                "headers": headers,
            })]
        } else {
            Vec::new()
        };
        Self {
            servers: vec![json!({
                "name": "tern",
                "command": invocation.command,
                "args": invocation.args(&["acp-mcp-bridge"]),
                "env": bridge_env,
            })],
            acp_servers: vec![json!({ "type": "acp", "name": "tern", "serverId": "tern" })],
            http_servers,
            process_environment: Some(environment),
        }
    }

    /// `acpMcpActivation`.
    pub(crate) fn activation(&self) -> Activation {
        Activation {
            mcp_servers: self.servers.clone(),
            acp_mcp_servers: self.acp_servers.clone(),
            http_mcp_servers: self.http_servers.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_with_an_mcp_session_gets_the_bridges_stdio_entry() {
        let session = McpSessionConfig {
            thread_id: "t".into(),
            endpoint: "http://127.0.0.1:1/mcp".into(),
            authorization_header: "Bearer x".into(),
            capabilities: vec![],
        };
        let invocation = SelfInvocation {
            command: "/node".into(),
            entrypoint: Some("/bridge/bin.ts".into()),
        };
        let context = McpContext::of(Some(&session), &invocation, false, None);
        assert_eq!(context.servers[0]["command"], "/node");
        assert_eq!(
            context.servers[0]["args"],
            json!(["/bridge/bin.ts", "acp-mcp-bridge"])
        );
        let environment = context.process_environment.unwrap();
        assert_eq!(environment["TERN_THREAD_ID"], "t");
        assert_eq!(environment["TERN_ACP_MCP_ENTRYPOINT"], "/bridge/bin.ts");
        assert!(context.http_servers.is_empty());
        assert_eq!(
            McpContext::of(None, &invocation, true, None),
            McpContext::default()
        );
    }

    #[test]
    fn a_proxying_flavor_over_http_gets_the_header_and_the_bridge_variable() {
        let session = McpSessionConfig {
            thread_id: "t".into(),
            endpoint: "http://127.0.0.1:1/mcp".into(),
            authorization_header: "Bearer x".into(),
            capabilities: vec![],
        };
        let invocation = SelfInvocation::default();
        let context = McpContext::of(
            Some(&session),
            &invocation,
            true,
            Some(McpToolExposure::DeferredProxy),
        );
        assert_eq!(
            context.http_servers,
            vec![json!({
                "type": "http",
                "name": "tern",
                "url": "http://127.0.0.1:1/mcp",
                "headers": [
                    { "name": "Authorization", "value": "Bearer x" },
                    { "name": "tern-tool-exposure", "value": "deferred-proxy" },
                ],
            })]
        );
        let env = context.servers[0]["env"].as_array().unwrap();
        assert!(
            env.contains(
                &json!({ "name": "TERN_ACP_MCP_TOOL_EXPOSURE", "value": "deferred-proxy" })
            )
        );
        // Only the proxy reaches the stdio bridge.
        let deferred = McpContext::of(
            Some(&session),
            &invocation,
            true,
            Some(McpToolExposure::Deferred),
        );
        assert_eq!(deferred.servers[0]["env"].as_array().unwrap().len(), 3);
        assert_eq!(deferred.http_servers[0]["headers"][1]["value"], "deferred");
    }
}
