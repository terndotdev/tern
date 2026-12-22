//! Made-up MCP rows for a debug build run with `TERN_DEBUG_MCP` set, after
//! the thread's own: a sign-in notice, an MCP tool call, a skill and an MCP
//! app, so their rows can be seen without a real MCP server.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde_json::json;
use tern_l10n::Locale;
use tern_protocol::ids::TurnItemId;
use tern_protocol::server::ProviderSkill;
use tern_protocol::thread::{ProjectedTurnItem, TurnItem};

use crate::timeline::{self, Entry};

/// The provider thread the made-up notice names, which the sign-in
/// answers for itself.
pub const PROVIDER_THREAD: &str = "debug-mcp-provider-thread";

static ROWS: LazyLock<Vec<ProjectedTurnItem>> = LazyLock::new(|| {
    if std::env::var_os("TERN_DEBUG_MCP").is_none() {
        return Vec::new();
    }
    sample_rows().unwrap_or_else(|error| {
        eprintln!("Could not load the sample MCP rows. Check their format: {error}");
        Vec::new()
    })
});

fn sample_rows() -> serde_json::Result<Vec<ProjectedTurnItem>> {
    let item = |ordinal: u64, content: serde_json::Value| {
        let mut item = json!({
            "id": format!("debug-mcp-{ordinal}"),
            "threadId": "debug-mcp-thread",
            "runId": null,
            "nodeId": null,
            "ordinal": ordinal,
            "status": "completed",
            "updatedAt": "2026-01-01T09:00:00.000Z",
            "providerThreadId": PROVIDER_THREAD,
        });
        for (key, value) in content.as_object().into_iter().flatten() {
            item[key] = value.clone();
        }
        serde_json::from_value(json!({
            "position": ordinal,
            "visibility": "local",
            "sourceThreadId": "debug-mcp-thread",
            "sourceItemId": format!("debug-mcp-{ordinal}"),
            "item": item,
        }))
    };
    vec![
        item(
            1,
            json!({
                "type": "system_notice",
                "message": "The notion MCP server needs you to sign in.",
                "mcpSignIn": { "server": "notion" },
                "mcpStartup": { "server": "notion", "failure": "signIn" },
            }),
        ),
        item(
            5,
            json!({
                "type": "system_notice",
                "message": "The node_repl MCP server comes with the ChatGPT desktop app, and its program isn't installed here. Install the ChatGPT app, or turn off the server or the plugin that adds it in the Codex config.",
                "mcpStartup": { "server": "node_repl", "failure": "missingDesktopApp" },
            }),
        ),
        item(
            2,
            json!({
                "type": "dynamic_tool",
                "toolName": "mcp__notion__search",
                "input": { "query": "Q4 roadmap", "limit": 5 },
                "output": { "content": [
                    { "type": "text", "text": "Found 2 pages:\n- Q4 roadmap\n- Roadmap archive" },
                ] },
            }),
        ),
        item(
            3,
            json!({
                "type": "dynamic_tool",
                "toolName": "Skill",
                "input": { "skill": "review", "args": "the last commit" },
            }),
        ),
        item(
            4,
            json!({
                "type": "dynamic_tool",
                "toolName": "mcp__charts__show_chart",
                "input": { "title": "Weekly signups", "points": [3, 5, 8] },
                "output": {
                    "ternMcpApp": {
                        "attachmentId": "debug-app",
                        "server": "charts",
                        "tool": "show_chart",
                        "resourceUri": "ui://charts/chart.html",
                    },
                    "result": { "content": [
                        { "type": "text", "text": "Drew a line chart of 3 points." },
                    ] },
                },
            }),
        ),
    ].into_iter().collect()
}

static NOTHING_FETCHED: LazyLock<HashMap<TurnItemId, TurnItem>> = LazyLock::new(HashMap::new);

/// Made-up skills for the `$` menu, which a scratch server only finds
/// once a session scans its folder.
pub fn skills() -> Vec<ProviderSkill> {
    if std::env::var_os("TERN_DEBUG_MCP").is_none() {
        return Vec::new();
    }
    sample_skills().unwrap_or_else(|error| {
        eprintln!("Could not load the sample skills. Check their format: {error}");
        Vec::new()
    })
}

fn sample_skills() -> serde_json::Result<Vec<ProviderSkill>> {
    let skill = |name: &str, display: Option<&str>, description: &str, scope: &str| {
        serde_json::from_value(json!({
            "name": name,
            "displayName": display,
            "description": description,
            "scope": scope,
            "path": format!("/skills/{name}/SKILL.md"),
            "enabled": true,
        }))
    };
    vec![
        skill(
            "review",
            Some("Code review"),
            "Review the changes on this branch",
            "project",
        ),
        skill(
            "release-notes",
            None,
            "Write release notes from the merged pull requests",
            "user",
        ),
        skill(
            "refactor-plan",
            None,
            "Plan a refactor before touching the code",
            "user",
        ),
        skill(
            "translate-ko",
            Some("Korean copy"),
            "Rewrite UI text the way a Korean app says it",
            "project",
        ),
    ]
    .into_iter()
    .collect()
}

#[test]
fn sample_data_matches_the_protocol() {
    assert_eq!(sample_rows().unwrap().len(), 5);
    assert_eq!(sample_skills().unwrap().len(), 4);
}

/// The made-up rows, for the notices they hold.
pub fn items() -> &'static [ProjectedTurnItem] {
    &ROWS
}

pub fn entries(locale: Locale) -> Vec<Entry<'static>> {
    timeline::entries(&ROWS, &NOTHING_FETCHED, None, locale)
}
