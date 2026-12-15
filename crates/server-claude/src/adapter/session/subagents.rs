//! Subagents Claude starts with its `Agent` tool: each shows as a subagent row of the turn and a
//! child thread holding its prompt, its replies, its thinking and its calls
//! (`updateClaudeSubagentNode` and the frames `handleSdkMessageFrame` reads for it).
//!
//! A subagent starts with its `task_started` frame, reports progress with `task_progress`, and
//! ends with its `Agent` call's result or its `task_notification`. Frames a subagent sends
//! before its task started wait for it (`pendingSubagentFramesByToolUseId`). A subagent outlives
//! the turn that started it, so the session keeps them; the query that runs them ends them when
//! it ends.
//!
//! Workflows, forked skills, a subagent resumed with `SendMessage` on a new query, the effort a
//! subagent's transcript reports and background subagents' wakes come
//! with later steps.

use serde_json::{Value, json};
use tern_server_provider::event::ProviderEvent;
use tern_server_provider::ids;
use tern_server_provider::model_options::OptionDescriptor;
use tern_server_provider::subagent_projection::{
    ChildThread, ConversationArtifacts, subagent_child_thread, subagent_conversation_artifacts,
    subagent_thread_title,
};
use tern_server_provider::{AdapterError, adapter_error};

use super::state::{Launch, State, Subagent};
use super::text::native_ref;
use super::{Session, now};
use crate::adapter::instance::DRIVER;
use crate::adapter::result::normalize_result_text;
use crate::adapter::tool::{self, Output, first_string_field};
use crate::pipe::Control;

/// `PENDING_CLAUDE_SUBAGENT_CAP`: launches and frame queues kept for tasks not started yet.
const PENDING_CAP: usize = 64;
/// `PENDING_CLAUDE_SUBAGENT_FRAME_CAP`: frames kept for one such task.
const PENDING_FRAME_CAP: usize = 256;

impl Session {
    /// Sends Stop only to the query that launched this exact task. Its normal
    /// task frames confirm the outcome and settle the child's projection.
    pub(super) async fn stop_subagent(&self, input: Value) -> Result<Value, AdapterError> {
        let task = &input["subagent"];
        let native_id = task["nativeTaskRef"]["nativeId"]
            .as_str()
            .unwrap_or_default();
        let provider = &input["providerThread"];
        let fail = |detail| adapter_error::protocol(DRIVER, detail).into_adapter_error();
        let control = {
            let state = self.lock();
            let current = state
                .subagents
                .get(native_id)
                .filter(|current| {
                    current.task["id"] == task["id"]
                        && current.task["runId"] == task["runId"]
                        && current.task["threadId"] == input["threadId"]
                        && current.task["startedAt"] == task["startedAt"]
                        && current.task["nativeTaskRef"]["strength"] == "strong"
                        && provider["id"].as_str() == Some(current.provider_thread_id.as_str())
                })
                .ok_or_else(|| fail("Claude has no matching subagent in this session."))?;
            if !matches!(current.status(), "pending" | "running" | "waiting") {
                return Ok(Value::Null);
            }
            let live = state
                .live
                .as_ref()
                .filter(|live| {
                    live.number == current.query
                        && !live.stopping
                        && provider["nativeThreadRef"]["nativeId"].as_str()
                            == Some(live.native_thread_id.as_str())
                })
                .ok_or_else(|| fail("Claude has no live query that owns this subagent."))?;
            live.control.clone()
        };
        control
            .control(Control::StopTask(native_id.to_owned()))
            .await
            .map_err(|_| fail("Claude did not accept the subagent Stop request."))?;
        Ok(Value::Null)
    }
}

/// Task types that are background work, not subagents (`CLAUDE_OPAQUE_BACKGROUND_TASK_KINDS`).
fn is_background_task_type(task_type: Option<&str>) -> bool {
    task_type == Some("local_bash")
}

/// `claudeTaskOutcome`.
fn task_outcome(status: Option<&str>) -> &'static str {
    match status {
        Some("completed") => "completed",
        Some("stopped") => "cancelled",
        _ => "failed",
    }
}

