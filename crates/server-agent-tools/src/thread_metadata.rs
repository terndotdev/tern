//! The native MCP thread-title actions.

use serde_json::{Map, Value};
use tern_server_threads::threads::metadata::{TitleUpdate, mode_code};
use tern_server_wire::{
    schema::{js_trim, utf16_len},
    uri::encode_uri_component,
};

use super::{AgentTools, Caller, ToolResult, check_limit, delegation::failure, text};

pub(super) fn normalize(mut input: Map<String, Value>) -> Result<Value, String> {
    for field in ["threadId", "environmentId", "title", "clientRequestId"] {
        if let Some(slot) = input.get_mut(field)
            && let Some(value) = slot.as_str().map(js_trim)
        {
            if value.is_empty() {
                return Err(format!("Pass a nonempty {field}."));
            }
            *slot = Value::String(value.to_owned());
        }
    }
    if (input.get("action").and_then(Value::as_str) == Some("rename"))
        != input.contains_key("title")
    {
        return Err("rename requires title; regenerate_title does not accept one.".to_owned());
    }
    for (field, max) in [("title", 512), ("clientRequestId", 256)] {
        if input
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|value| utf16_len(value) > max)
        {
            return Err(format!("Pass {field} of at most {max} UTF-16 code units."));
        }
    }
    Ok(Value::Object(input))
}

impl AgentTools<'_> {
    pub(crate) async fn update_thread(&self, input: &Value) -> ToolResult {
        if matches!(&self.caller, Caller::Client { access, .. } if access == "read-only") {
            return Err(failure(
                "capability_denied",
                "This MCP client has read-only access.",
            ));
        }
        let caller = self.caller_shell(true).await.map_err(|message| {
            let code = match message.as_str() {
                "The calling thread was not found." => "thread_not_found",
                "The calling provider no longer owns an active thread run." => "parent_not_active",
                _ => "orchestration_error",
            };
            failure(code, message)
        })?;
        let thread_id = input["threadId"]
            .as_str()
            .or_else(|| self.caller.thread_id())
            .ok_or_else(|| {
                failure(
                    "target_required",
                    "Pass threadId to select the thread to update.",
                )
            })?;
        let target = self
            .shell(thread_id)
            .await
            .map_err(|message| failure("orchestration_error", message))?;
        if target.is_null() || !target["deletedAt"].is_null() {
            return Err(failure(
                "thread_not_found",
                format!("Thread {thread_id} was not found."),
            ));
        }
        let limit = self.caller.limit(&caller);
        if let Err(message) = check_limit(&limit, &target) {
            let mode = limit.exceeded(
                text(&target, "runtimeMode"),
                text(&target, "interactionMode"),
            );
            return Err(failure(mode_code(mode.unwrap_or("runtime")), message));
        }
        let action = text(input, "action");
        let update = if action == "rename" {
            // These are the line separators the one-line title used by the thread list recognizes.
            let title = text(input, "title");
            let line = title
                .split(['\r', '\n', '\u{2028}', '\u{2029}'])
                .map(js_trim)
                .find(|line| !line.is_empty())
                .unwrap_or(title);
            TitleUpdate::Rename(line.to_owned())
        } else {
            TitleUpdate::Regenerate
        };
        let key = input["clientRequestId"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let command_id = format!(
            "command:mcp:{}:thread-update:{}:{action}:{}",
            encode_uri_component(self.caller.namespace()),
            encode_uri_component(thread_id),
            encode_uri_component(&key),
        );
        let owner = match &self.caller {
            Caller::Thread(caller) => Some(caller.clone()),
            Caller::Client { .. } => None,
        };
        self.threads
            .update_title(thread_id, command_id, update, limit, owner)
            .await
            .map_err(|error| failure(error.code, error.message))
    }
}
