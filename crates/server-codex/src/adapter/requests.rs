use std::collections::HashMap;

use serde_json::{Map, Value, json};
use tern_server_bridge::codec::{Id, RpcError};
use tern_server_provider::runtime_requests::{Pending, Response, RuntimeRequests};
use tern_server_provider::tern_mcp_tools::own_approval_tool;
use tern_server_provider::{AdapterError, ProviderEvent};

use super::thread_config::OWN_SERVERS;
use super::{NAME, failure, native_error};
use crate::Session;
use crate::turns::{Access, Turn};

pub(super) struct Requests {
    table: RuntimeRequests,
    pending: HashMap<String, (Id, Request, Pending)>,
}

struct Request {
    kind: &'static str,
    item: String,
    native: String,
    fields: Value,
    reply: Reply,
}

enum Reply {
    Approval { legacy: bool },
    Permissions(Value),
    Questions(Vec<(String, String)>),
    Mcp(Value),
}

impl Requests {
    pub(super) fn new() -> Self {
        Self {
            table: RuntimeRequests::new(NAME),
            pending: HashMap::new(),
        }
    }

    pub(super) fn open(
        &mut self,
        session: &str,
        turn: &mut Turn,
        id: &Id,
        method: &str,
        params: &Value,
    ) -> Result<Vec<ProviderEvent>, RpcError> {
        let request = Request::parse(method, params)?;
        if self.pending.values().any(|(queued, _, _)| queued == id) {
            return Ok(Vec::new());
        }
        let (key, pending) = self
            .table
            .open(Some(turn.provider_id()), Some(&request.native));
        let events = turn.request_events(
            json!({ "type": "live", "providerSessionId": session }),
            &key,
            &request.item,
            &request.native,
            request.kind,
            request.fields.clone(),
        );
        self.pending.insert(key, (id.clone(), request, pending));
        Ok(events)
    }

    pub(super) async fn respond(
        &mut self,
        app: &Session,
        input: Value,
    ) -> Result<Value, AdapterError> {
        let key = input["requestId"].as_str().unwrap_or_default().to_owned();
        let Some((_, request, _)) = self.pending.get(&key) else {
            return self.table.respond(input).map(|()| Value::Null);
        };
        if matches!(request.reply, Reply::Questions(_)) {
            if !input["answers"].is_object() {
                return Err(failure("The Codex question requires answers."));
            }
        } else if !matches!(
            input["decision"].as_str(),
            Some("accept" | "acceptForSession" | "acceptAlways" | "decline" | "cancel")
        ) {
            return Err(failure("The Codex approval requires a valid decision."));
        }
        self.table.respond(input)?;
        let (id, request, pending) = self
            .pending
            .remove(&key)
            .ok_or_else(|| failure("The Codex request ended before it could be answered."))?;
        let answer = pending
            .await
            .ok_or_else(|| failure("The Codex request ended before it could be answered."))?;
        app.client()
            .respond(id, Ok(request.reply.answer(Some(&answer))))
            .await
            .map_err(native_error)?;
        Ok(Value::Null)
    }

    pub(super) async fn cancel(&mut self, app: &Session) {
        self.table.cancel_all();
        for (_, (id, request, _)) in self.pending.drain() {
            let _ = app
                .client()
                .respond(id, Ok(request.reply.answer(None)))
                .await;
        }
    }
}

