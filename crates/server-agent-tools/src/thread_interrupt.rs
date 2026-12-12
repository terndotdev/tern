//! The native MCP thread interrupt and its explicit thread Stop option.

use serde_json::Value;
use tern_server_threads::threads::Answer;
use tern_server_wire::schema::{js_trim, utf16_len};

use super::delegation::{failure, stable_command_id};
use super::{AgentTools, Caller, ToolResult, check_limit, text};

impl AgentTools<'_> {
    pub(crate) async fn interrupt_thread(&self, input: &Value) -> ToolResult {
        if matches!(&self.caller, Caller::Client { access, .. } if access == "read-only") {
            return Err(failure(
                "capability_denied",
                "This MCP client has read-only access.",
            ));
        }
        let caller = self.caller_shell(true).await.map_err(|message| {
            let code = if message == "The calling thread was not found." {
                "thread_not_found"
            } else if message == "The calling provider no longer owns an active thread run." {
                "parent_not_active"
            } else {
                "orchestration_error"
            };
            failure(code, message)
        })?;
        let id = js_trim(text(input, "threadId"));
        let run_id = input["runId"].as_str().map(js_trim);
        let key = input["clientRequestId"].as_str().map(js_trim);
        let reason = input["reason"].as_str();
        if id.is_empty()
            || run_id == Some("")
            || key.is_some_and(|key| key.is_empty() || utf16_len(key) > 256)
            || reason.is_some_and(|reason| utf16_len(reason) > 2_000)
        {
            return Err(failure(
                "invalid_request",
                "Pass valid ids and a reason of at most 2,000 characters.",
            ));
        }
        let target = self
            .shell(id)
            .await
            .map_err(|message| failure("orchestration_error", message))?;
        if target.is_null() || !target["deletedAt"].is_null() {
            return Err(failure(
                "thread_not_found",
                format!("Thread {id} was not found."),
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
        let key = key
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let stop = input["stop"] == true;
        let operation = if stop {
            "thread-stop"
        } else {
            "thread-interrupt"
        };
        let command = stable_command_id(self.caller.namespace(), operation, &key);
        let reason = reason.map_or_else(
            || "Stopped by an agent".to_owned(),
            |reason| format!("Stopped by an agent: {reason}"),
        );
        match self
            .threads
            .interrupt_thread(id, command, run_id.map(str::to_owned), reason, stop, limit)
            .await
        {
            Answer::Exit(Ok(result)) => Ok(result),
            Answer::Exit(Err(error)) => {
                let cause = &error["cause"];
                let message = text(&error, "message");
                let code = match text(cause, "name") {
                    "ThreadManagementRunNotFoundError" => "run_not_found",
                    "ThreadManagementThreadNotInterruptibleError" => "thread_not_interruptible",
                    "OrchestratorThreadAboveModeLimitError" => {
                        mode_code(text(&cause["cause"], "mode"))
                    }
                    "OrchestratorProjectionError" => "thread_not_found",
                    _ => "orchestration_error",
                };
                if stop && code == "orchestration_error" {
                    return Err(failure(code, format!("Unable to stop thread {id}.")));
                }
                Err(failure(code, message))
            }
            Answer::Defect(_) => {
                let action = if stop { "stop" } else { "interrupt" };
                Err(failure(
                    "orchestration_error",
                    format!("Unable to {action} thread {id}."),
                ))
            }
        }
    }
}

fn mode_code(mode: &str) -> &'static str {
    if mode == "interaction" {
        "interaction_mode_escalation_denied"
    } else {
        "runtime_mode_escalation_denied"
    }
}
