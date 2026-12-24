//! The agent tool catalog and handlers for the native MCP endpoint.

mod background_wait;
mod batch_creation;
mod delegation;
mod device;
mod exposure;
mod html;
mod issues;
mod mac_app;
mod orchestrator;
mod panel;
pub mod preview;
mod project;
mod pull_request;
mod remembered_options;
mod scheduled;
mod thread;
mod thread_interrupt;
mod thread_metadata;
mod thread_settings;
mod timeline;
mod workflow_step;
mod workflows;

use std::pin::Pin;
use std::sync::{Arc, LazyLock};

use serde_json::{Value, json};
use tern_server_mcp::ThreadCaller;
use tern_server_projection::shell_reads::Shell;
use tern_server_threads::threads::{Answer, Threads};
use tern_server_threads::turns::intake::Limit;
use tern_server_wire::own_tools::current_tool_name;

/// Upstream's recorded catalog, then the tools tern's own app carries out.
static TOOLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "the embedded array is immutable and embedded_catalogs_decode checks it as Vec<Value>"
    )]
    let mut tools: Vec<Value> = serde_json::from_str(include_str!("../fixtures/tools-list.json"))
        .expect("recorded MCP catalog is a JSON array");
    for own in [
        include_str!("../fixtures/panel-tools.json"),
        include_str!("../fixtures/mac-app-tools.json"),
        include_str!("../fixtures/preview-tools.json"),
        include_str!("../fixtures/workflow-tools.json"),
    ] {
        #[expect(
            clippy::expect_used,
            reason = "embedded_catalogs_decode checks each immutable tool array as Vec<Value>"
        )]
        tools.extend(
            serde_json::from_str::<Vec<Value>>(own).expect("tern's own tools are a JSON array"),
        );
    }
    tools
});

#[test]
fn embedded_catalogs_decode() {
    for catalog in [
        include_str!("../fixtures/tools-list.json"),
        include_str!("../fixtures/panel-tools.json"),
        include_str!("../fixtures/mac-app-tools.json"),
        include_str!("../fixtures/preview-tools.json"),
        include_str!("../fixtures/workflow-tools.json"),
    ] {
        let tools: Vec<Value> = serde_json::from_str(catalog).unwrap();
        assert!(!tools.is_empty());
        for tool in tools {
            assert!(
                tool["inputSchema"]["properties"].is_object(),
                "{}",
                tool["name"]
            );
        }
    }
}

pub use exposure::{Exposure, Mode};

pub struct AgentTools<'a> {
    pub projects: &'a Arc<tern_server_projects::Projects>,
    pub threads: &'a Arc<Threads>,
    pub shell: &'a Arc<Shell>,
    pub caller: Caller,
    pub environment_id: &'a str,
    pub settings: &'a Value,
    pub providers: &'a Value,
    pub source_control: &'a tern_server_vcs::source_control::SourceControl,
    pub devices: &'a Arc<tern_server_devices::DeviceService>,
    pub mac_app: &'a Arc<tern_server_devices::mac_app::MacAppBridge>,
    /// The browser tabs of the tern apps connected to this server.
    pub previews: &'a Arc<preview::bridge::PreviewBridge>,
    /// The server's own folders, whose secrets no page gets.
    pub paths: &'a tern_server_files::ServerPaths,
    /// Where a thread's files are, such as a page its agent shows.
    pub attachments_dir: &'a str,
    /// Where a snapshot's picture is saved.
    pub browser_artifacts: &'a std::path::Path,
    pub scheduled_tasks: &'a Arc<tern_server_scheduled::ScheduledTasks>,
    pub workflows: &'a Arc<tern_server_scheduled::workflows::engine::Engine>,
    pub exposure: &'a Exposure,
    pub exposure_mode: Option<exposure::Mode>,
}

pub enum Caller {
    Thread(ThreadCaller),
    Client {
        namespace: String,
        access: String,
        narrowed_to: Option<Limit>,
    },
}

impl Caller {
    fn thread_id(&self) -> Option<&str> {
        match self {
            Self::Thread(caller) => Some(&caller.thread_id),
            Self::Client { .. } => None,
        }
    }