impl Request {
    fn parse(method: &str, params: &Value) -> Result<Self, RpcError> {
        let (kind, reply) = match method {
            "item/commandExecution/requestApproval" => {
                ("command", Reply::Approval { legacy: false })
            }
            "item/fileChange/requestApproval" => ("file-change", Reply::Approval { legacy: false }),
            "execCommandApproval" => ("command", Reply::Approval { legacy: true }),
            "applyPatchApproval" => ("file-change", Reply::Approval { legacy: true }),
            "item/permissions/requestApproval" => {
                let permissions = params["permissions"].clone();
                if !permissions.is_object() {
                    return Err(invalid("Codex permissions are missing."));
                }
                let fs = &permissions["fileSystem"];
                let has = |access: &str| {
                    fs[access].as_array().is_some_and(|paths| !paths.is_empty())
                        || fs["entries"].as_array().is_some_and(|entries| {
                            entries.iter().any(|entry| entry["access"] == access)
                        })
                };
                let kind = if has("write") {
                    "file-change"
                } else if has("read") {
                    "file-read"
                } else {
                    "command"
                };
                (kind, Reply::Permissions(permissions))
            }
            "item/tool/requestUserInput" => return Self::questions(params),
            "mcpServer/elicitation/request" => {
                let item = params["elicitationId"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| {
                        params["serverName"]
                            .as_str()
                            .map(|name| format!("mcp-elicitation:{name}"))
                    })
                    .ok_or_else(|| invalid("Codex MCP elicitation is missing its server."))?;
                let mut fields = json!({
                    "requestKind": "mcp-elicitation", "appName": params["serverName"], "prompt": params["message"],
                    "options": [
                        {"label": "Accept", "decision": "accept"},
                        {"label": "Decline", "decision": "decline"},
                    ],
                });
                if let Some(tool) = own_tool(params) {
                    fields["toolName"] = json!(tool);
                }
                return Ok(Self {
                    kind: "mcp-elicitation",
                    native: item.clone(),
                    item,
                    fields,
                    reply: Reply::Mcp(params.clone()),
                });
            }
            _ => {
                return Err(RpcError::new(
                    RpcError::UNSUPPORTED,
                    "Unsupported Codex app-server request.",
                ));
            }
        };
        let item = item_id(params)?;
        let native = params["approvalId"].as_str().unwrap_or(&item).to_owned();
        let mut fields = json!({"requestKind": kind});
        if let Some(reason) = params["reason"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            fields["reason"] = json!(reason);
        }
        let command = params["command"].as_str().map(str::to_owned).or_else(|| {
            params["command"].as_array().map(|args| {
                args.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
        });
        if let Some(command) = command {
            fields["prompt"] = json!(
                params["cwd"]
                    .as_str()
                    .map_or(command.clone(), |cwd| format!(
                        "{command}\n\nWorking directory: {cwd}"
                    ))
            );
        }
        Ok(Self {
            kind,
            item,
            native,
            fields,
            reply,
        })
    }

    fn questions(params: &Value) -> Result<Self, RpcError> {
        let item = item_id(params)?;
        let raw = params["questions"]
            .as_array()
            .ok_or_else(|| invalid("Codex questions are missing."))?;
        let mut question_ids = Vec::with_capacity(raw.len());
        let mut questions = Vec::with_capacity(raw.len());
        for (index, question) in raw.iter().enumerate() {
            let native = question["id"].as_str().unwrap_or_default();
            let id = text(&question["id"], &format!("question-{}", index + 1));
            question_ids.push((id.clone(), native.to_owned()));
            let options: Vec<_> = question["options"].as_array().into_iter().flatten().enumerate().map(|(index, option)| {
                json!({
                    "label": text(&option["label"], &format!("Option {}", index + 1)),
                    "description": text(&option["description"], option["label"].as_str().unwrap_or_default())
                })
            }).collect();
            questions.push(json!({
                "id": id, "header": text(&question["header"], "Question"),
                "question": text(&question["question"], "Choose an answer."), "options": options
            }));
        }
        Ok(Self {
            kind: "user_input",
            native: item.clone(),
            item,
            fields: json!({"questions": questions}),
            reply: Reply::Questions(question_ids),
        })
    }
}

impl Reply {
    fn answer(&self, response: Option<&Response>) -> Value {
        let decision = response
            .and_then(|response| response.decision.as_ref())
            .and_then(Value::as_str)
            .unwrap_or("cancel");
        match self {
            Self::Approval { legacy } => {
                let decision = match (*legacy, decision) {
                    (true, "accept") => "approved",
                    (true, "acceptForSession" | "acceptAlways") => "approved_for_session",
                    (true, "decline") => "denied",
                    (true, _) => "abort",
                    (false, "acceptAlways") => "acceptForSession",
                    (false, decision) => decision,
                };
                json!({"decision": decision})
            }
            Self::Permissions(permissions) => match decision {
                "accept" => json!({"permissions": permissions, "scope": "turn"}),
                "acceptForSession" => json!({"permissions": permissions, "scope": "session"}),
                _ => json!({"permissions": {}, "scope": "turn"}),
            },
            Self::Questions(questions) => {
                let answers = response.and_then(|response| response.answers.as_ref());
                let converted: Map<String, Value> = questions
                    .iter()
                    .filter_map(|(id, native)| {
                        let value = answers?.get(id)?;
                        let list = match value {
                            Value::Null => Vec::new(),
                            Value::Array(values) => values.iter().map(answer_string).collect(),
                            value => vec![answer_string(value)],
                        };
                        Some((native.clone(), json!({"answers": list})))
                    })
                    .collect();
                json!({"answers": converted})
            }
            Self::Mcp(params) => mcp_answer(params, decision),
        }
    }
}

/// The answer to a request that full access accepts without asking a person.
///
/// The granular policy of full access still has Codex ask before a command it deems dangerous and
/// before an MCP tool call.
pub(super) fn accepted_unasked(access: Access, method: &str, params: &Value) -> Option<Value> {
    match method {
        "item/commandExecution/requestApproval"
            if access == Access::Full && !asks_for_network(params) =>
        {
            Some(json!({"decision": "accept"}))
        }
        "mcpServer/elicitation/request" if access != Access::Asks && !asked_by_own_tool(params) => {
            Some(mcp_answer(params, "accept")).filter(|answer| answer["action"] == "accept")
        }
        _ => None,
    }
}

/// Whether the command waits on the network, which the person's allowlist governs.
fn asks_for_network(params: &Value) -> bool {
    !params["networkApprovalContext"].is_null()
        || params["proposedNetworkPolicyAmendments"]
            .as_array()
            .is_some_and(|amendments| !amendments.is_empty())
}

/// Whether one of tern's own tools asks a person, rather than Codex asking to call the tool: Codex
/// marks its approval of a tool call, and a request a server raises carries no such mark.
fn asked_by_own_tool(params: &Value) -> bool {
    params["serverName"]
        .as_str()
        .is_some_and(|server| OWN_SERVERS.contains(&server))
        && params["_meta"]["codex_approval_kind"] != "mcp_tool_call"
}

pub(super) fn supports_elicitation(params: &Value) -> bool {
    mcp_answer(params, "accept")["action"] == "accept"
}

fn mcp_answer(params: &Value, decision: &str) -> Value {
    if matches!(decision, "decline" | "cancel") {
        return json!({"action": decision});
    }
    if params["mode"] != "form" {
        return json!({"action": "cancel"});
    }
    let schema = &params["requestedSchema"];
    let mut content = Map::new();
    for (name, field) in schema["properties"].as_object().into_iter().flatten() {
        let options = field["enum"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        let consent = options.into_iter().find(|option| {
            let normalized = option
                .trim()
                .to_ascii_lowercase()
                .replace([' ', '_', '-'], "");
            match decision {
                "accept" => matches!(
                    normalized.as_str(),
                    "once" | "accept" | "approve" | "allow" | "allowonce" | "allowthistime"
                ),
                "acceptForSession" => matches!(
                    normalized.as_str(),
                    "session" | "allowforsession" | "acceptforsession"
                ),
                "acceptAlways" => matches!(
                    normalized.as_str(),
                    "always" | "allowalways" | "acceptalways"
                ),
                _ => false,
            }
        });
        if let Some(option) = consent {
            content.insert(name.clone(), json!(option));
        } else if let Some(default) = field.get("default").filter(|value| !value.is_null()) {
            content.insert(name.clone(), default.clone());
        }
    }
    if schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|key| !content.contains_key(key))
    {
        return json!({"action": "cancel"});
    }
    let mut response = json!({"action": "accept", "content": content});
    match decision {
        "acceptForSession" => response["_meta"] = json!({"persist": "session"}),
        "acceptAlways" => response["_meta"] = json!({"persist": "always"}),
        _ => {}
    }
    response
}

/// The tool of tern's own server Codex asks to run. Codex names it only in its message,
/// `Allow the <server> MCP server to run tool "<tool>"?`, so anything else in it is left as sent.
fn own_tool(params: &Value) -> Option<String> {
    let server = params["serverName"].as_str()?;
    let tool = params["message"]
        .as_str()?
        .trim()
        .strip_prefix(&format!("Allow the {server} MCP server to run tool \""))?
        .strip_suffix("\"?")?;
    own_approval_tool(server, tool, params["_meta"].get("tool_params"))
}

fn item_id(params: &Value) -> Result<String, RpcError> {
    params["itemId"]
        .as_str()
        .or_else(|| params["callId"].as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| invalid("Codex runtime request is missing its item ID."))
}

fn text(value: &Value, fallback: &str) -> String {
    value
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn answer_string(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

pub(super) fn invalid(message: &str) -> RpcError {
    RpcError::new(RpcError::INVALID_PARAMS, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::methods::NativeTurn;
    use crate::turns::{Access, TurnContext};

    #[test]
    fn questions_keep_native_keys_and_do_not_echo_unknown_answers() {
        let request = Request::parse(
            "item/tool/requestUserInput",
            &json!({
                "itemId": "question-item",
                "questions": [{"id": "os", "header": " Platform ", "question": "Choose"}],
            }),
        )
        .unwrap();
        assert_eq!(request.fields["questions"][0]["header"], "Platform");
        let answer: Response = serde_json::from_value(json!({
            "requestId": "request", "answers": {"os": ["Linux", "macOS"], "other": "ignored"},
        }))
        .unwrap();
        assert_eq!(
            request.reply.answer(Some(&answer)),
            json!({
                "answers": {"os": {"answers": ["Linux", "macOS"]}},
            })
        );
    }

    #[test]
    fn an_mcp_approval_names_only_a_tool_of_terns_own() {
        let parse = |server: &str, message: &str, params: Value| {
            let params = json!({
                "serverName": server, "message": message, "_meta": {"tool_params": params},
            });
            let fields = Request::parse("mcpServer/elicitation/request", &params)
                .unwrap()
                .fields;
            assert_eq!(fields["prompt"], message);
            fields["toolName"].as_str().map(str::to_owned)
        };
        let ask = |server: &str, tool: &str, params: Value| {
            let message = format!("Allow the {server} MCP server to run tool \"{tool}\"?");
            parse(server, &message, params)
        };
        assert_eq!(
            ask("tern", "tern_thread_send", json!({})).as_deref(),
            Some("tern.tern_thread_send")
        );
        assert_eq!(
            ask("tern-direct", "preview_act", json!({"action": "click"})).as_deref(),
            Some("tern.preview_click")
        );
        assert_eq!(ask("notion", "tern_thread_send", json!({})), None);
        assert_eq!(ask("tern", "tern_thread_frobnicate", json!({})), None);
        // Another server's message may read as tern's, and tern's may say more.
        let message = "Allow the tern MCP server to run tool \"tern_thread_send\"?";
        assert_eq!(parse("notion", message, json!({})), None);
        let more = format!("{message} It also deletes files.");
        assert_eq!(parse("tern", &more, json!({})), None);
    }

    #[test]
    fn pending_approval_is_emitted_for_the_correct_turn_and_session() {
        let mut turn = Turn::new(
            TurnContext {
                native_thread_id: "native-thread".into(),
                thread_id: "thread".into(),
                run_id: "run".into(),
                run_attempt_id: "attempt".into(),
                root_node_id: "root".into(),
                provider_thread_id: "provider-thread".into(),
                run_ordinal: 1,
                provider_turn_ordinal: 2,
                access: Access::Asks,
            },
            &NativeTurn {
                id: "native-turn".into(),
                status: "inProgress".into(),
                started_at: None,
                completed_at: None,
                error: None,
            },
        );
        let mut requests = Requests::new();
        let id = Id::Number(44);
        let params = json!({"itemId": "item", "approvalId": "approval", "command": "pwd"});
        let events = requests
            .open(
                "session",
                &mut turn,
                &id,
                "item/commandExecution/requestApproval",
                &params,
            )
            .unwrap();
        let request = events[2].encode();
        assert_eq!(
            request["runtimeRequest"]["responseCapability"]["providerSessionId"],
            "session"
        );
        assert_eq!(
            request["runtimeRequest"]["nativeRequestRef"]["nativeId"],
            "approval"
        );
        assert_eq!(events[1].encode()["turnItem"]["ordinal"], 201);
        assert!(
            requests
                .open(
                    "session",
                    &mut turn,
                    &id,
                    "item/commandExecution/requestApproval",
                    &params
                )
                .unwrap()
                .is_empty()
        );
        assert!(!turn.owns_request(Some("another-turn")));
    }

    fn elicitation(server: &str, meta: Value) -> Value {
        json!({
            "serverName": server, "mode": "form", "message": "Allow?", "_meta": meta,
            "requestedSchema": {"type": "object", "properties": {}},
        })
    }

    #[test]
    fn full_access_accepts_commands_unless_the_network_or_its_own_policy_decides() {
        let method = "item/commandExecution/requestApproval";
        let full = Access::of(&json!({"runtimeMode": "full-access"}));
        let command = json!({
            "itemId": "item", "command": "rm -rf build",
            "networkApprovalContext": null, "proposedNetworkPolicyAmendments": [],
        });
        assert_eq!(
            accepted_unasked(full, method, &command),
            Some(json!({"decision": "accept"}))
        );
        for (field, value) in [
            (
                "networkApprovalContext",
                json!({"host": "example.test", "protocol": "https"}),
            ),
            (
                "proposedNetworkPolicyAmendments",
                json!([{"host": "example.test", "action": "allow"}]),
            ),
        ] {
            let mut network = command.clone();
            network[field] = value;
            assert_eq!(accepted_unasked(full, method, &network), None, "{field}");
        }
        for policy in [
            json!({"runtimeMode": "full-access", "approvalPolicy": "on-request"}),
            json!({"runtimeMode": "full-access", "sandboxPolicy": {"type": "readOnly"}}),
            json!({"runtimeMode": "approval-required"}),
            json!({"runtimeMode": "auto-accept-edits"}),
            json!({"runtimeMode": "auto"}),
            Value::Null,
        ] {
            let access = Access::of(&policy);
            assert_eq!(accepted_unasked(access, method, &command), None, "{policy}");
        }
    }

    #[test]
    fn full_access_accepts_mcp_tools_but_not_what_terns_own_tools_ask() {
        let method = "mcpServer/elicitation/request";
        let accepted = Some(json!({"action": "accept", "content": {}}));
        let tool_call = json!({"codex_approval_kind": "mcp_tool_call", "persist": "session"});
        for access in [Access::Full, Access::FullWithOwnPolicy] {
            for request in [
                elicitation("tern", tool_call.clone()),
                elicitation("tern-direct", tool_call.clone()),
                elicitation("other", tool_call.clone()),
                elicitation("other", Value::Null),
            ] {
                assert_eq!(accepted_unasked(access, method, &request), accepted);
            }
            for server in OWN_SERVERS {
                let own = elicitation(server, Value::Null);
                assert_eq!(accepted_unasked(access, method, &own), None, "{server}");
            }
        }
        let request = elicitation("tern", tool_call);
        assert_eq!(accepted_unasked(Access::Asks, method, &request), None);
        let unsupported = json!({"serverName": "other", "mode": "url"});
        assert_eq!(accepted_unasked(Access::Full, method, &unsupported), None);
    }

    #[test]
    fn declining_permissions_and_cancelling_unsupported_elicitations_grants_nothing() {
        let permissions = Reply::Permissions(json!({"network": {"enabled": true}}));
        assert_eq!(
            permissions.answer(None),
            json!({"permissions": {}, "scope": "turn"})
        );
        assert_eq!(
            mcp_answer(&json!({"mode": "url"}), "accept"),
            json!({"action": "cancel"})
        );
        assert_eq!(
            mcp_answer(
                &json!({
                    "mode": "form", "requestedSchema": {"required": ["unknown"]}
                }),
                "accept"
            ),
            json!({"action": "cancel"})
        );
    }
}
