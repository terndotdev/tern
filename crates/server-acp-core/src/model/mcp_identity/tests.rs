use serde_json::json;

use super::*;
use crate::model::tool_call::{
    AcpToolCallStatus, ToolCallInput, make_tool_call_state, merge_tool_call_state,
};

/// The state a `tool_call` or `tool_call_update` notification describes.
fn tool_call(update: Value) -> AcpToolCallState {
    let fallback = (update["sessionUpdate"] == "tool_call").then_some(AcpToolCallStatus::Pending);
    make_tool_call_state(ToolCallInput::of_update(&update), fallback).expect("a tool call")
}

fn identity(update: Value) -> Option<AcpMcpToolCallIdentity> {
    extract_mcp_tool_call_identity(&tool_call(update), &[])
}

fn named(server: &str, tool: &str) -> Option<AcpMcpToolCallIdentity> {
    Some(AcpMcpToolCallIdentity::new(server, tool))
}

fn with_input(server: &str, tool: &str, input: Value) -> Option<AcpMcpToolCallIdentity> {
    Some(AcpMcpToolCallIdentity {
        input: input.as_object().cloned(),
        ..AcpMcpToolCallIdentity::new(server, tool)
    })
}

fn titled(title: &str) -> Value {
    json!({ "sessionUpdate": "tool_call", "toolCallId": "convention-1", "kind": "other", "title": title, "status": "pending" })
}

#[test]
fn recovers_server_and_tool_from_tagged_execute_calls() {
    assert_eq!(
        identity(json!({
            "sessionUpdate": "tool_call", "toolCallId": "exec-1", "kind": "execute",
            "title": "mcp.tern.orchestrator_capabilities", "status": "in_progress",
            "rawInput": { "server": "tern", "tool": "orchestrator_capabilities", "arguments": {} },
            "_meta": { "is_mcp_tool_call": true },
        })),
        named("tern", "orchestrator_capabilities")
    );
    // Generic raw server and tool fields are not MCP provenance.
    assert_eq!(
        identity(json!({
            "sessionUpdate": "tool_call", "toolCallId": "generic-1", "kind": "other", "title": "Deploy",
            "status": "pending", "rawInput": { "server": "production", "tool": "deploy" },
        })),
        None
    );
}

#[test]
fn recovers_antigravity_call_mcp_tool_calls() {
    assert_eq!(
        identity(json!({
            "sessionUpdate": "tool_call", "toolCallId": "call_1", "kind": "execute", "title": "MCP Tool navigate_page",
            "status": "in_progress",
            "rawInput": { "ServerName": "chrome-devtools", "ToolName": "navigate_page", "Arguments": { "url": "https://example.com" } },
        })),
        with_input(
            "chrome-devtools",
            "navigate_page",
            json!({ "url": "https://example.com" })
        )
    );
    assert_eq!(
        identity(json!({
            "sessionUpdate": "tool_call", "toolCallId": "call-mcp-proxy-1", "kind": "execute", "title": "MCP Tool tool_call",
            "status": "completed",
            "rawInput": {
                "ServerName": "tern", "ToolName": "tool_call",
                "Arguments": { "name": "html_render", "arguments": { "title": "Chart", "html": "<p>hi</p>", "height": 240 } },
            },
        })),
        with_input(
            "tern",
            "html_render",
            json!({ "title": "Chart", "html": "<p>hi</p>", "height": 240 })
        )
    );
}

#[test]
fn recovers_tern_identity_from_fallback_commands() {
    let exec = tool_call(json!({
        "sessionUpdate": "tool_call", "toolCallId": "exec-1", "kind": "execute", "title": "Ran command", "status": "in_progress",
    }));
    assert_eq!(
        extract_mcp_tool_call_identity(
            &exec,
            &[
                r#"/usr/bin/node /srv/t3/bin.ts acp-mcp-call delegate_task {"task":"x"}"#
                    .to_owned()
            ]
        ),
        with_input("tern", "delegate_task", json!({ "task": "x" }))
    );
    let pi = tool_call(json!({
        "sessionUpdate": "tool_call", "toolCallId": "call_J|fc_0", "kind": "execute",
        "title": r#""$TERN_ACP_MCP_NODE" "$TERN_ACP_MCP_ENTRYPOINT" acp-mcp-call orchestrator_capabilities '{}'"#,
        "status": "in_progress", "rawInput": null,
        "content": [{ "type": "terminal", "terminalId": "call_J|fc_0" }],
    }));
    assert_eq!(pi.title.as_deref(), Some("Ran command"));
    assert_eq!(
        extract_mcp_tool_call_identity(&pi, &[]),
        with_input("tern", "orchestrator_capabilities", json!({}))
    );
    let ordinary = tool_call(json!({
        "sessionUpdate": "tool_call", "toolCallId": "exec-2", "kind": "execute", "title": "cat package.json",
        "status": "in_progress", "rawInput": { "command": "cat package.json" },
    }));
    assert_eq!(extract_mcp_tool_call_identity(&ordinary, &[]), None);
    assert_eq!(
        extract_mcp_tool_call_identity(&ordinary, &["bash -lc ls".to_owned()]),
        None
    );
}