    pub fn namespace(&self) -> &str {
        match self {
            Self::Thread(caller) => &caller.credential_id,
            Self::Client { namespace, .. } => namespace,
        }
    }

    fn limit(&self, shell: &Value) -> Limit {
        match self {
            Self::Thread(_) => Limit {
                runtime_mode: text(shell, "runtimeMode").to_owned(),
                interaction_mode: text(shell, "interactionMode").to_owned(),
            },
            Self::Client {
                access,
                narrowed_to,
                ..
            } => {
                let mut limit = Limit {
                    runtime_mode: if access == "read-only" {
                        "approval-required"
                    } else {
                        access
                    }
                    .to_owned(),
                    interaction_mode: "default".to_owned(),
                };
                if let Some(narrowed) = narrowed_to {
                    if narrowed.exceeded(&limit.runtime_mode, "plan").is_some() {
                        limit.runtime_mode.clone_from(&narrowed.runtime_mode);
                    }
                    limit
                        .interaction_mode
                        .clone_from(&narrowed.interaction_mode);
                }
                limit
            }
        }
    }
}

type CallFuture<'a> = Pin<Box<dyn Future<Output = Result<Value, (i32, String)>> + Send + 'a>>;
type ToolResult = Result<Value, String>;

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}

fn with_dimensions(bytes: Vec<u8>) -> Option<(Vec<u8>, u32, u32)> {
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    Some((bytes, width, height))
}

#[test]
fn dimensions_need_both_complete_fields() {
    let mut bytes = [0; 24];
    bytes[16..20].copy_from_slice(&1024_u32.to_be_bytes());
    bytes[20..].copy_from_slice(&512_u32.to_be_bytes());
    assert_eq!(
        with_dimensions(bytes.to_vec()),
        Some((bytes.to_vec(), 1024, 512))
    );
    assert_eq!(with_dimensions(bytes[..23].to_vec()), None);
}

fn command_id() -> String {
    format!("mcp:{}", uuid::Uuid::new_v4())
}

fn answer(answer: Answer) -> ToolResult {
    match answer {
        Answer::Exit(Ok(result)) => Ok(result),
        Answer::Exit(Err(error)) => Err(error["message"]
            .as_str()
            .unwrap_or("The operation could not be completed.")
            .to_owned()),
        Answer::Defect(message) => Err(message),
    }
}