/// What changes on a subagent (`updateClaudeSubagentNode`'s input).
#[derive(Default)]
struct Update<'a> {
    task_id: &'a str,
    tool_use_id: Option<&'a str>,
    prompt: Option<&'a str>,
    title: Option<&'a str>,
    model: Option<String>,
    effort: Option<String>,
    owner_node_id: Option<Value>,
    native_task_type: Option<&'a str>,
    progress: Option<&'a str>,
    result: Option<String>,
    status: &'a str,
    /// A `task_started` may start a task id again on resume; nothing else reopens one.
    reopen: bool,
    native_run_id: Option<&'a str>,
}

impl Session {
    /// The task an `Agent` call started, once it did (`resolveSubagentByToolUseId`).
    pub(crate) fn subagent_task_of(&self, state: &State, tool_use_id: &str) -> Option<String> {
        state
            .subagent_tasks
            .get(tool_use_id)
            .filter(|task_id| state.subagents.contains_key(*task_id))
            .cloned()
    }

    /// `rememberClaudeSubagentLaunch`: what an `Agent` call asks for, kept for its task.
    pub(crate) fn remember_launch(
        &self,
        state: &mut State,
        tool_use_id: &str,
        input: &Value,
        owner_tool_use_id: Option<&str>,
    ) {
        if self.subagent_task_of(state, tool_use_id).is_some() {
            return;
        }
        let Some(turn) = state.active_turn.as_ref() else {
            return;
        };
        let catalog = self.host.model_catalog(&self.instance().instance_id);
        let requested = first_string_field(input, &["model"]);
        let model = match requested {
            Some("inherit") => owner_tool_use_id
                .is_none()
                .then(|| turn.input["modelSelection"]["model"].as_str())
                .flatten()
                .map(str::to_owned),
            Some(requested) => Some(catalog.slug(requested).to_owned()),
            None => None,
        };
        let already_has_model =
            pending_launch(state, tool_use_id).is_some_and(|launch| launch.model.is_some());
        let launch = Launch {
            model: model.filter(|_| !already_has_model),
            effort: first_string_field(input, &["effort"]).map(str::to_owned),
            owner_tool_use_id: owner_tool_use_id.map(str::to_owned),
        };
        if launch.model.is_some() || launch.effort.is_some() || launch.owner_tool_use_id.is_some() {
            remember_pending_launch(state, tool_use_id, launch);
        }
    }