#[test]
fn recovers_tern_identity_across_titleless_updates() {
    let created = tool_call(json!({
        "sessionUpdate": "tool_call", "toolCallId": "chatcmpl-1", "kind": "other",
        "title": "tern_orchestrator_capabilities", "status": "pending", "locations": [], "rawInput": {},
    }));
    let completed = tool_call(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "chatcmpl-1", "status": "completed",
        "content": [{ "type": "content", "content": { "type": "text", "text": "{\"ok\":true}" } }],
    }));
    let merged = merge_tool_call_state(Some(&created), &completed);
    assert_eq!(merged.title, created.title);
    assert_eq!(
        extract_mcp_tool_call_identity(&merged, &[]),
        named("tern", "orchestrator_capabilities")
    );
}

#[test]
fn recovers_tern_identity_across_the_registry_agents_naming_conventions() {
    for title in [
        "tern___delegate_task",
        "tern-delegate_task",
        r#"mcp__tern__delegate_task: {"mode":"async"}"#,
        r#"tern__delegate_task: {"mode":"async"}"#,
        "delegate_task_tern",
        "tern/delegate_task",
        "delegate_task",
        r#"delegate_task: {"mode":"async"}"#,
        // Kimi retitles with partial JSON and middle-truncates args over 50 characters.
        r#"delegate_task: {"mode":"async","task":"Ru"#,
        r#"delegate_task: {"mode":"async","task":"Ru...cho child-result-42'"}"#,
        // Antigravity: "Running <tool>" before agy 1.5.8, "Run mcp_<server>_<tool>" since, "?" on
        // prompts.
        "Running delegate_task",
        "Run mcp_tern_delegate_task",
        "Run mcp_tern_delegate_task?",
        // Kiro scopes titles with "@".
        "@tern/delegate_task",
    ] {
        for title in [title.to_owned(), title.replace("tern", "t3-code")] {
            assert_eq!(
                identity(titled(&title)),
                named("tern", "delegate_task"),
                "{title}"
            );
        }
    }
    for title in [
        "tern/README.md",
        "tern_not_a_real_tool",
        "Run mcp_tern_not_a_real_tool",
        "Run manage_task",
        "delegate_task: 1 tasks: Run the terminal command 'echo child-result-42'",
    ] {
        assert_eq!(identity(titled(title)), None, "{title}");
    }
}

#[test]
fn unwraps_tern_tool_call_proxy_invocations() {
    let html_args = json!({ "title": "Chart", "html": "<p>hi</p>", "height": 320 });
    let mut proxied = titled("Run mcp_tern_tool_call");
    proxied["rawInput"] = json!({ "name": "html_render", "arguments": html_args });
    assert_eq!(
        identity(proxied),
        with_input("tern", "html_render", html_args.clone())
    );

    let mut nested = titled("Running tool_call");
    nested["rawInput"] = json!({
        "server": "tern", "tool": "tool_call",
        "arguments": { "name": "tern_thread_read", "arguments": { "threadId": "thread-1" } },
    });
    nested["_meta"] = json!({ "is_mcp_tool_call": true });
    assert_eq!(
        identity(nested),
        with_input(
            "tern",
            "tern_thread_read",
            json!({ "threadId": "thread-1" })
        )
    );

    // A bare non-tern `tool_call` title must not be misclassified as a tern proxy call.
    let mut bare = titled("tool_call");
    bare["rawInput"] = json!({ "name": "html_render", "arguments": html_args });
    assert_eq!(identity(bare), None);
}

#[test]
fn recovers_tern_identity_from_hermes_and_kiro_names() {
    let mut hermes = titled("mcp__editor_tern_f6129534__html_render");
    hermes["rawInput"] = json!({ "title": "Chart" });
    assert_eq!(identity(hermes), named("tern", "html_render"));
    assert_eq!(
        identity(titled("mcp__editor_github_1234abcd__html_render")),
        named("editor_github_1234abcd", "html_render")
    );
    for tool in ["html_render", "tern_thread_read", "delegate_task"] {
        let mut kiro = titled(&format!("@tern/{tool}"));
        kiro["rawInput"] =
            json!({ "tool_id": format!("tern::{tool}"), "arguments": { "threadId": "thread-1" } });
        assert_eq!(identity(kiro), named("tern", tool), "{tool}");
    }
    let mut kiro_meta = titled("Some tool");
    kiro_meta["rawInput"] = json!({ "tool_id": "github::search" });
    kiro_meta["_meta"] = json!({ "kiro": { "serverName": "github" } });
    assert_eq!(identity(kiro_meta), named("github", "search"));
}

