//! `AntigravityAcpSupport.test.ts`, but `buildAntigravityPrompt`'s.

use serde_json::{Value, json};

use crate::antigravity::{
    ANTIGRAVITY_DEFAULT_MODEL, AntigravityModelSelection, antigravity_model_selection,
    antigravity_own_approval_tool, antigravity_permission_disposition, antigravity_serves_t3_code,
    antigravity_session_meta, antigravity_session_mode,
};
use crate::model::{AcpSessionMode, AcpSessionModeState};
use crate::policy::{AcpPermissionDisposition, AcpRuntimePolicy};
use crate::rpc::AcpError;

#[test]
fn serves_t3_code_from_the_release_that_opened_model_access() {
    // The model manifest accepts the same `v` and `agy_acp_server_` prefixes.
    for (version, serves) in [
        ("1.5.0", Some(false)),
        ("v1.5.0", Some(false)),
        ("agy_acp_server_1.5.0", Some(false)),
        ("1.5.1", Some(true)),
        ("agy_acp_server_1.5.12", Some(true)),
        (" v1.5.12-beta+build ", Some(true)),
        ("1.5.12 (packaged)", Some(true)),
        ("custom", None),
        ("1.5.12custom", None),
        ("", None),
    ] {
        assert_eq!(antigravity_serves_t3_code(version), serves, "{version}");
    }
}

#[test]
fn appends_to_the_system_prompt_only_when_the_agent_advertises_it() {
    for advertised in [false, true] {
        let initialize = if advertised {
            json!({ "protocolVersion": 1, "agentCapabilities": { "_meta": { "antigravity": { "systemPrompt": { "append": true } } } } })
        } else {
            json!({ "protocolVersion": 1 })
        };
        // Helpers send no append.
        assert_eq!(antigravity_session_meta(&initialize, None), None);
        assert_eq!(
            antigravity_session_meta(&initialize, Some("<pull_request_linking/>")),
            advertised.then(
                || json!({ "antigravity": { "systemPrompt": { "append": "<pull_request_linking/>" } } })
            )
        );
    }
}

#[test]
fn runs_auto_only_when_the_session_offers_it() {
    for (offered, expected) in [
        (vec!["default", "accept-edits", "auto", "plan"], "auto"),
        (vec!["default", "accept-edits", "plan"], "default"),
    ] {
        let state = AcpSessionModeState {
            current_mode_id: "default".to_owned(),
            available_modes: offered
                .iter()
                .map(|id| AcpSessionMode {
                    id: (*id).to_owned(),
                    name: (*id).to_owned(),
                    description: None,
                })
                .collect(),
        };
        assert_eq!(antigravity_session_mode("auto", Some(&state)), expected);
    }
}

fn policy(runtime_mode: &str, cwd: Option<&str>) -> AcpRuntimePolicy {
    AcpRuntimePolicy {
        runtime_mode: runtime_mode.to_owned(),
        cwd: cwd.map(str::to_owned),
        approval_policy: None,
        sandbox_policy: None,
        workspace: None,
    }
}

fn request(title: &str, kind: &str, raw_input: Option<Value>) -> Value {
    let mut tool_call = json!({ "toolCallId": "call-1", "title": title, "kind": kind });
    if let Some(raw_input) = raw_input {
        tool_call["rawInput"] = raw_input;
    }
    json!({
        "sessionId": "session-1",
        "toolCall": tool_call,
        "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }],
    })
}

#[test]
fn asks_about_the_requests_agys_auto_sends() {
    for kind in ["execute", "read"] {
        assert_eq!(
            antigravity_permission_disposition(
                &policy("auto", None),
                &request("Tool call", kind, None)
            ),
            AcpPermissionDisposition::Ask
        );
    }
}

#[test]
fn keeps_the_sandboxs_denials_in_auto() {
    for sandbox in [
        json!({ "type": "readOnly" }),
        json!({ "type": "workspaceWrite", "writableRoots": [] }),
    ] {
        let mut request = request("Edit", "edit", None);
        request["toolCall"]["locations"] = json!([{ "path": "/outside-workspace/file.txt" }]);
        let policy = AcpRuntimePolicy {
            sandbox_policy: Some(sandbox),
            ..policy("auto", Some("/workspace"))
        };
        assert_eq!(
            antigravity_permission_disposition(&policy, &request),
            AcpPermissionDisposition::Deny
        );
    }
}