    /// A subagent's frame: its model, its thinking and its reply, in its child thread. Returns
    /// whether the frame was the subagent's alone, so the turn reads nothing more of it.
    pub(crate) fn read_subagent_frame(&self, state: &mut State, message: &Value) -> bool {
        let Some(parent) = tool::parent_tool_use_id(message).map(str::to_owned) else {
            return false;
        };
        if message["type"] == "assistant" {
            let reported = message["message"]["model"]
                .as_str()
                .map(str::trim)
                .unwrap_or_default();
            // "<synthetic>" marks the CLI's notices, not the subagent's model.
            if !reported.is_empty() && reported != "<synthetic>" {
                let catalog = self.host.model_catalog(&self.instance().instance_id);
                let model = catalog.slug(reported).to_owned();
                match self.subagent_task_of(state, &parent) {
                    None => remember_pending_launch(
                        state,
                        &parent,
                        Launch {
                            model: Some(model),
                            ..Launch::default()
                        },
                    ),
                    Some(task_id) => {
                        let subagent = &state.subagents[&task_id];
                        if subagent.status() == "running"
                            && subagent.task["model"] != model.as_str()
                        {
                            self.update_subagent(
                                state,
                                Update {
                                    task_id: &task_id,
                                    tool_use_id: Some(&parent),
                                    model: Some(model),
                                    status: "running",
                                    ..Update::default()
                                },
                            );
                        }
                    }
                }
            }
        }
        // A frame of a subagent whose task has not started waits for it.
        if self.subagent_task_of(state, &parent).is_none() {
            hold_frame(state, &parent, message.clone());
            return true;
        }
        self.read_tool_frames(state, message);
        if message["type"] != "assistant" {
            return true;
        }
        let Some(task_id) = self.subagent_task_of(state, &parent) else {
            return true;
        };
        let at = now();
        let Some(subagent) = state.subagents.get_mut(&task_id) else {
            return true;
        };
        let content = message["message"]["content"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let thinking: Vec<&str> = content
            .iter()
            .filter(|block| block["type"] == "thinking")
            .filter_map(|block| block["thinking"].as_str())
            .filter(|text| !text.trim().is_empty())
            .collect();
        let uuid = message["uuid"].as_str().unwrap_or_default();
        for (index, text) in thinking.iter().enumerate() {
            let native_item_id = format!("{uuid}:thinking:{index}");
            let ordinal = subagent.next_ordinal();
            self.emit_turn_item(tern_server_provider::schema::object(json!({
                "id": ids::provider_item(DRIVER, &native_item_id),
                "threadId": subagent.child_thread_id,
                "runId": null,
                "nodeId": subagent.child_root_node_id,
                "providerThreadId": null,
                "providerTurnId": null,
                "nativeItemRef": native_ref(&native_item_id, "strong"),
                "parentItemId": null,
                "ordinal": ordinal,
                "type": "reasoning",
                "title": "Thinking",
                "text": text,
                "streaming": false,
                "status": "completed",
                "startedAt": at,
                "completedAt": at,
                "updatedAt": at,
            })));
        }
        let text = crate::adapter::result::text_from_content(&message["message"]["content"]);
        if text.is_empty() {
            return true;
        }
        let message_id = message["message"]["id"].as_str().map(str::to_owned);
        subagent.last_assistant_text = Some(
            match (
                &message_id,
                &subagent.last_assistant_message_id,
                &subagent.last_assistant_text,
            ) {
                (Some(id), Some(last), Some(earlier)) if id == last => format!("{earlier}\n{text}"),
                _ => text.clone(),
            },
        );
        subagent.last_assistant_message_id = message_id;
        let ordinal = subagent.next_ordinal();
        let (thread_id, root_node_id) = (
            subagent.child_thread_id.clone(),
            subagent.child_root_node_id.clone(),
        );
        self.emit_conversation(&Conversation {
            native_item_id: uuid,
            thread_id: &thread_id,
            sender_thread_id: None,
            root_node_id: &root_node_id,
            role: "assistant",
            workflow_script: None,
            text: &text,
            ordinal,
            now: &at,
        });
        true
    }

    /// A `task_started`, `task_progress` or `task_notification` frame. Returns whether it was
    /// one.
    pub(crate) fn read_task_frame(&self, state: &mut State, message: &Value) -> bool {
        if message["type"] != "system" {
            return false;
        }
        let task_id = message["task_id"].as_str().unwrap_or_default();
        let tool_use_id = message["tool_use_id"].as_str();
        match message["subtype"].as_str() {
            Some("task_started") => {
                if is_background_task_type(message["task_type"].as_str()) {
                    if let Some(turn) = state.active_turn.as_mut() {
                        turn.ignored_task_ids.insert(task_id.to_owned());
                    }
                    return true;
                }
                let launch = tool_use_id.and_then(|id| take_pending_launch(state, id));
                let owner = launch
                    .as_ref()
                    .and_then(|launch| launch.owner_tool_use_id.as_deref())
                    .and_then(|owner| self.subagent_task_of(state, owner))
                    .and_then(|owner| state.subagents.get(&owner));
                // A nested subagent runs its owner's model unless it asked for another.
                let model = launch
                    .as_ref()
                    .and_then(|launch| launch.model.clone())
                    .or_else(|| {
                        owner.and_then(|owner| owner.task["model"].as_str().map(str::to_owned))
                    });
                let owner_node_id = owner.map(|owner| owner.task["id"].clone());
                self.update_subagent(
                    state,
                    Update {
                        task_id,
                        tool_use_id,
                        prompt: message["prompt"].as_str(),
                        title: message["description"].as_str(),
                        model,
                        effort: launch.and_then(|launch| launch.effort),
                        owner_node_id,
                        native_task_type: message["task_type"].as_str(),
                        status: "running",
                        reopen: true,
                        native_run_id: message["run_id"].as_str(),
                        ..Update::default()
                    },
                );
            }
            Some("task_progress") => {
                let progress = message["description"]
                    .as_str()
                    .map(str::trim)
                    .unwrap_or_default();
                let ignored = state
                    .active_turn
                    .as_ref()
                    .is_some_and(|turn| turn.ignored_task_ids.contains(task_id));
                if !progress.is_empty() && !ignored {
                    self.update_subagent(
                        state,
                        Update {
                            task_id,
                            tool_use_id,
                            progress: Some(progress),
                            status: "running",
                            ..Update::default()
                        },
                    );
                }
            }
            Some("task_notification") => {
                let ignored = state
                    .active_turn
                    .as_ref()
                    .is_some_and(|turn| turn.ignored_task_ids.contains(task_id));
                if !ignored {
                    self.update_subagent(
                        state,
                        Update {
                            task_id,
                            tool_use_id,
                            result: message["summary"].as_str().map(str::to_owned),
                            status: task_outcome(message["status"].as_str()),
                            ..Update::default()
                        },
                    );
                }
            }
            _ => return false,
        }
        self.release_pending_frames(state, message);
        true
    }

    /// `takeReleasableSubagentFrames`: a started task's frames that waited for it.
    fn release_pending_frames(&self, state: &mut State, message: &Value) {
        let (Some(task_id), Some(tool_use_id)) =
            (message["task_id"].as_str(), message["tool_use_id"].as_str())
        else {
            return;
        };
        if !state.subagents.contains_key(task_id) {
            return;
        }
        state
            .subagent_tasks
            .insert(tool_use_id.to_owned(), task_id.to_owned());
        let Some(index) = state
            .pending_frames
            .iter()
            .position(|(id, _)| id == tool_use_id)
        else {
            return;
        };
        let (_, frames) = state.pending_frames.remove(index);
        for frame in frames {
            self.read_subagent_frame(state, &frame);
        }
    }

    /// An `Agent` call's result: a foreground subagent ends with its report. A background
    /// launch's acknowledgement settles nothing; its `task_notification` will.
    pub(crate) fn settle_subagent_launch(
        &self,
        state: &mut State,
        tool_use_id: &str,
        block: &Value,
        output: &Output,
    ) {
        let error = tool::is_result_error(block);
        if !error && tool::is_async_launch_ack(output) {
            return;
        }
        let Some(task_id) = self.subagent_task_of(state, tool_use_id) else {
            return;
        };
        let result = tool::subagent_result_text(output);
        self.update_subagent(
            state,
            Update {
                task_id: &task_id,
                tool_use_id: Some(tool_use_id),
                result: (!result.is_empty()).then_some(result),
                status: if error { "failed" } else { "completed" },
                ..Update::default()
            },
        );
    }

    /// `endSubagentsOfClosedQuery`: the subagents query `number` still ran end with it, and
    /// their calls with them.
    pub(crate) fn end_subagents_of_query(&self, state: &mut State, number: u64, interrupted: bool) {
        let running: Vec<String> = state
            .subagents
            .iter()
            .filter(|(_, subagent)| subagent.query == number && subagent.status() == "running")
            .map(|(task_id, _)| task_id.clone())
            .collect();
        for task_id in running {
            self.update_subagent(
                state,
                Update {
                    task_id: &task_id,
                    status: if interrupted { "cancelled" } else { "failed" },
                    ..Update::default()
                },
            );
        }
    }

    /// `updateClaudeSubagentNode`: the subagent's row, node, child thread and conversation as
    /// `update` changes them. A subagent tern does not know starts only as running; one that
    /// ended starts again only from its `task_started`.
    fn update_subagent(&self, state: &mut State, update: Update<'_>) {
        let existing = state.subagents.get(update.task_id).cloned().or_else(|| {
            update
                .tool_use_id
                .and_then(|id| self.subagent_task_of(state, id))
                .and_then(|task_id| state.subagents.get(&task_id).cloned())
        });
        let running = update.status == "running";
        if existing.is_none() && !running {
            return;
        }
        let ended = existing
            .as_ref()
            .is_some_and(|subagent| subagent.status() != "running");
        let reopen = update.reopen && ended && running;
        if ended && running && !reopen {
            return;
        }
        let Some(turn) = state.active_turn.as_mut() else {
            // Without a turn there is nothing to name a new subagent's run by; a known one
            // still ends, as its query does.
            if let Some(subagent) = existing {
                self.update_known_subagent(state, subagent, update, reopen);
            }
            return;
        };
        let subagent = match existing {
            Some(subagent) => subagent,
            None => {
                let ids = subagent_ids(turn.provider_thread_id(), update.task_id);
                let now = now();
                let instance_id = turn.input["modelSelection"]["instanceId"].clone();
                let task = tern_server_provider::schema::object(json!({
                    "id": ids.node_id,
                    "threadId": turn.thread_id(),
                    "runId": turn.run_id(),
                    "parentNodeId": update.owner_node_id.clone().unwrap_or_else(|| turn.root_node_id().clone()),
                    "origin": "provider_native",
                    "createdBy": "agent",
                    "driver": DRIVER,
                    "providerInstanceId": instance_id,
                    "providerThreadId": null,
                    "childThreadId": ids.child_thread_id,
                    "nativeTaskRef": native_ref(update.task_id, "strong"),
                    "prompt": update.prompt.unwrap_or_default(),
                    "title": update.title,
                    "model": update.model,
                    "result": null,
                    "startedAt": now,
                }));
                let ordinal = turn.item_ordinal(&format!("task:{}:subagent", update.task_id));
                Subagent {
                    task,
                    native_task_type: update.native_task_type.map(str::to_owned),
                    root_node_id: turn.root_node_id().clone(),
                    child_thread_id: ids.child_thread_id,
                    child_root_node_id: ids.child_root_node_id,
                    child_thread_created: false,
                    turn_item_id: ids.turn_item_id,
                    turn_item_ordinal: ordinal,
                    provider_turn_id: turn.provider_turn_id.clone(),
                    provider_thread_id: turn.provider_thread_id().to_owned(),
                    run_tool_use_id: update.tool_use_id.map(str::to_owned),
                    effort: update.effort.clone(),
                    next_child_item_ordinal: 100,
                    result_native_item_id: format!("task:{}:result", update.task_id),
                    result_item_ordinal: None,
                    last_assistant_text: None,
                    last_assistant_message_id: None,
                    query: turn.query,
                }
            }
        };
        self.update_known_subagent(state, subagent, update, reopen);
    }

    fn update_known_subagent(
        &self,
        state: &mut State,
        previous: Subagent,
        update: Update<'_>,
        reopen: bool,
    ) {
        let is_new = !state.subagents.contains_key(update.task_id)
            && !update
                .tool_use_id
                .is_some_and(|id| self.subagent_task_of(state, id).is_some());
        let lifecycle_changed = is_new
            || previous.status() != update.status
            || (update.reopen && update.status == "running");
        // A `task_started` with another call and a prompt resumes the subagent with a message.
        let resume_tool_use_id = (update.reopen && !is_new)
            .then_some(update.tool_use_id)
            .flatten()
            .filter(|id| {
                Some(*id) != previous.run_tool_use_id.as_deref() && update.prompt.is_some()
            })
            .map(str::to_owned);
        let now = now();
        let mut subagent = previous;
        // The turn under way knows the subagent from here on (`subagentsByTaskId.set`).
        if let Some(turn) = state.active_turn.as_mut() {
            turn.subagent_task_ids.insert(update.task_id.to_owned());
        }
        let turn = state.active_turn.as_ref();
        let moves_to_current_run = update.reopen && update.status == "running" && !is_new;
        if reopen {
            subagent.task.remove("progress");
            subagent.task.insert("result".into(), Value::Null);
            subagent.task.insert("startedAt".into(), json!(now));
            subagent.result_item_ordinal = None;
            if let Some(run) = update.native_run_id {
                subagent.result_native_item_id = format!("task:{}:result:{run}", update.task_id);
            }
        }
        if update.reopen {
            subagent.last_assistant_text = None;
            subagent.last_assistant_message_id = None;
        }
        if moves_to_current_run && let Some(turn) = turn {
            subagent.task.insert("runId".into(), turn.run_id().clone());
            subagent.provider_turn_id = turn.provider_turn_id.clone();
            subagent.query = turn.query;
        }
        if let Some(id) = &resume_tool_use_id {
            subagent.run_tool_use_id = Some(id.clone());
        }
        if subagent.native_task_type.is_none() {
            subagent.native_task_type = update.native_task_type.map(str::to_owned);
        }
        if subagent.effort.is_none() {
            subagent.effort = update.effort.clone();
        }
        let task = &mut subagent.task;
        task.insert("status".into(), json!(update.status));
        if let Some(prompt) = update.prompt {
            task.insert("prompt".into(), json!(prompt));
        }
        if let Some(title) = update.title {
            task.insert("title".into(), json!(title));
        }
        if let Some(model) = &update.model {
            task.insert("model".into(), json!(model));
        }
        let model = task["model"].as_str().map(str::to_owned);
        let parent_model = turn.and_then(|turn| turn.input["modelSelection"]["model"].as_str());
        let selection_model = model
            .as_deref()
            .filter(|model| !model.is_empty())
            .or(parent_model);
        if let (Some(selection_model), Some(instance_id)) = (
            selection_model,
            turn.map(|turn| turn.input["modelSelection"]["instanceId"].clone())
                .or_else(|| task.get("providerInstanceId").cloned()),
        ) {
            task.insert(
                "modelSelection".into(),
                self.subagent_model_selection(
                    &instance_id,
                    selection_model,
                    subagent.effort.as_deref(),
                ),
            );
        }
        if let Some(progress) = update.progress {
            task.insert("progress".into(), json!(progress));
        }
        if let Some(result) = &update.result {
            task.insert("result".into(), json!(result));
        }
        let completed_at = if update.status == "running" {
            Value::Null
        } else {
            task.get("completedAt")
                .filter(|at| !at.is_null())
                .cloned()
                .unwrap_or_else(|| json!(now))
        };
        task.insert("completedAt".into(), completed_at);
        task.insert("updatedAt".into(), json!(now));
        let task = tern_server_provider::schema::subagent(task);
        subagent.task = task.clone();

        // Its calls end with it.
        if !is_new && update.status != "running" {
            let place = subagent.place();
            let open: Vec<String> = state
                .subagent_tool_calls
                .iter()
                .filter(|(_, call)| call.place == place)
                .map(|(id, _)| id.clone())
                .collect();
            let calls = open
                .iter()
                .filter_map(|id| state.subagent_tool_calls.remove(id))
                .collect();
            let status = if update.status == "cancelled" {
                "interrupted"
            } else {
                "failed"
            };
            self.end_tool_calls(state.active_turn.as_ref(), calls, status, &now);
        }
        if let Some(tool_use_id) = update.tool_use_id {
            state
                .subagent_tasks
                .insert(tool_use_id.to_owned(), update.task_id.to_owned());
        }

        if !subagent.child_thread_created
            && let Some(turn) = state.active_turn.as_ref()
        {
            let title = subagent_thread_title(
                turn.input["appThread"]["title"]
                    .as_str()
                    .unwrap_or_default(),
                task["title"].as_str(),
                task["prompt"].as_str().unwrap_or_default(),
                turn.subagent_task_ids.len(),
            );
            let child = subagent_child_thread(ChildThread {
                parent_thread: &turn.input["appThread"],
                child_thread_id: &subagent.child_thread_id,
                parent_node_id: task["id"].as_str().unwrap_or_default(),
                active_provider_thread_id: None,
                provider_instance_id: task["providerInstanceId"].as_str().unwrap_or_default(),
                model_selection: task
                    .get("modelSelection")
                    .cloned()
                    .unwrap_or_else(|| turn.input["modelSelection"].clone()),
                title: &title,
                now: &now,
                created_by: "agent",
                creation_source: "provider",
            });
            self.emit(ProviderEvent::AppThreadCreated {
                driver: DRIVER.into(),
                app_thread: child,
                create_only: (!is_new).then_some(true),
            });
            subagent.child_thread_created = true;
        }

        let reference = task["nativeTaskRef"].clone();
        if lifecycle_changed {
            self.emit(ProviderEvent::NodeUpdated {
                driver: DRIVER.into(),
                node: tern_server_provider::schema::node(&tern_server_provider::schema::object(
                    json!({
                        "id": task["id"],
                        "threadId": task["threadId"],
                        "runId": task["runId"],
                        "parentNodeId": task["parentNodeId"],
                        "rootNodeId": subagent.root_node_id,
                        "kind": "subagent",
                        "status": update.status,
                        "countsForRun": false,
                        "providerThreadId": subagent.provider_thread_id,
                        "providerTurnId": subagent.provider_turn_id,
                        "nativeItemRef": reference,
                        "runtimeRequestId": null,
                        "checkpointScopeId": null,
                        "startedAt": task["startedAt"],
                        "completedAt": task["completedAt"],
                    }),
                )),
            });
        }
        // Before the child's records, so a resumed run can adopt the child thread.
        self.emit(ProviderEvent::SubagentUpdated {
            driver: DRIVER.into(),
            subagent: task.clone(),
        });
        if lifecycle_changed {
            self.emit(ProviderEvent::NodeUpdated {
                driver: DRIVER.into(),
                node: tern_server_provider::schema::node(&tern_server_provider::schema::object(
                    json!({
                        "id": subagent.child_root_node_id,
                        "threadId": subagent.child_thread_id,
                        "runId": null,
                        "parentNodeId": null,
                        "rootNodeId": subagent.child_root_node_id,
                        "kind": "root_turn",
                        "status": update.status,
                        "countsForRun": false,
                        "providerThreadId": null,
                        "providerTurnId": null,
                        "nativeItemRef": reference,
                        "runtimeRequestId": null,
                        "checkpointScopeId": null,
                        "startedAt": task["startedAt"],
                        "completedAt": task["completedAt"],
                    }),
                )),
            });
        }
        let prompt_item = if is_new {
            Some((format!("task:{}:prompt", update.task_id), 100))
        } else {
            resume_tool_use_id.as_ref().map(|id| {
                (
                    format!("task:{}:prompt:{id}", update.task_id),
                    subagent.next_ordinal(),
                )
            })
        };
        if let Some((native_item_id, ordinal)) = prompt_item {
            let sender = task["threadId"].as_str().map(str::to_owned);
            self.emit_conversation(&Conversation {
                native_item_id: &native_item_id,
                thread_id: &subagent.child_thread_id,
                sender_thread_id: sender.as_deref(),
                root_node_id: &subagent.child_root_node_id,
                role: "user",
                text: task["prompt"].as_str().unwrap_or_default(),
                // A new subagent's prompt says whether it is a workflow's script, which clients
                // collapse; tern runs no workflows yet, so none is. A resumed one's says nothing.
                workflow_script: is_new.then_some(false),
                ordinal,
                now: &now,
            });
        }
        let mut item = tern_server_provider::schema::object(json!({
            "id": subagent.turn_item_id,
            "threadId": task["threadId"],
            "runId": task["runId"],
            "nodeId": task["id"],
            "providerThreadId": subagent.provider_thread_id,
            "providerTurnId": subagent.provider_turn_id,
            "nativeItemRef": reference,
            "parentItemId": null,
            "ordinal": subagent.turn_item_ordinal,
            "status": task["status"],
            "title": task["title"],
            "startedAt": task["startedAt"],
            "completedAt": task["completedAt"],
            "updatedAt": task["updatedAt"],
            "type": "subagent",
            "subagentId": task["id"],
            "origin": task["origin"],
            "driver": task["driver"],
            "providerInstanceId": task["providerInstanceId"],
            "childThreadId": task["childThreadId"],
            "prompt": task["prompt"],
        }));
        if let Some(progress) = task.get("progress") {
            item.insert("progress".into(), progress.clone());
        }
        item.insert("result".into(), task["result"].clone());
        self.emit_turn_item(item);

        // The report shows in the child thread, unless its last reply already said it.
        let already_shown = update.status == "completed"
            && update.result.as_deref().is_some_and(|result| {
                normalize_result_text(subagent.last_assistant_text.as_deref().unwrap_or_default())
                    == normalize_result_text(result)
            });
        if let Some(result) = update.result.as_deref()
            && !result.trim().is_empty()
            && update.status != "running"
            && !already_shown
        {
            let ordinal = match subagent.result_item_ordinal {
                Some(ordinal) => ordinal,
                None => subagent.next_ordinal(),
            };
            subagent.result_item_ordinal = Some(ordinal);
            self.emit_conversation(&Conversation {
                native_item_id: &subagent.result_native_item_id,
                thread_id: &subagent.child_thread_id,
                sender_thread_id: None,
                root_node_id: &subagent.child_root_node_id,
                role: "assistant",
                workflow_script: None,
                text: result,
                ordinal,
                now: &now,
            });
        }
        state.subagents.insert(update.task_id.to_owned(), subagent);
    }

    /// `claudeSubagentModelSelection`: the subagent's model, with its effort when the model
    /// offers it.
    fn subagent_model_selection(
        &self,
        instance_id: &Value,
        model: &str,
        effort: Option<&str>,
    ) -> Value {
        let catalog = self.host.model_catalog(&self.instance().instance_id);
        let offered = effort.filter(|effort| {
            catalog
                .capabilities(Some(model))
                .option_descriptors
                .iter()
                .any(|descriptor| match descriptor {
                    OptionDescriptor::Select { id, options, .. } => {
                        id == "effort" && options.iter().any(|option| option.id == *effort)
                    }
                    _ => false,
                })
        });
        let mut selection = json!({ "instanceId": instance_id, "model": model });
        if let Some(effort) = offered {
            selection["options"] = json!([{ "id": "effort", "value": effort }]);
        }
        selection
    }

    /// `emitSubagentConversationMessage`.
    fn emit_conversation(&self, input: &Conversation<'_>) {
        let (message, item) = subagent_conversation_artifacts(ConversationArtifacts {
            message_id: &ids::provider_item_message(DRIVER, input.native_item_id),
            turn_item_id: &ids::provider_item(DRIVER, input.native_item_id),
            thread_id: input.thread_id,
            sender_thread_id: input.sender_thread_id,
            root_node_id: input.root_node_id,
            provider_thread_id: None,
            provider_turn_id: None,
            native_item_ref: native_ref(input.native_item_id, "strong"),
            role: input.role,
            text: input.text,
            workflow_script: input.workflow_script,
            ordinal: input.ordinal as i64,
            now: input.now,
        });
        self.emit(ProviderEvent::MessageUpdated {
            driver: DRIVER.into(),
            message,
        });
        self.emit_turn_item(item);
    }
}

/// A message of a subagent's conversation.
struct Conversation<'a> {
    native_item_id: &'a str,
    thread_id: &'a str,
    sender_thread_id: Option<&'a str>,
    root_node_id: &'a str,
    role: &'a str,
    text: &'a str,
    workflow_script: Option<bool>,
    ordinal: u64,
    now: &'a str,
}

