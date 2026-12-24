//! The native MCP scheduled-task tools.

use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_scheduled::{TaskError, agent::Access, schedule};
use tern_server_threads::turns::intake::model_selection;
use tern_server_vcs::{default_branch_of, git};
use tern_server_wire::schema::{js_trim, utf16_len};

use super::{
    AgentTools, Caller, ToolResult,
    delegation::{failure, stable_command_id},
    remembered_options, text,
};

const SAVE: &str = "schedule_task";
const LIST: &str = "list_scheduled_tasks";
const DELETE: &str = "delete_scheduled_task";
const RUN: &str = "run_scheduled_task_now";

pub(super) fn is_tool(name: &str) -> bool {
    matches!(name, SAVE | LIST | DELETE | RUN)
}

pub(super) fn normalize(mut input: Map<String, Value>) -> Result<Value, String> {
    for (field, max) in [
        ("environmentId", usize::MAX),
        ("projectId", usize::MAX),
        ("scheduledTaskId", usize::MAX),
        ("taskId", usize::MAX),
        ("prompt", 120_000),
        ("title", 512),
        ("clientRequestId", 256),
    ] {
        if let Some(slot) = input.get_mut(field)
            && let Some(value) = slot.as_str().map(js_trim)
        {
            if value.is_empty() || utf16_len(value) > max {
                return Err(format!("Pass a nonempty {field} within its length limit."));
            }
            *slot = json!(value);
        }
    }
    if let Some(slot) = input.get_mut("schedule") {
        // Some clients serialize nested MCP objects as JSON text.
        if let Some(encoded) = slot.as_str() {
            *slot = serde_json::from_str(encoded).map_err(|_| "Pass a valid schedule object.")?;
        }
        let decoded = schedule::decode_upsert(slot).ok_or("Pass a valid schedule object.")?;
        if decoded["type"] == "webhook" {
            return Err("Webhook schedules are not available in this environment.".to_owned());
        }
        *slot = decoded;
    }
    Ok(Value::Object(input))
}

fn task_error(error: TaskError) -> String {
    let code = match error.message.as_str() {
        "Schedule task not found." => "task_not_found",
        "The calling provider no longer owns an active thread run." => "parent_not_active",
        "The task or its bound thread exceeds the caller's runtime mode." => {
            "runtime_mode_escalation_denied"
        }
        "The task or its bound thread exceeds the caller's interaction mode." => {
            "interaction_mode_escalation_denied"
        }
        message
            if message.starts_with("Running a scheduled task needs")
                || message.starts_with("A linked caller cannot") =>
        {
            "capability_denied"
        }
        _ => "orchestration_error",
    };
    failure(code, error.message)
}

fn invalid(message: impl Into<String>) -> String {
    failure("invalid_request", message.into())
}

fn summary(task: &Value) -> Value {
    let mut result = json!({
        "scheduledTaskId": task["id"],
        "title": task["title"],
        "prompt": task["prompt"],
        "enabled": task["enabled"],
        "projectId": task["projectId"],
        "boundThreadId": task["threadId"],
        "freshSession": task["threadMode"] == "fresh_session",
        "schedule": task["schedule"],
        "nextRunAt": task["nextRunAt"],
        "lastRunStatus": task["lastRunStatus"],
    });
    if let Some(has_secret) = task["webhook"]["hasSecret"].as_bool() {
        result["webhookSignature"] = json!(if has_secret { "set" } else { "none" });
    }
    result
}