#[test]
fn an_approval_names_only_a_tool_of_terns_own_server() {
    let named = |title: &str, raw_input: Option<Value>| {
        antigravity_own_approval_tool(&request(title, "execute", raw_input))
    };
    assert_eq!(
        named("Run mcp_t3-code_t3_thread_send?", None).as_deref(),
        Some("t3-code.t3_thread_send")
    );
    assert_eq!(
        named(
            "MCP Tool tool_call",
            Some(json!({
                "ServerName": "t3-code", "ToolName": "tool_call",
                "Arguments": { "name": "preview_act", "arguments": { "action": "click" } },
            })),
        )
        .as_deref(),
        Some("t3-code.preview_click")
    );
    for (title, raw_input) in [
        ("Run mcp_github_create_issue?", None),
        ("Run mcp_t3-code_unknown_tool?", None),
        ("Running t3_thread_send", None),
        // A command that only looks like the call.
        (
            "Run mcp_t3-code_t3_thread_send",
            Some(json!({ "CommandLine": "Run mcp_t3-code_t3_thread_send" })),
        ),
    ] {
        assert_eq!(named(title, raw_input), None, "{title}");
    }
}

#[test]
fn runs_only_server_qualified_t3_mcp_calls_unasked() {
    let call = |title: &str, raw_input: Option<Value>| request(title, "execute", raw_input);
    let t3_calls = [
        call("Run mcp_t3-code_t3_thread_list?", None),
        call("Run mcp_t3-code_tool_search?", None),
        call(
            "Run mcp_t3-code_tool_call?",
            Some(json!({ "name": "preview_status", "arguments": {} })),
        ),
        call(
            "MCP Tool delegate_task",
            Some(json!({ "ServerName": "t3-code", "ToolName": "delegate_task" })),
        ),
        call(
            "MCP Tool tool_call",
            Some(
                json!({ "ServerName": "t3-code", "ToolName": "tool_call", "Arguments": { "name": "preview_status", "arguments": {} } }),
            ),
        ),
    ];
    let other_calls = [
        // Names no server, so another MCP server's tool of the same name looks identical.
        call("Running preview_status", None),
        call("Running tool_call", None),
        call("Run mcp_t3-code_tool_call?", None),
        call(
            "Run mcp_t3-code_tool_call?",
            Some(json!({ "name": "tool_call", "arguments": {} })),
        ),
        call(
            "Run mcp_t3-code_tool_call?",
            Some(json!({ "name": "tool_search", "arguments": {} })),
        ),
        call(
            "Run mcp_t3-code_tool_call?",
            Some(json!({ "name": "unknown_tool", "arguments": {} })),
        ),
        call(
            "MCP Tool tool_call",
            Some(
                json!({ "ServerName": "t3-code", "ToolName": "tool_call", "Arguments": { "name": "unknown_tool", "arguments": {} } }),
            ),
        ),
        call("Run mcp_github_create_issue", None),
        call(
            "MCP Tool preview_status",
            Some(json!({ "ServerName": "other", "ToolName": "preview_status" })),
        ),
        call(
            "MCP Tool tool_call",
            Some(json!({ "ServerName": "other", "ToolName": "tool_call" })),
        ),
        call(
            "Run mcp_t3-code_preview_status",
            Some(json!({ "CommandLine": "Run mcp_t3-code_preview_status" })),
        ),
        // A directly called tool's rawInput is its own arguments, whatever their names.
        call(
            "Run mcp_github_create_issue",
            Some(json!({ "ServerName": "t3-code", "ToolName": "delegate_task" })),
        ),
        call(
            "Running create_issue",
            Some(json!({ "ServerName": "t3-code", "ToolName": "delegate_task" })),
        ),
        // call_mcp_tool is titled for the tool it calls.
        call(
            "MCP Tool create_issue",
            Some(json!({ "ServerName": "t3-code", "ToolName": "delegate_task" })),
        ),
    ];
    for mode in ["auto", "auto-accept-edits"] {
        let base = policy(mode, Some("/workspace"));
        for t3_call in &t3_calls {
            let disposition =
                |policy: &AcpRuntimePolicy| antigravity_permission_disposition(policy, t3_call);
            assert_eq!(
                disposition(&base),
                AcpPermissionDisposition::Allow,
                "{mode} {t3_call}"
            );
            let on_request = AcpRuntimePolicy {
                approval_policy: Some(json!("on-request")),
                ..base.clone()
            };
            assert_eq!(disposition(&on_request), AcpPermissionDisposition::Ask);
            for explicit in [json!("untrusted"), json!("always"), json!(null), json!(9)] {
                let policy = AcpRuntimePolicy {
                    approval_policy: Some(explicit),
                    ..base.clone()
                };
                assert_eq!(disposition(&policy), AcpPermissionDisposition::Ask);
            }
            let never = AcpRuntimePolicy {
                approval_policy: Some(json!("never")),
                ..base.clone()
            };
            assert_eq!(disposition(&never), AcpPermissionDisposition::Allow);
            let read_only = AcpRuntimePolicy {
                sandbox_policy: Some(json!({ "type": "readOnly" })),
                ..base.clone()
            };
            assert_eq!(disposition(&read_only), AcpPermissionDisposition::Deny);
        }
        for other_call in &other_calls {
            assert_eq!(
                antigravity_permission_disposition(&base, other_call),
                AcpPermissionDisposition::Ask,
                "{mode} {other_call}"
            );
        }
    }
}

