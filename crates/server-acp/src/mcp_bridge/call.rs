//! One tool call from a terminal (`mcpToolSession`, `callAcpMcpTool`): the fallback for agents
//! that take `mcpServers` in `session/new` but do not offer the tools to their model.

use serde_json::{Value, json};

use super::BridgeError;
use super::http::{Endpoint, McpSession, Payloads, discard};

/// `MCP_PROTOCOL_VERSION`.
const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

/// `mcpToolSession`: one MCP session on the endpoint.
struct ToolSession {
    endpoint: Endpoint,
    session: McpSession,
    next_id: u64,
}

impl ToolSession {
    /// `send`: one message, and the messages the endpoint answers, but for its own requests,
    /// which are answered here (`replyToServerRequest`).
    async fn send(&mut self, message: Value) -> Result<Vec<Value>, BridgeError> {
        let response = self
            .endpoint
            .post(&self.session, &[], message.to_string())
            .await?;
        self.session.adopt(&response);
        if !response.status().is_success() {
            let status = response.status().as_u16();
            discard(response).await;
            return Err(BridgeError::new(format!(
                "tern MCP endpoint responded with HTTP {status}."
            )));
        }
        let mut payloads = Payloads::of(response);
        let mut answered = Vec::new();
        while let Some(payload) = payloads.next().await {
            let payload = payload?;
            self.session.note_protocol_version(&payload);
            if payload.get("id").is_some() && payload["method"].is_string() {
                let reply = match payload["method"] == "ping" {
                    true => json!({ "jsonrpc": "2.0", "id": payload["id"], "result": {} }),
                    false => json!({
                        "jsonrpc": "2.0",
                        "id": payload["id"],
                        "error": { "code": -32601, "message": "Method not found" },
                    }),
                };
                Box::pin(self.send(reply)).await?;
                continue;
            }
            answered.push(payload);
        }
        Ok(answered)
    }

    /// `request`: the answer to `method`, or its error.
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, BridgeError> {
        let id = format!("t3-cli-{}", self.next_id);
        self.next_id += 1;
        let answers = self
            .send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        let answer = answers
            .into_iter()
            .find(|answer| answer.is_object() && answer["id"] == id.as_str());
        match answer {
            Some(answer) if answer.get("error").is_none() => Ok(answer),
            answer => {
                let error = answer.as_ref().and_then(|answer| answer.get("error"));
                let mut failure = BridgeError::new(match error {
                    Some(error) => format!("tern MCP {method} failed: {error}"),
                    None => format!("tern MCP {method} failed."),
                });
                failure.rpc_error = error
                    .filter(|error| error["code"].is_number() && error["message"].is_string())
                    .map(|error| json!({ "code": error["code"], "message": error["message"] }));
                Err(failure)
            }
        }
    }
}

/// `callAcpMcpTool`: `tools/call` of `tool` in a session of its own, which ends after it, even
/// when the handshake fails.
pub async fn call_tool(
    endpoint: &str,
    authorization: &str,
    tool: &str,
    arguments: Value,
) -> Result<Value, BridgeError> {
    let mut session = ToolSession {
        endpoint: Endpoint::new(endpoint, authorization)?,
        session: McpSession::default(),
        next_id: 0,
    };
    let called = async {
        session
            .request(
                "initialize",
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": { "name": "t3-code-acp-cli", "version": "0.0.0" },
                }),
            )
            .await?;
        session
            .send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await?;
        let answer = session
            .request(
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
            )
            .await?;
        Ok(answer.get("result").cloned().unwrap_or(Value::Null))
    }
    .await;
    if session.session.id.is_some() {
        session.endpoint.delete(&session.session).await;
    }
    called
}

/// What `acp-mcp-call` prints: a terminal sees the structured content and the text, so a text
/// part that only repeats the structured content is dropped.
pub fn terminal_result(mut result: Value) -> Value {
    let Some(structured) = result.get("structuredContent").map(Value::to_string) else {
        return result;
    };
    if let Some(Value::Array(content)) = result.get_mut("content") {
        content.retain(|part| !(part["type"] == "text" && part["text"] == structured.as_str()));
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::terminal_result;

    #[test]
    fn a_terminal_does_not_see_the_structured_content_twice() {
        let result = json!({
            "structuredContent": { "ok": true },
            "content": [
                { "type": "text", "text": "{\"ok\":true}" },
                { "type": "text", "text": "done" },
            ],
        });
        assert_eq!(
            terminal_result(result)["content"],
            json!([{ "type": "text", "text": "done" }])
        );
        let plain = json!({ "content": [{ "type": "text", "text": "{}" }] });
        assert_eq!(terminal_result(plain.clone()), plain);
    }
}