impl AgentTools<'_> {
    pub fn list(&self) -> Value {
        let tools = TOOLS
            .iter()
            .filter(|tool| {
                let name = text(tool, "name");
                self.offered(name)
                    && self
                        .exposure
                        .listed(self.caller.namespace(), name, self.exposure_mode)
            })
            .collect::<Vec<_>>();
        json!({"tools": tools})
    }

    /// Whether the caller is told of the tool. One that workflows being off keeps back can still be
    /// called, and says so.
    pub(crate) fn offered(&self, name: &str) -> bool {
        self.available(name) && (!workflows::is_tool(name) || self.workflows.enabled())
    }

    pub(crate) fn available(&self, name: &str) -> bool {
        if name == "tern_background_wait" {
            return matches!(&self.caller, Caller::Thread(caller) if caller.background_wait);
        }
        if name.starts_with("mac_app_") {
            return self.mac_app_available();
        }
        // `hiddenFromOutsideClients`: these act as the calling thread.
        if preview::is_tool(name)
            || html::is_tool(name)
            || name == panel::TOOL
            || workflows::is_tool(name)
        {
            return self.caller.thread_id().is_some();
        }
        if matches!(
            name,
            "create_threads" | "delegate_task" | "task_status" | "task_cancel"
        ) {
            return self.caller.thread_id().is_some();
        }
        !name.starts_with("device_") && !matches!(name, "tool_search" | "tool_call")
            || self.caller.thread_id().is_some()
    }

    pub fn call<'a>(&'a self, params: &'a Value) -> CallFuture<'a> {
        Box::pin(self.call_inner(params))
    }

    async fn call_inner(&self, params: &Value) -> Result<Value, (i32, String)> {
        let name = text(params, "name");
        if name == "tool_call" && self.exposure_mode == Some(Mode::Proxy) && self.available(name) {
            let input = &params["arguments"];
            let nested = text(input, "name");
            if matches!(nested, "" | "tool_call" | "tool_search") {
                return Err((
                    -32602,
                    "Pass a tool name returned by tool_search.".to_owned(),
                ));
            }
            return self.call_named(nested, input.get("arguments")).await;
        }
        self.call_named(name, params.get("arguments")).await
    }

    async fn call_named(&self, name: &str, input: Option<&Value>) -> Result<Value, (i32, String)> {
        // A resumed thread's agent may still call a tool by the name its history has.
        let current = current_tool_name(name);
        let name = &*current;
        let tool = TOOLS
            .iter()
            .find(|tool| text(tool, "name") == name && self.available(name));
        let Some(tool) = tool else {
            return Err((-32602, format!("Tool '{name}' not found")));
        };
        let empty = json!({});
        let input = input.unwrap_or(&empty);
        let schema = &tool["inputSchema"];
        let invalid = |message: String| {
            (
                -32602,
                format!("Invalid parameters for tool '{name}': {message}"),
            )
        };
        let input_object = input
            .as_object()
            .ok_or_else(|| invalid("Expected an object.".to_owned()))?;
        let properties = schema["properties"].as_object().ok_or_else(|| {
            (
                -32603,
                "The tool schema is missing its properties.".to_owned(),
            )
        })?;
        if let Some(unknown) = input_object
            .keys()
            .find(|key| !properties.contains_key(*key))
        {
            let accepted = properties.keys().cloned().collect::<Vec<_>>().join(", ");
            return Err(invalid(format!(
                "Unknown argument {unknown:?}. Accepted arguments: {accepted}."
            )));
        }
        let normalized = match name {
            "create_threads" => Some(batch_creation::normalize(input.clone()).map_err(invalid)?),
            "tern_background_wait" => {
                Some(background_wait::normalize(input_object.clone()).map_err(invalid)?)
            }
            "tern_thread_update" => {
                Some(thread_metadata::normalize(input_object.clone()).map_err(invalid)?)
            }
            name if scheduled::is_tool(name) => {
                Some(scheduled::normalize(input_object.clone()).map_err(invalid)?)
            }
            name if issues::is_tool(name) => Some(issues::normalize(input_object.clone())),
            name if workflows::is_tool(name) => {
                Some(workflows::normalize(input_object.clone()).map_err(invalid)?)
            }
            _ => None,
        };
        let input = normalized.as_ref().unwrap_or(input);
        if name == panel::TOOL
            && let Some(gone) = panel::retired(input)
        {
            return Ok(tool_result(Err(gone.to_owned())));
        }
        if !valid(schema, input) {
            return Err(invalid(
                "The arguments do not match the tool schema.".to_owned(),
            ));
        }
        if let Some(environment) = input["environmentId"].as_str()
            && environment != self.environment_id
        {
            return Ok(tool_result(Err(
                "This environment is not linked to the requested environment.".to_owned(),
            )));
        }
        if let Err(refusal) = self.check_step(tool).await {
            return Ok(tool_result(Err(refusal)));
        }
        if name == "tool_search" && self.exposure_mode.is_some() {
            return Ok(tool_result(Ok(self.search(text(input, "query")))));
        }
        if name == "tern_thread_interrupt" {
            return Ok(tool_result(self.interrupt_thread(input).await));
        }
        if name == "tern_thread_update" {
            return Ok(tool_result(self.update_thread(input).await));
        }
        if name == "create_threads" {
            let requests = input["threads"]
                .as_array()
                .ok_or_else(|| invalid("The arguments do not match the tool schema.".to_owned()))?;
            return Ok(tool_result(
                self.create_threads(requests, input["clientRequestId"].as_str())
                    .await,
            ));
        }
        if name == "tern_background_wait" {
            return Ok(tool_result(self.background_wait(input).await));
        }
        if scheduled::is_tool(name) {
            return Ok(tool_result(self.scheduled_task(name, input).await));
        }
        if issues::is_tool(name) {
            return Ok(tool_result(self.issue_tool(name, input).await));
        }
        if workflows::is_tool(name) {
            return Ok(tool_result(self.workflow(name, input).await));
        }
        if name.starts_with("device_") {
            let result = self.device(name, input).await;
            return Ok(match result {
                Ok(shot) if name == "device_screenshot" => device::image(shot),
                result => tool_result(result),
            });
        }
        if preview::is_tool(name) {
            return Ok(self.preview(name, input).await);
        }
        if name == panel::TOOL {
            return Ok(tool_result(self.open_panel(input).await));
        }
        if html::is_tool(name) {
            return Ok(self.html(name, input).await);
        }
        if name.starts_with("mac_app_") {
            let result = self.mac_app(name, input).await;
            return Ok(match result {
                Ok(shot) if name == "mac_app_screenshot" => mac_app::image(shot),
                result => tool_result(result),
            });
        }
        if matches!(
            name,
            "orchestrator_capabilities" | "delegate_task" | "task_status" | "task_cancel"
        ) {
            let result = match name {
                "orchestrator_capabilities" => self.capabilities(input).await,
                "delegate_task" => self.delegate(input).await,
                "task_cancel" => self.cancel_task(input).await,
                _ => self.task_status(input).await,
            };
            // Their failures are `OrchestratorMcpFailure`s; a plain message is a read that failed.
            return Ok(tool_result(result.map_err(|message| {
                if message.starts_with("{\"_tag\":\"OrchestratorMcpFailure\"") {
                    message
                } else {
                    let code =
                        if message == "The calling provider no longer owns an active thread run." {
                            "parent_not_active"
                        } else {
                            "orchestration_error"
                        };
                    json!({"_tag": "OrchestratorMcpFailure", "code": code, "message": message})
                        .to_string()
                }
            })));
        }
        let result = match name {
            "tern_thread_organize" => self.organize(input).await,
            "tern_thread_list" => self.list_threads(input).await,
            "tern_thread_read" => self.read_thread(input).await,
            "tern_thread_send" => self.send(input).await,
            "tern_thread_wait" => self.wait(input).await,
            "tern_thread_launch" => self.launch(input).await,
            "tern_thread_configure" => self.configure_thread(input).await,
            "tern_thread_search" => self.search_threads(input).await,
            "list_thread_pull_requests"
            | "link_pull_request"
            | "unlink_pull_request"
            | "link_pull_requests"
            | "unlink_pull_requests"
            | "watch_pull_request"
            | "unwatch_pull_request" => self.pull_request(name, input).await,
            _ => return Err((-32602, format!("Tool '{name}' is unavailable"))),
        };
        Ok(tool_result(result.map_err(|message| {
            if name.starts_with("tern_thread_") {
                let code = if message.contains("above this caller's") {
                    if message.contains("/default, above") && message.contains("/plan limit") {
                        "interaction_mode_escalation_denied"
                    } else {
                        "runtime_mode_escalation_denied"
                    }
                } else if message.starts_with("Child runtime mode ")
                    || message.starts_with("Option ")
                        && message.contains("sets the agent's own mode")
                {
                    "runtime_mode_escalation_denied"
                } else if message.starts_with("Child interaction mode ") {
                    "interaction_mode_escalation_denied"
                } else if message.starts_with("Model ") && message.contains(" is not advertised ") {
                    "model_unavailable"
                } else if message.contains("was not found")
                    || message.contains("no longer available")
                {
                    "thread_not_found"
                } else if message == "The calling provider no longer owns an active thread run." {
                    "parent_not_active"
                } else if name == "tern_thread_launch" || message.starts_with("Pass ") {
                    "invalid_request"
                } else {
                    "orchestration_error"
                };
                json!({"_tag": "OrchestratorMcpFailure", "code": code, "message": message})
                    .to_string()
            } else {
                message
            }
        })))
    }

    /// The thread as its shell reads, or `null` when there is none the caller may see: a workflow
    /// step sees no other step's.
    async fn shell(&self, id: &str) -> ToolResult {
        let shell = self.shell.clone();
        let id = id.to_owned();
        let other = self.caller.thread_id().filter(|caller| *caller != id);
        let other = other.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            let found = shell.thread_shell(&id)?;
            if let Some(caller) = other
                && workflow_step::is_step(&found)
                && workflow_step::is_step(&shell.thread_shell(&caller)?)
            {
                return Ok(Value::Null);
            }
            Ok(found)
        })
        .await
        .map_err(|_| "The operation could not be completed.".to_owned())?
    }

    async fn caller_shell(&self, write: bool) -> ToolResult {
        match &self.caller {
            Caller::Thread(caller) => {
                let shell = self.shell(&caller.thread_id).await?;
                if shell.is_null() || !shell["deletedAt"].is_null() {
                    return Err("The calling thread was not found.".to_owned());
                }
                if write && !caller.owns_shell(&shell) {
                    return Err(
                        "The calling provider no longer owns an active thread run.".to_owned()
                    );
                }
                Ok(shell)
            }
            Caller::Client { access, .. } if write && access == "read-only" => {
                Err("This MCP client has read-only access.".to_owned())
            }
            Caller::Client { .. } => Ok(Value::Null),
        }
    }

    async fn target(&self, input: &Value) -> ToolResult {
        let id = input["threadId"]
            .as_str()
            .or_else(|| self.caller.thread_id())
            .ok_or_else(|| {
                "Pass threadId: this MCP client is not running inside a tern thread.".to_owned()
            })?;
        let target = self.shell(id).await?;
        if target.is_null() || !target["deletedAt"].is_null() {
            return Err(format!("Thread {id} was not found."));
        }
        Ok(target)
    }
}

