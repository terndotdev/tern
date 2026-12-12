//! `create_threads` processes a batch in input order and stops at the first refusal.

use serde_json::{Value, json};
use tern_server_threads::threads::batch_creation::{BatchEntry, BatchSelection};
use tern_server_wire::schema::js_trim;

use super::delegation::{failure, resolve_interaction_mode, resolve_runtime_mode};
use super::{AgentTools, Caller, ToolResult, text};

/// The contracts trim before checking lengths in UTF-16. Normalize the whole batch before
/// passing it to the schema checker so malformed entries leave no effects.
pub(super) fn normalize(mut input: Value) -> Result<Value, String> {
    fn trim(value: Option<&mut Value>, field: &str, max: usize) -> Result<(), String> {
        if let Some(Value::String(value)) = value {
            let trimmed = js_trim(value);
            if trimmed.is_empty() || trimmed.encode_utf16().count() > max {
                return Err(format!(
                    "{field} must contain 1 to {max} UTF-16 code units."
                ));
            }
            *value = trimmed.to_owned();
        }
        Ok(())
    }

    trim(input.get_mut("clientRequestId"), "clientRequestId", 256)?;
    if let Some(entries) = input.get_mut("threads").and_then(Value::as_array_mut) {
        for entry in entries {
            trim(entry.get_mut("title"), "title", 512)?;
            trim(entry.get_mut("prompt"), "prompt", 120_000)?;
            if let Some(target) = entry.get_mut("target").and_then(Value::as_object_mut) {
                for field in [
                    "providerInstanceId",
                    "driverKind",
                    "model",
                    "environmentId",
                    "projectId",
                ] {
                    trim(target.get_mut(field), field, usize::MAX)?;
                }
                if let Some(options) = target.get_mut("options") {
                    if let Some(record) = options.as_object() {
                        *options = json!(
                            record
                                .iter()
                                .map(|(id, value)| { json!({"id": id, "value": value}) })
                                .collect::<Vec<_>>()
                        );
                    }
                    if let Some(selections) = options.as_array_mut() {
                        for selection in selections {
                            trim(selection.get_mut("id"), "target.options id", usize::MAX)?;
                            trim(
                                selection.get_mut("value"),
                                "target.options value",
                                usize::MAX,
                            )?;
                        }
                    }
                }
            }
        }
    }
    Ok(input)
}

fn title(parent: &str, explicit: Option<&str>, prompt: Option<&str>, index: usize) -> String {
    let Some(detail) = explicit
        .or(prompt)
        .and_then(|value| {
            value
                .split(['\r', '\n', '\u{2028}', '\u{2029}'])
                .next()
                .map(js_trim)
        })
        .filter(|detail| !detail.is_empty())
    else {
        return format!("{parent} thread {}", index + 1);
    };
    if detail.encode_utf16().count() <= 80 {
        return detail.to_owned();
    }
    let mut units = 0;
    let shortened: String = detail
        .chars()
        .take_while(|character| {
            units += character.len_utf16();
            units <= 77
        })
        .collect();
    format!("{shortened}...")
}

impl AgentTools<'_> {
    pub(super) async fn create_threads(&self, input: &Value) -> ToolResult {
        const ACTIVE_REQUIRED: &str =
            "Thread creation requires an active run owned by this MCP provider session.";
        let Caller::Thread(caller) = &self.caller else {
            return Err(failure("thread_credential_required", ACTIVE_REQUIRED));
        };
        let parent = self
            .shell(&caller.thread_id)
            .await
            .map_err(|error| failure("orchestration_error", error))?;
        if parent.is_null() || !parent["deletedAt"].is_null() {
            return Err(failure(
                "thread_not_found",
                "The calling thread was not found.",
            ));
        }
        if parent["activeRunId"].is_null()
            || !parent["archivedAt"].is_null()
            || parent["providerInstanceId"] != caller.provider_instance_id
        {
            return Err(failure("parent_not_active", ACTIVE_REQUIRED));
        }
        let requests = input["threads"].as_array().expect("validated entries");
        let cwd = self.workspace_cwd(&parent).await;
        let key = input["clientRequestId"]
            .as_str()
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned);
        let mut created = Vec::with_capacity(requests.len());
        for (index, request) in requests.iter().enumerate() {
            let explicit = request["title"].as_str();
            let prompt = request["prompt"].as_str();
            let target = &request["target"];
            if target["environmentId"]
                .as_str()
                .is_some_and(|id| id != self.environment_id)
                || target["projectId"]
                    .as_str()
                    .is_some_and(|id| parent["projectId"] != id)
            {
                return Err(failure(
                    "invalid_request",
                    "Batch threads share the calling thread's project and checkout. Omit target.environmentId and target.projectId.",
                ));
            }
            let mut entry = BatchEntry {
                namespace: self.caller.namespace().to_owned(),
                request_key: key.clone(),
                index,
                caller: parent.clone(),
                caller_provider: caller.provider_instance_id.clone(),
                title: title(text(&parent, "title"), explicit, prompt, index),
                explicit_title: explicit.is_some(),
                prompt: prompt.map(str::to_owned),
                selection: None,
            };
            let held = self
                .shell(&entry.thread_id())
                .await
                .map_err(|error| failure("orchestration_error", error))?;
            if held.is_null() {
                let (model, modes) = self.resolve_target(&parent, target, cwd.as_deref(), false)?;
                let runtime_mode = resolve_runtime_mode(
                    text(&parent, "runtimeMode"),
                    request["runtimeMode"].as_str(),
                    text(&model, "instanceId"),
                    &modes,
                )?;
                let interaction_mode = resolve_interaction_mode(
                    text(&parent, "interactionMode"),
                    request["interactionMode"].as_str(),
                )?;
                entry.selection = Some(BatchSelection {
                    model,
                    runtime_mode,
                    interaction_mode,
                });
            }
            let mut result = self
                .threads
                .create_batch_entry(entry)
                .await
                .map_err(|error| {
                    let message = if error.code == "orchestration_error" {
                        format!("Unable to create thread {}: {}", index + 1, error.message)
                    } else {
                        error.message
                    };
                    failure(error.code, message)
                })?;
            result["link"] = json!(self.link(text(&result, "threadId"), text(&result, "title")));
            created.push(result);
        }
        Ok(json!({"threads": created}))
    }
}
