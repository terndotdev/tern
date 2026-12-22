//! Fakes of a server's MCP servers settings, of a thread's context usage and
//! of threads a usage limit stopped, for tests and examples that run without
//! a server. Behind the `testing` feature.

use std::collections::BTreeMap;

use jiff::{Timestamp, ToSpan as _};
use serde_json::json;
use tern_protocol::ids::{ProviderThreadId, ThreadId};
use tern_protocol::mcp::{McpServerConfig, McpSignInStartInput, McpTransport, McpVariable};
use tern_protocol::shell::ThreadShell;
use tern_protocol::thread::McpStartupFailure;

use crate::context::{ContextUsage, Part};
use crate::mcp::{Asked, MutedNotices};

/// A server's MCP servers: a command with two environment variables and a
/// secret, an address with a header, one turned off that asked to sign in
/// ([`sign_in_request`]), and one of a kind tern cannot edit.
pub fn mcp_servers() -> BTreeMap<String, McpServerConfig> {
    let variable = |name: &str, value: &str| McpVariable {
        name: name.to_owned(),
        value: value.to_owned(),
        ..McpVariable::default()
    };
    let secret = |name: &str| McpVariable {
        name: name.to_owned(),
        sensitive: true,
        value_redacted: true,
        ..McpVariable::default()
    };
    BTreeMap::from([
        (
            "context7".to_owned(),
            McpServerConfig {
                enabled: true,
                transport: McpTransport::Http {
                    url: "https://mcp.context7.com/mcp".to_owned(),
                    headers: vec![variable("X-Client", "tern")],
                },
            },
        ),
        (
            "filesystem".to_owned(),
            McpServerConfig {
                enabled: true,
                transport: McpTransport::Stdio {
                    command: "npx".to_owned(),
                    args: vec![
                        "-y".to_owned(),
                        "@modelcontextprotocol/server-filesystem".to_owned(),
                        "/tmp".to_owned(),
                    ],
                    env: vec![
                        variable("LOG_LEVEL", "info"),
                        variable("NODE_ENV", "production"),
                        secret("API_TOKEN"),
                    ],
                },
            },
        ),
        (
            "legacy".to_owned(),
            McpServerConfig {
                enabled: true,
                transport: McpTransport::Other,
            },
        ),
        (
            "linear".to_owned(),
            McpServerConfig {
                enabled: false,
                transport: McpTransport::Http {
                    url: "https://mcp.linear.app/mcp".to_owned(),
                    headers: Vec::new(),
                },
            },
        ),
    ])
}

/// The notice on a thread that asked `linear` of [`mcp_servers`] to sign in.
pub fn sign_in_request() -> Asked {
    Asked {
        target: McpSignInStartInput {
            thread_id: ThreadId("thread-1".to_owned()),
            provider_thread_id: ProviderThreadId("provider-thread-1".to_owned()),
            server: "linear".to_owned(),
        },
        at: Some("2026-12-18T09:00:00.000Z".to_owned()),
    }
}

/// The startup notices the user hid: `linear` asking to sign in, and an
/// `xcode` server whose program is missing.
pub fn muted_notices() -> MutedNotices {
    let mut muted = MutedNotices::default();
    muted.mute("linear", McpStartupFailure::SignIn);
    muted.mute("xcode", McpStartupFailure::MissingProgram);
    muted
}

/// A model's context window as of `now`, a little under half full: cached
/// input, input, output and reasoning, the provider compacting it at 80%
/// and its prompt cache running out in 4 minutes.
pub fn context_usage(now: Timestamp) -> ContextUsage {
    ContextUsage {
        used: 91_500,
        window: 200_000,
        parts: vec![
            (Part::CachedInput, 45_000),
            (Part::Input, 35_000),
            (Part::Output, 7_500),
            (Part::Reasoning, 4_000),
        ],
        auto_compact_at: Some(160_000),
        cache_expires_at: Some(now + 4.minutes()),
        compacted: false,
    }
}

/// Threads a usage limit stopped before `now`, each with what its notice
/// shows: the reset to come with nothing scheduled, the run set to
/// resume at the reset, the thread snoozed until then, the reset past, and
/// no reset the provider said. Fails only if the shell's format changed.
pub fn usage_limited(now: Timestamp) -> serde_json::Result<Vec<ThreadShell>> {
    let at = |offset: jiff::Span| (now + offset).to_string();
    let stopped = at((-1).hours());
    let reset = at(2.hours());
    let recovery = |auto_resume: bool, snooze: bool| {
        json!({
            "runId": "run-1",
            "resetAt": reset,
            "autoResume": auto_resume,
            "snooze": snooze,
        })
    };
    [
        json!({}),
        json!({"limitRecovery": recovery(true, false)}),
        json!({"snoozedUntil": reset, "limitRecovery": recovery(false, true)}),
        json!({"latestRunCompletedAt": at((-3).hours()), "usageLimitResetAt": at((-1).hours())}),
        json!({"usageLimitResetAt": null}),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, extra)| {
        let mut thread = json!({
            "id": format!("limited-{index}"),
            "projectId": "project-1",
            "title": "Refactor the settings page",
            "modelSelection": {"instanceId": "claude", "model": "claude-opus-5-5"},
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "lineage": {
                "parentThreadId": null,
                "relationshipToParent": null,
                "rootThreadId": format!("limited-{index}"),
            },
            "status": "failed",
            "pendingRuntimeRequest": null,
            "latestVisibleMessage": null,
            "createdAt": at((-2).hours()),
            "updatedAt": stopped,
            "archivedAt": null,
            "deletedAt": null,
            "latestRunId": "run-1",
            "latestRunCompletedAt": stopped,
            "lastErrorClass": "usage_limit",
            "usageLimitResetAt": reset,
        });
        if let (Some(thread), Some(extra)) = (thread.as_object_mut(), extra.as_object()) {
            thread.extend(extra.clone());
        }
        serde_json::from_value(thread)
    })
    .collect()
}