#[test]
fn recovers_tern_identity_from_omp_device_writes_but_not_doc_reads() {
    let args = json!({ "html": "<svg/>", "title": "Static SVG" });
    let created = tool_call(json!({
        "sessionUpdate": "tool_call", "toolCallId": "toolu_1", "title": "Rendering static SVG", "kind": "execute",
        "status": "pending", "rawInput": { "path": "xd://mcp__tern_html_render", "content": args.to_string() },
    }));
    let completed = merge_tool_call_state(
        Some(&created),
        &tool_call(json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "toolu_1", "status": "completed",
            "rawOutput": { "content": [{ "type": "text", "text": "{}" }] },
            "content": [{ "type": "content", "content": { "type": "text", "text": "{}" } }],
        })),
    );
    let doc_read = tool_call(json!({
        "sessionUpdate": "tool_call", "toolCallId": "toolu_read", "title": "Reading html_render schema", "kind": "read",
        "status": "pending", "rawInput": { "path": "xd://mcp__tern_html_render" },
    }));
    let expected = with_input("tern", "html_render", args);
    assert_eq!(extract_mcp_tool_call_identity(&created, &[]), expected);
    assert_eq!(extract_mcp_tool_call_identity(&completed, &[]), expected);
    assert_eq!(extract_mcp_tool_call_identity(&doc_read, &[]), None);
}

#[test]
fn reads_provider_metadata() {
    // goose titles change asynchronously; only _meta.goose.toolCall is stable.
    assert_eq!(
        identity(json!({
            "sessionUpdate": "tool_call", "toolCallId": "goose-1", "title": "Checking on the delegated task", "status": "in_progress",
            "_meta": { "goose": { "toolCall": { "toolName": "tern__task_status", "extensionName": "tern" }, "messageId": "message-1" } },
        })),
        named("tern", "task_status")
    );
    // qwen-code's serverId asserts MCP origin even when tool prefixes change.
    assert_eq!(
        identity(json!({
            "sessionUpdate": "tool_call", "toolCallId": "qwen-1", "kind": "other", "title": "unrelated display title", "status": "pending",
            "_meta": { "toolName": "mcp::tern::tern_thread_send", "serverId": "tern", "provenance": "mcp" },
        })),
        named("tern", "tern_thread_send")
    );
    for meta in [
        json!({ "claudeCode": { "toolName": "mcp__weather__get_weather" } }),
        json!({ "toolName": "mcp::weather::get_weather", "serverId": "weather" }),
    ] {
        assert_eq!(
            identity(json!({
                "sessionUpdate": "tool_call", "toolCallId": "weather-call", "title": "Checking the forecast",
                "status": "in_progress", "_meta": meta,
            })),
            named("weather", "get_weather")
        );
    }
    // goose tags built-in extensions exactly like user MCP servers.
    for (kind, tool, extension) in [
        ("execute", "developer__shell", "developer"),
        ("edit", "developer__edit", "developer"),
        ("other", "weather__get_weather", "weather"),
    ] {
        assert_eq!(
            identity(json!({
                "sessionUpdate": "tool_call", "toolCallId": "goose-builtin", "kind": kind, "title": "developer: shell",
                "status": "in_progress", "_meta": { "goose": { "toolCall": { "toolName": tool, "extensionName": extension } } },
            })),
            None,
            "{tool}"
        );
    }
    // The asserted server wins over a misleading tern title.
    assert_eq!(
        identity(json!({
            "sessionUpdate": "tool_call", "toolCallId": "foreign-1", "kind": "other", "title": "tern_delegate_task",
            "status": "pending", "_meta": { "toolName": "delegate_task", "serverId": "other-orchestrator" },
        })),
        named("other-orchestrator", "delegate_task")
    );
}

#[test]
fn reads_terns_own_tools_by_their_own_name_first() {
    for title in [
        "tern_thread_read",
        "tern_tern_thread_read",
        "Run mcp_tern_tern_thread_read?",
        "Running tern_thread_read",
        "t3-code_t3_thread_read",
        r#"tern_thread_read: {"threadId":"thread-1"}"#,
    ] {
        assert_eq!(
            identity(titled(title)),
            named("tern", "tern_thread_read"),
            "{title}"
        );
    }
}