fn check_limit(limit: &Limit, target: &Value) -> Result<(), String> {
    let runtime = text(target, "runtimeMode");
    let interaction = text(target, "interactionMode");
    if limit.exceeded(runtime, interaction).is_some() {
        return Err(format!(
            "Thread {:?} runs in {runtime}/{interaction}, above this caller's {}/{} limit. For linked calls, this limit is also capped by the link's approved access. This call does not create an approval request. Have the user act directly in the target thread through an authorized client.",
            text(target, "id"),
            limit.runtime_mode,
            limit.interaction_mode,
        ));
    }
    Ok(())
}

pub fn tool_result(result: ToolResult) -> Value {
    match result {
        Ok(structured) => json!({
            "content": [{"type": "text", "text": structured.to_string()}],
            "structuredContent": structured,
            "isError": false,
        }),
        Err(message) => json!({
            "content": [{"type": "text", "text": message}],
            "isError": true,
        }),
    }
}

/// The structural part of the recorded JSON Schema. Specific invariants at the service
/// boundary (such as worktree ownership) are checked by the handler and service.
fn valid(schema: &Value, value: &Value) -> bool {
    if let Some(constant) = schema.get("const")
        && constant != value
    {
        return false;
    }
    if let Some(variants) = schema["enum"].as_array()
        && !variants.contains(value)
    {
        return false;
    }
    for alternatives in ["anyOf", "oneOf"] {
        if let Some(options) = schema[alternatives].as_array()
            && !options.iter().any(|option| valid(option, value))
        {
            return false;
        }
    }
    match text(schema, "type") {
        "object" => value.as_object().is_some_and(|object| {
            schema["required"].as_array().is_none_or(|required| {
                required
                    .iter()
                    .all(|name| object.contains_key(name.as_str().unwrap_or_default()))
            }) && object.iter().all(|(key, value)| {
                schema["properties"].get(key).map_or_else(
                    || schema["additionalProperties"] != false,
                    |property| valid(property, value),
                )
            })
        }),
        "array" => value.as_array().is_some_and(|items| {
            within(schema, items.len() as f64, "minItems", "maxItems")
                && items.iter().all(|item| valid(&schema["items"], item))
        }),
        "string" => value.as_str().is_some_and(|string| {
            within(
                schema,
                string.chars().count() as f64,
                "minLength",
                "maxLength",
            )
        }),
        "integer" | "number" => value.as_f64().is_some_and(|number| {
            (schema["type"] != "integer" || number.fract() == 0.0)
                && within(schema, number, "minimum", "maximum")
        }),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn within(schema: &Value, size: f64, min: &str, max: &str) -> bool {
    schema[min].as_f64().is_none_or(|min| size >= min)
        && schema[max].as_f64().is_none_or(|max| size <= max)
}