impl AgentTools<'_> {
    pub(super) async fn scheduled_task(&self, name: &str, input: &Value) -> ToolResult {
        if name == LIST {
            return self.list_scheduled_tasks(input).await;
        }
        let (caller, access) = self.scheduled_write_access().await?;
        match name {
            SAVE if input.get("scheduledTaskId").is_some() => {
                self.update_scheduled_task(input, &caller, access).await
            }
            SAVE => self.create_scheduled_task(input, &caller, access).await,
            DELETE => {
                let id = text(input, "scheduledTaskId");
                self.scheduled_tasks
                    .delete_agent_task(id.to_owned(), access)
                    .await
                    .map_err(task_error)?;
                Ok(json!({"scheduledTaskId": id, "deleted": true}))
            }
            RUN => self.run_scheduled_task(input, access).await,
            _ => unreachable!("only scheduled task tools dispatch here"),
        }
    }

    async fn scheduled_write_access(&self) -> Result<(Value, Access), String> {
        let caller = self.caller_shell(true).await.map_err(|message| {
            let code = match message.as_str() {
                "This MCP client has read-only access." => "capability_denied",
                "The calling thread was not found." => "thread_not_found",
                "The calling provider no longer owns an active thread run." => "parent_not_active",
                _ => "orchestration_error",
            };
            failure(code, message)
        })?;
        if !caller["linkOrigin"].is_null() {
            return Err(failure(
                "capability_denied",
                "A linked caller cannot change this environment's scheduled tasks.",
            ));
        }
        let owner = match &self.caller {
            Caller::Thread(caller) => Some(caller.clone()),
            Caller::Client { .. } => None,
        };
        let limit = self.caller.limit(&caller);
        Ok((
            caller,
            Access {
                caller: owner,
                limit,
            },
        ))
    }

    async fn list_scheduled_tasks(&self, input: &Value) -> ToolResult {
        let caller = self
            .caller_shell(false)
            .await
            .map_err(|error| failure("orchestration_error", error))?;
        let project = input["projectId"]
            .as_str()
            .or_else(|| caller["projectId"].as_str());
        let id = input["scheduledTaskId"].as_str();
        let tasks = self.scheduled_tasks.clone();
        let list = tokio::task::spawn_blocking(move || tasks.list())
            .await
            .map_err(|_| failure("orchestration_error", "Could not list scheduled tasks."))?
            .map_err(task_error)?;
        let tasks = list["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|task| project.is_none_or(|project| task["projectId"] == project))
            .filter(|task| id.is_none_or(|id| task["id"] == id))
            .map(summary)
            .collect::<Vec<_>>();
        Ok(json!({"tasks": tasks}))
    }

    async fn create_scheduled_task(
        &self,
        input: &Value,
        caller: &Value,
        access: Access,
    ) -> ToolResult {
        let (Some(prompt), Some(schedule)) = (input["prompt"].as_str(), input.get("schedule"))
        else {
            return Err(invalid("A new scheduled task needs prompt and schedule."));
        };
        let project_id = input["projectId"]
            .as_str()
            .or_else(|| caller["projectId"].as_str())
            .ok_or_else(|| {
                invalid("Pass projectId: this MCP client is not running inside a tern thread.")
            })?;
        let project = self.project(project_id).await.map_err(invalid)?;
        let bind = input["bindToCurrentThread"]
            .as_bool()
            .unwrap_or(caller["projectId"] == project_id);
        let thread_id = if bind {
            Some(binding(caller, project_id)?)
        } else {
            None
        };
        let model = caller
            .get("modelSelection")
            .filter(|model| !model.is_null())
            .or_else(|| {
                self.settings["projectSettingsOverrides"][project_id].get("defaultModelSelection")
            })
            .or_else(|| {
                project
                    .get("defaultModelSelection")
                    .filter(|model| !model.is_null())
            })
            .or_else(|| self.settings.get("defaultModelSelection"));
        let mut model = model_selection(model).map_err(|_| {
            invalid(format!(
                "Project {project_id} has no usable default model for this scheduled task."
            ))
        })?;
        // A bound run goes to the thread that is there, whose options stay as they are.
        if thread_id.is_none() {
            let provider = self
                .providers
                .as_array()
                .into_iter()
                .flatten()
                .find(|provider| provider["instanceId"] == model["instanceId"]);
            remembered_options::fill(&mut model, self.settings, provider);
        }
        let derived_title = first_line(prompt).unwrap_or("Scheduled task");
        let derived_title = truncate_utf16(derived_title, 80);
        let title = input["title"]
            .as_str()
            .and_then(first_line)
            .unwrap_or(derived_title);
        let mode = thread_mode(input["freshSession"] == true, thread_id.is_some(), false);
        let root = text(&project, "workspaceRoot");
        let workspace = workspace_strategy(root, bind).await?;
        let mut values = json!({
            "title": title, "prompt": prompt, "enabled": input["enabled"].as_bool().unwrap_or(true),
            "schedule": schedule, "projectId": project_id, "threadId": thread_id,
            "threadMode": mode, "workspaceStrategy": workspace, "modelSelection": model,
            "runtimeMode": access.limit.runtime_mode, "interactionMode": access.limit.interaction_mode,
            "createdBy": "agent", "creationSource": "mcp",
        });
        if let Some(key) = input["clientRequestId"].as_str() {
            values["commandId"] = json!(stable_command_id(
                self.caller.namespace(),
                "schedule-task",
                key
            ));
        }
        let saved = self
            .scheduled_tasks
            .save_agent_task(&values, access, None)
            .await
            .map_err(task_error)?;
        Ok(summary(&saved.encode()))
    }

    async fn update_scheduled_task(
        &self,
        input: &Value,
        caller: &Value,
        access: Access,
    ) -> ToolResult {
        let id = text(input, "scheduledTaskId");
        let existing = self
            .scheduled_tasks
            .agent_task(id.to_owned())
            .await
            .map_err(task_error)?
            .ok_or_else(|| {
                failure(
                    "task_not_found",
                    format!("Scheduled task {id} was not found."),
                )
            })?;
        let bind = input["bindToCurrentThread"].as_bool();
        let fresh = input["freshSession"].as_bool();
        if bind == Some(false) && fresh == Some(true) && existing.thread_id.is_some() {
            return Err(invalid(
                "To move this task to a new thread with fresh sessions, first unbind it, then set freshSession in a second call.",
            ));
        }
        let destination = match bind {
            Some(true) => Some(binding(caller, &existing.project_id)?),
            Some(false) => None,
            None => existing.thread_id.as_deref(),
        };
        let workspace = if destination.is_some() == existing.thread_id.is_some() {
            existing.workspace_strategy.clone()
        } else {
            let project = self.project(&existing.project_id).await.map_err(invalid)?;
            workspace_strategy(text(&project, "workspaceRoot"), destination.is_some()).await?
        };
        let mode = if fresh.is_none() && bind.is_none() {
            existing.thread_mode.as_str()
        } else {
            thread_mode(
                fresh.unwrap_or(bind != Some(false) && existing.thread_mode == "fresh_session"),
                destination.is_some(),
                bind != Some(false) && existing.thread_mode != "new_thread",
            )
        };
        let values = json!({
            "id": id, "requireExisting": true,
            "title": input["title"].as_str().and_then(first_line).unwrap_or(&existing.title),
            "prompt": input["prompt"].as_str().unwrap_or(&existing.prompt),
            "enabled": input["enabled"].as_bool().unwrap_or(existing.enabled),
            "schedule": input.get("schedule").unwrap_or(&existing.schedule),
            "projectId": existing.project_id, "threadId": destination,
            "unbindThread": bind == Some(false), "threadMode": mode, "workspaceStrategy": workspace,
            "modelSelection": existing.model_selection,
            "runtimeMode": existing.runtime_mode, "interactionMode": existing.interaction_mode,
            "createdBy": existing.created_by, "creationSource": existing.creation_source,
        });
        let saved = self
            .scheduled_tasks
            .save_agent_task(&values, access, Some(existing))
            .await
            .map_err(task_error)?;
        Ok(summary(&saved.encode()))
    }

    async fn run_scheduled_task(&self, input: &Value, access: Access) -> ToolResult {
        if access.limit.runtime_mode != "full-access" || access.limit.interaction_mode != "default"
        {
            return Err(failure(
                "capability_denied",
                "Running a scheduled task needs a live full-access/default calling thread or a full-access client.",
            ));
        }
        let ran = self
            .scheduled_tasks
            .run_agent_task(text(input, "taskId"), access)
            .await
            .map_err(|error| {
                if error.message == "Schedule task not found." {
                    invalid("The scheduled task was not found.")
                } else {
                    task_error(error)
                }
            })?;
        let mut result = json!({
            "taskId": ran.task.id, "threadId": ran.thread_id,
            "lastRunStatus": ran.task.last_run_status, "lastRunError": ran.task.last_run_error,
            "runCount": ran.task.run_count, "nextRunAt": ran.task.next_run_at,
        });
        if let Some(thread_id) = ran.thread_id {
            result["link"] = json!(self.link(&thread_id, &ran.task.title));
        }
        Ok(result)
    }
}