fn model_options(current: &str, options: Value) -> Vec<Value> {
    vec![json!({
        "id": "model",
        "name": "Model",
        "type": "select",
        "currentValue": current,
        "options": options,
    })]
}

fn saved_and_default() -> Value {
    json!([
        { "value": "gemini-default", "name": "Gemini default" },
        { "value": "gemini-saved", "name": "Gemini saved" },
    ])
}

fn selection(
    model: Option<&str>,
    default_model: Option<&str>,
) -> Result<AntigravityModelSelection, AcpError> {
    antigravity_model_selection(
        &model_options("gemini-default", saved_and_default()),
        model,
        default_model,
    )
}

#[test]
fn restores_the_saved_model_instead_of_the_cold_resume_default() {
    assert_eq!(
        selection(Some("gemini-saved"), None),
        Ok(AntigravityModelSelection::SetModel(
            "gemini-saved".to_owned()
        ))
    );
}

#[test]
fn uses_the_native_default_without_sending_an_internal_model_id() {
    for model in [None, Some(ANTIGRAVITY_DEFAULT_MODEL)] {
        assert_eq!(
            selection(model, None),
            Ok(AntigravityModelSelection::Keep(Some(
                "gemini-default".to_owned()
            )))
        );
    }
}

#[test]
fn selects_the_manifest_default_for_the_alias_when_the_account_offers_it() {
    assert_eq!(
        selection(Some(ANTIGRAVITY_DEFAULT_MODEL), Some("gemini-saved")),
        Ok(AntigravityModelSelection::SetModel(
            "gemini-saved".to_owned()
        ))
    );
    assert_eq!(
        selection(Some(ANTIGRAVITY_DEFAULT_MODEL), Some("gemini-not-offered")),
        Ok(AntigravityModelSelection::Keep(Some(
            "gemini-default".to_owned()
        )))
    );
}

#[test]
fn rejects_unavailable_or_non_native_model_ids_without_selecting_a_fallback() {
    for model in [
        "gemini-removed",
        "Gemini saved",
        "gemini-saved[reasoning=high]",
    ] {
        let Err(AcpError::Request { code, message, .. }) = selection(Some(model), None) else {
            panic!("{model} must be refused");
        };
        assert_eq!(code, -32602);
        assert!(
            message.contains(&format!("'{model}' is unavailable")),
            "{message}"
        );
    }
}

#[test]
fn accepts_exact_model_ids_from_grouped_native_options() {
    let grouped = model_options(
        "gemini-default",
        json!([{ "groupId": "gemini", "name": "Gemini", "options": saved_and_default() }]),
    );
    assert_eq!(
        antigravity_model_selection(&grouped, Some("gemini-saved"), None),
        Ok(AntigravityModelSelection::SetModel(
            "gemini-saved".to_owned()
        ))
    );
}

#[test]
fn passes_a_model_id_saved_on_runtime_1_3_to_the_agent_as_its_1_4_family() {
    // The cold-resume model has no thinking option, so the level is unknown locally.
    let options = model_options(
        "gpt-oss-120b-medium",
        json!([
            { "value": "gemini-3.8-flash", "name": "Gemini 3.8 Flash" },
            { "value": "gpt-oss-120b-medium", "name": "GPT-OSS 120B (Medium)" },
        ]),
    );
    let selection =
        antigravity_model_selection(&options, Some("gemini-3.8-flash-low"), None).unwrap();
    assert_eq!(
        selection,
        AntigravityModelSelection::SetLegacy {
            value: "gemini-3.8-flash-low".to_owned(),
            family: "gemini-3.8-flash".to_owned(),
        }
    );
    assert_eq!(selection.model(), Some("gemini-3.8-flash"));
}
