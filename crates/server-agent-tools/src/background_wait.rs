//! A thread's MCP credential can mark waits for its own provider's background tasks.

use serde_json::{Map, Value, json};
use tern_server_threads::turns::BackgroundWaitError;
use tern_server_wire::schema::js_trim;

use super::delegation::failure;
use super::{AgentTools, Caller, ToolResult};

pub(super) fn normalize(mut input: Map<String, Value>) -> Result<Value, String> {
    if input.get("waiting").is_some_and(Value::is_null) {
        input.shift_remove("waiting");
    }
    if let Some(ids) = input.get_mut("taskIds").and_then(Value::as_array_mut) {
        for id in ids {
            if let Some(task_id) = id.as_str() {
                let trimmed = js_trim(task_id);
                if trimmed.is_empty() {
                    return Err("Pass non-empty background task IDs.".to_owned());
                }
                if trimmed.len() != task_id.len() {
                    *id = json!(trimmed);
                }
            }
        }
    }
    Ok(Value::Object(input))
}

impl AgentTools<'_> {
    pub(crate) async fn background_wait(&self, input: &Value) -> ToolResult {
        let Caller::Thread(caller) = &self.caller else {
            return Err(failure(
                "invalid_request",
                "This tool requires a thread credential.",
            ));
        };
        let task_ids = input["taskIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        let waiting = input["waiting"].as_bool().unwrap_or(true);
        let matched = self
            .threads
            .await_background_tasks(caller, &task_ids, waiting)
            .await
            .map_err(|error| match error {
                BackgroundWaitError::Unavailable => failure(
                    "orchestration_error",
                    "This thread has no live provider session.",
                ),
                BackgroundWaitError::Unsupported => failure(
                    "invalid_request",
                    "This provider cannot mark background work as awaited.",
                ),
                BackgroundWaitError::Failed => failure(
                    "orchestration_error",
                    "Failed to update the awaited background work.",
                ),
            })?;
        if waiting && matched.is_empty() {
            return Err(failure(
                "invalid_request",
                "None of these IDs is running background work on this thread. Pass a task ID from the provider's running background work, or read the output if it already finished.",
            ));
        }
        let unmatched = task_ids
            .into_iter()
            .filter(|id| !matched.iter().any(|matched| matched == id))
            .collect::<Vec<_>>();
        Ok(json!({ "matched": matched, "unmatched": unmatched }))
    }
}