/// `claudeSubagentIds`.
struct SubagentIds {
    node_id: String,
    child_root_node_id: String,
    child_thread_id: String,
    turn_item_id: String,
}

fn subagent_ids(provider_thread_id: &str, task_id: &str) -> SubagentIds {
    SubagentIds {
        node_id: ids::provider_item_node(DRIVER, &format!("task:{task_id}")),
        child_root_node_id: ids::provider_item_node(DRIVER, &format!("task:{task_id}:thread-root")),
        child_thread_id: ids::subagent_thread(
            DRIVER,
            None,
            &format!("{provider_thread_id}:{task_id}"),
            &std::collections::HashSet::new(),
        ),
        turn_item_id: ids::provider_item(DRIVER, &format!("task:{task_id}:subagent")),
    }
}

fn pending_launch<'a>(state: &'a State, tool_use_id: &str) -> Option<&'a Launch> {
    state
        .pending_launches
        .iter()
        .find(|(id, _)| id == tool_use_id)
        .map(|(_, launch)| launch)
}

/// `rememberPendingClaudeSubagentLaunch`: merged into what the call asked before; the oldest
/// is forgotten past the cap.
fn remember_pending_launch(state: &mut State, tool_use_id: &str, launch: Launch) {
    match state
        .pending_launches
        .iter_mut()
        .find(|(id, _)| id == tool_use_id)
    {
        Some((_, known)) => {
            if launch.model.is_some() {
                known.model = launch.model;
            }
            if launch.effort.is_some() {
                known.effort = launch.effort;
            }
            if launch.owner_tool_use_id.is_some() {
                known.owner_tool_use_id = launch.owner_tool_use_id;
            }
        }
        None => {
            state
                .pending_launches
                .push((tool_use_id.to_owned(), launch));
            if state.pending_launches.len() > PENDING_CAP {
                state.pending_launches.remove(0);
            }
        }
    }
}

fn take_pending_launch(state: &mut State, tool_use_id: &str) -> Option<Launch> {
    let index = state
        .pending_launches
        .iter()
        .position(|(id, _)| id == tool_use_id)?;
    Some(state.pending_launches.remove(index).1)
}

/// Keeps a frame of a subagent whose task has not started, within the caps.
fn hold_frame(state: &mut State, tool_use_id: &str, frame: Value) {
    if let Some((_, frames)) = state
        .pending_frames
        .iter_mut()
        .find(|(id, _)| id == tool_use_id)
    {
        if frames.len() < PENDING_FRAME_CAP {
            frames.push(frame);
        } else {
            tracing::warn!(
                parent_tool_use_id = tool_use_id,
                "Dropped a subagent's frame that came before its task started"
            );
        }
        return;
    }
    state
        .pending_frames
        .push((tool_use_id.to_owned(), vec![frame]));
    if state.pending_frames.len() > PENDING_CAP {
        let (dropped, _) = state.pending_frames.remove(0);
        tracing::warn!(
            parent_tool_use_id = dropped,
            "Dropped the frames of a subagent whose task never started"
        );
    }
}