fn binding<'a>(caller: &'a Value, project_id: &str) -> Result<&'a str, String> {
    let id = caller["id"].as_str().ok_or_else(|| {
        invalid("bindToCurrentThread needs an agent running inside a tern thread.")
    })?;
    if caller["projectId"] != project_id {
        return Err(invalid(
            "bindToCurrentThread binds to this thread, which belongs to a different project.",
        ));
    }
    Ok(id)
}

fn thread_mode(fresh: bool, bound: bool, continue_unbound: bool) -> &'static str {
    if fresh {
        "fresh_session"
    } else if bound || continue_unbound {
        "continue"
    } else {
        "new_thread"
    }
}

fn first_line(value: &str) -> Option<&str> {
    value
        .split(['\r', '\n', '\u{2028}', '\u{2029}'])
        .map(js_trim)
        .find(|line| !line.is_empty())
}

pub(super) fn truncate_utf16(value: &str, max: usize) -> &str {
    let mut remaining = max;
    for (index, character) in value.char_indices() {
        let Some(next) = remaining.checked_sub(character.len_utf16()) else {
            return &value[..index];
        };
        remaining = next;
    }
    value
}

async fn workspace_strategy(root: &str, bound: bool) -> ToolResult {
    if bound {
        return Ok(json!({"type": "root"}));
    }
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || {
        let has_ref = |name: &str| {
            git::Call::new(
                "mcp.scheduledTaskBase",
                &root,
                &["show-ref", "--verify", "--quiet", name],
            )
            .timeout(Duration::from_secs(5))
            .run()
            .is_ok_and(|output| output.exit_code == 0)
        };
        let remotes = git::list_remote_names(&root).unwrap_or_default();
        let remote = remotes
            .iter()
            .find(|name| *name == "origin")
            .or_else(|| remotes.first());
        let conventional = ["main", "master"];
        let remote_branch = remote.and_then(|remote| {
            let default = default_branch_of(&root, remote).ok().flatten();
            default
                .as_deref()
                .into_iter()
                .chain(conventional)
                .map(|branch| format!("{remote}/{branch}"))
                .find(|branch| has_ref(&format!("refs/remotes/{branch}")))
        });
        let base = remote_branch.unwrap_or_else(|| {
            conventional
                .into_iter()
                .find(|branch| has_ref(&format!("refs/heads/{branch}")))
                .unwrap_or("main")
                .to_owned()
        });
        json!({"type": "worktree", "baseRef": base, "startFromOrigin": true})
    })
    .await
    .map_err(|_| {
        failure(
            "orchestration_error",
            "Could not select the scheduled task's worktree base.",
        )
    })
}
