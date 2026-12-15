//! What Claude asks of the person while a turn runs, and the answers: tool approvals and
//! `AskUserQuestion` (`canUseTool`), MCP servers' forms (`onElicitation`), the resume dialog
//! (`onUserDialog`), and the hooks tern installs.
//!
//! Each request shows as a card (`buildApprovalRequestArtifacts`) and waits in
//! [`Session::requests`] until `respondToRuntimeRequest` answers it. A request nobody answers
//! is cancelled with its card: when Claude withdraws it (the SDK aborts the callback, and the
//! Node program cancels the call), when its query ends, and when the session closes.

use std::sync::Weak;

use serde_json::{Map, Value, json};
use tern_server_provider::adapter_error::{self};
use tern_server_provider::event::ProviderEvent;
use tern_server_provider::runtime_requests::{Pending, Response};
use tern_server_provider::tern_mcp_tools::own_approval_tool_named;
use tern_server_provider::{AdapterError, ids, schema};

use super::plans::held_tool_use_ids;
use super::state::{PendingRequest, State};
use super::text::native_ref;
use super::{Session, now};
use crate::adapter::approval::{self, Decision};
use crate::adapter::instance::DRIVER;
use crate::adapter::tool::{self, RequestKind};
use crate::pipe::CallbackError;
use crate::query::options::subagent_start_hook_output;

/// A request's node, request and card, as reported.
#[derive(Debug, Clone)]
pub(crate) struct Card {
    node: Map<String, Value>,
    request: Map<String, Value>,
    turn_item: Map<String, Value>,
}

/// What a card shows.
struct CardSpec<'a> {
    native_item_id: &'a str,
    native_request_id: &'a str,
    /// The node it hangs under; the call's own when `None`.
    parent_node_id: Option<Value>,
    request_kind: &'a str,
    /// The tool of tern's own server it asks to call.
    own_tool: Option<String>,
    prompt: Option<&'a str>,
    app_name: Option<&'a str>,
    options: Option<Value>,
    presentation: Map<String, Value>,
    questions: Option<Vec<Value>>,
}

/// A request waiting for its answer. Dropped unanswered, it cancels the request and its card.
struct Waiting {
    session: Weak<Session>,
    request_id: String,
    card: Option<Card>,
}

impl Waiting {
    /// The answer, or `None` once the request was cancelled.
    async fn answer(mut self, pending: Pending) -> Option<Response> {
        let answer = pending.await;
        if answer.is_some() {
            // Answered: the server settles the card.
            self.card = None;
            if let Some(session) = self.session.upgrade() {
                session.lock().pending_requests.remove(&self.request_id);
            }
        }
        answer
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let (Some(card), Some(session)) = (self.card.take(), self.session.upgrade()) else {
            return;
        };
        session.requests.cancel(&self.request_id);
        let mut state = session.lock();
        state.pending_requests.remove(&self.request_id);
        session.cancel_card(&card);
    }
}

/// What a callback does once it read the state.
enum Next<T, W = Waiting> {
    Answer(T),
    Wait(W, Pending),
}

/// The answer to a tool request with no turn to ask in.
fn no_turn(tool_use_id: &Value) -> Value {
    json!({
        "behavior": "deny",
        "message": "Claude's adapter has no active turn for this tool request.",
        "toolUseID": tool_use_id,
    })
}

fn request_kind(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::Command => "command",
        RequestKind::FileChange => "file-change",
        RequestKind::FileRead => "file-read",
    }
}

impl Session {
    /// `buildApprovalRequestArtifacts`, reported (node, request, card), with the request opened
    /// to wait for its answer.
    fn open_card(
        &self,
        state: &mut State,
        spec: CardSpec<'_>,
    ) -> Result<(Waiting, Pending), CallbackError> {
        let Some(turn) = state.active_turn.as_mut() else {
            return Err(CallbackError("Claude's turn ended before it asked.".into()));
        };
        let Some(provider_session_id) = turn.input["providerThread"]["providerSessionId"]
            .as_str()
            .map(str::to_owned)
        else {
            return Err(CallbackError(format!(
                "Provider thread {} is missing a provider session id.",
                turn.provider_thread_id()
            )));
        };
        let created_at = now();
        let (request_id, pending) = self
            .requests
            .open(Some(&turn.provider_turn_id), Some(spec.native_request_id));
        let node_id = ids::runtime_request_node(&request_id);
        let ordinal = turn.item_ordinal(&format!(
            "{}:approval:{}",
            spec.native_item_id, spec.native_request_id
        ));
        let reference = native_ref(spec.native_request_id, "strong");
        let question = spec.questions.is_some();
        let category = if question {
            "user_input_request"
        } else {
            "approval_request"
        };
        let node = schema::object(json!({
            "id": node_id,
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "parentNodeId": spec
                .parent_node_id
                .unwrap_or_else(|| json!(ids::provider_item_node(DRIVER, spec.native_item_id))),
            "rootNodeId": turn.root_node_id(),
            "kind": category,
            "status": "waiting",
            "countsForRun": false,
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
            "nativeItemRef": reference,
            "runtimeRequestId": request_id,
            "checkpointScopeId": null,
            "startedAt": created_at,
            "completedAt": null,
        }));
        let mut capability = json!({ "type": "live", "providerSessionId": provider_session_id });
        if !question && spec.request_kind != "mcp-elicitation" {
            capability["supportsFeedback"] = json!(true);
        }
        let request = schema::object(json!({
            "id": request_id,
            "nodeId": node_id,
            "providerTurnId": turn.provider_turn_id,
            "nativeRequestRef": reference,
            "kind": spec.request_kind,
            "status": "pending",
            "responseCapability": capability,
            "createdAt": created_at,
            "resolvedAt": null,
        }));
        let mut turn_item = schema::object(json!({
            "id": ids::runtime_request_item(&request_id),
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "nodeId": node_id,
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
            "nativeItemRef": reference,
            "parentItemId": null,
            "ordinal": ordinal,
            "status": "waiting",
            "title": null,
            "startedAt": created_at,
            "completedAt": null,
            "updatedAt": created_at,
            "type": category,
            "requestId": request_id,
        }));
        match spec.questions {
            Some(questions) => {
                turn_item.insert("questions".into(), Value::Array(questions));
            }
            None => {
                turn_item.insert("requestKind".into(), json!(spec.request_kind));
                if let Some(tool) = spec.own_tool {
                    turn_item.insert("toolName".into(), json!(tool));
                }
                if let Some(prompt) = spec.prompt {
                    turn_item.insert("prompt".into(), json!(prompt));
                }
                if let Some(app_name) = spec.app_name {
                    turn_item.insert("appName".into(), json!(app_name));
                }
                if let Some(options) = spec.options {
                    turn_item.insert("options".into(), options);
                }
                turn_item.extend(spec.presentation);
            }
        }
        let card = Card {
            node: schema::node(&node),
            request,
            turn_item: schema::turn_item(&turn_item),
        };
        let query = turn.query;
        state.pending_requests.insert(
            request_id.clone(),
            PendingRequest {
                kind: if question {
                    "user_input".into()
                } else {
                    spec.request_kind.to_owned()
                },
                query,
            },
        );
        self.emit(ProviderEvent::NodeUpdated {
            driver: DRIVER.into(),
            node: card.node.clone(),
        });
        self.emit(ProviderEvent::RuntimeRequestUpdated {
            driver: DRIVER.into(),
            thread_id: None,
            runtime_request: card.request.clone(),
        });
        self.emit_turn_item(card.turn_item.clone());
        Ok((
            Waiting {
                session: self.this.clone(),
                request_id,
                card: Some(card),
            },
            pending,
        ))
    }

    /// `cancelWithdrawnRequest`: a request nobody will answer closes with its card.
    fn cancel_card(&self, card: &Card) {
        let now = now();
        let mut request = card.request.clone();
        request.insert("status".into(), json!("cancelled"));
        request.insert("resolvedAt".into(), json!(now));
        let mut node = card.node.clone();
        node.insert("status".into(), json!("cancelled"));
        node.insert("completedAt".into(), json!(now));
        let mut turn_item = card.turn_item.clone();
        turn_item.insert("status".into(), json!("cancelled"));
        turn_item.insert("completedAt".into(), json!(now));
        turn_item.insert("updatedAt".into(), json!(now));
        self.emit(ProviderEvent::RuntimeRequestUpdated {
            driver: DRIVER.into(),
            thread_id: None,
            runtime_request: request,
        });
        self.emit(ProviderEvent::NodeUpdated {
            driver: DRIVER.into(),
            node,
        });
        self.emit_turn_item(turn_item);
    }

    /// Cancels what query `number` asked and nobody answered: it ended, so it reads no answer.
    pub(crate) fn cancel_requests_of(&self, state: &mut State, number: u64) {
        let asked: Vec<String> = state
            .pending_requests
            .iter()
            .filter(|(_, request)| request.query == number)
            .map(|(id, _)| id.clone())
            .collect();
        for id in asked {
            state.pending_requests.remove(&id);
            // Its waiter wakes unanswered and cancels the card.
            self.requests.cancel(&id);
        }
    }

    /// The turn's frames held for the echo show now: the CLI waits on the answer, and the
    /// person has to see what they answer about.
    fn release_for_request(&self, state: &mut State) {
        let Some(query) = state.active_turn.as_ref().map(|turn| turn.query) else {
            return;
        };
        self.release_held_frames(state, query);
    }

    /// `canUseTool`: `{toolName, input, options}` to a `PermissionResult`. A request that is not
    /// a tool call (the resume dialog) starts no row for it, as no result would end it.
    pub(crate) async fn can_use_tool(
        &self,
        request: &Value,
        start_tool_call: bool,
    ) -> Result<Value, CallbackError> {
        let tool_name = request["toolName"].as_str().unwrap_or_default();
        let tool_input = &request["input"];
        let options = &request["options"];
        let tool_use_id = &options["toolUseID"];
        let native_request_id = tool_use_id.as_str().unwrap_or_default();
        let next = {
            let mut state = self.lock();
            self.admit_tool_request(
                &mut state,
                tool_name,
                tool_input,
                options,
                native_request_id,
                start_tool_call,
            )?
        };
        let (waiting, pending, managed_ceiling) = match next {
            Next::Answer(answer) => return Ok(answer),
            Next::Wait((waiting, managed_ceiling), pending) => (waiting, pending, managed_ceiling),
        };
        let answer = waiting.answer(pending).await;
        if tool_name == "AskUserQuestion" {
            let Some(answer) = answer else {
                return Ok(json!({
                    "behavior": "deny",
                    "message": "User cancelled tool execution.",
                }));
            };
            let answers = answer.answers.unwrap_or_else(|| json!({}));
            return Ok(json!({
                "behavior": "allow",
                "updatedInput": {
                    "questions": tool_input["questions"],
                    "answers": approval::sdk_user_input_answers(&answers),
                },
                "toolUseID": tool_use_id,
            }));
        }
        let decision = answer
            .as_ref()
            .and_then(|answer| answer.decision.as_ref())
            .and_then(Value::as_str)
            .unwrap_or("cancel");
        let feedback = answer
            .as_ref()
            .and_then(|answer| answer.feedback.as_deref());
        Ok(approval::permission_result(
            tool_name,
            &Decision { decision, feedback },
            tool_input,
            tool_use_id,
            options.get("suggestions"),
            managed_ceiling,
        ))
    }

    /// What `canUseTool` does before it waits: an answer now, or a card to wait on.
    fn admit_tool_request(
        &self,
        state: &mut State,
        tool_name: &str,
        tool_input: &Value,
        options: &Value,
        native_request_id: &str,
        start_tool_call: bool,
    ) -> Result<Next<Value, (Waiting, bool)>, CallbackError> {
        let tool_use_id = &options["toolUseID"];
        let Some(turn) = state.active_turn.as_ref() else {
            return Ok(Next::Answer(no_turn(tool_use_id)));
        };
        let held = !turn.held_root_frames.is_empty();
        let asks = tool_name == "AskUserQuestion" || turn.requires_approval;
        // An `Agent` call shows as the subagent it starts.
        let start = tool_name != "Agent" && start_tool_call;
        if tool_name == "Agent" {
            self.remember_launch(state, native_request_id, tool_input, None);
        } else if start && !held {
            self.ensure_tool_started(
                state,
                native_request_id,
                tool_name,
                tool_input.clone(),
                None,
                None,
            );
        }
        // The SDK holds the prompt's echo back while a permission answer is due, so the held
        // frames show now; a proposed plan waits for its call's frame.
        if held && tool_name != "ExitPlanMode" && asks {
            self.release_for_request(state);
            if state.active_turn.is_none() {
                return Ok(Next::Answer(no_turn(tool_use_id)));
            }
            if start {
                self.ensure_tool_started(
                    state,
                    native_request_id,
                    tool_name,
                    tool_input.clone(),
                    None,
                    None,
                );
            }
        }
        let Some(turn) = state.active_turn.as_mut() else {
            return Ok(Next::Answer(no_turn(tool_use_id)));
        };
        let managed_ceiling = turn.input["runtimePolicy"]
            .get("maxRuntimeMode")
            .is_some_and(|mode| !mode.is_null());

        if tool_name == "AskUserQuestion" {
            let questions = approval::user_input_questions(tool_input);
            let root = (!start_tool_call).then(|| turn.root_node_id().clone());
            let (waiting, pending) = self.open_card(
                state,
                CardSpec {
                    native_item_id: native_request_id,
                    native_request_id,
                    parent_node_id: root,
                    request_kind: "user_input",
                    own_tool: None,
                    prompt: None,
                    app_name: None,
                    options: None,
                    presentation: Map::new(),
                    questions: Some(questions),
                },
            )?;
            return Ok(Next::Wait((waiting, managed_ceiling), pending));
        }

        if tool_name == "ExitPlanMode" {
            if let Some(markdown) = approval::proposed_plan(tool_input) {
                if held_tool_use_ids(turn).contains(native_request_id) {
                    turn.held_plans
                        .insert(native_request_id.to_owned(), markdown.to_owned());
                } else {
                    self.emit_proposed_plan(turn, native_request_id, markdown);
                }
            }
            return Ok(Next::Answer(json!({
                "behavior": "deny",
                "message": "The client captured your proposed plan. Stop here and wait for the user's feedback or implementation request in a later turn.",
                "toolUseID": tool_use_id,
            })));
        }

        let policy = &turn.input["runtimePolicy"];
        if policy["interactionMode"] == "plan" && policy["approvalPolicy"] == "never" {
            return Ok(Next::Answer(json!({
                "behavior": "deny",
                "message": "This tool requires approval in Plan mode, but approvals are disabled for this thread.",
                "toolUseID": tool_use_id,
            })));
        }

        if !turn.requires_approval {
            return Ok(Next::Answer(json!({
                "behavior": "allow",
                "updatedInput": tool_input,
                "toolUseID": tool_use_id,
            })));
        }

        let opened_mode = turn.permission_mode.clone();
        let active_mode = state
            .live
            .as_ref()
            .filter(|live| !live.permission_mode.is_empty())
            .map_or(opened_mode.clone(), |live| live.permission_mode.clone());
        if let Some(message) = approval::removal_safety_denial(tool_name, &active_mode, options) {
            return Ok(Next::Answer(json!({
                "behavior": "deny",
                "message": message,
                "toolUseID": tool_use_id,
            })));
        }

        let kind = request_kind(tool::classify(tool_name).request_kind);
        // The person approves the command itself; Claude's title and description only
        // summarize it.
        let command = tool_input["command"]
            .as_str()
            .filter(|command| !command.trim().is_empty());
        let words = |key: &str| options[key].as_str().map(str::to_owned);
        let prompt = command
            .map(str::to_owned)
            .or_else(|| words("title"))
            .or_else(|| words("description"))
            .or_else(|| words("decisionReason"))
            .unwrap_or_else(|| approval::summarize_tool_request(tool_name, tool_input));
        let presentation = approval::approval_presentation(&opened_mode, &prompt, options);
        let (waiting, pending) = self.open_card(
            state,
            CardSpec {
                native_item_id: native_request_id,
                native_request_id,
                parent_node_id: None,
                request_kind: kind,
                own_tool: own_approval_tool_named(tool_name, Some(tool_input)),
                prompt: Some(&prompt),
                app_name: None,
                options: None,
                presentation,
                questions: None,
            },
        )?;
        Ok(Next::Wait((waiting, managed_ceiling), pending))
    }

    /// `onElicitation`: `{request, requestId}` to an `ElicitationResult`. Only a form that asks
    /// for consent can be answered from a card; anything else is cancelled, which tells the
    /// server the request was dismissed rather than refused.
    pub(crate) async fn elicitation(&self, params: &Value) -> Result<Value, CallbackError> {
        let request = &params["request"];
        let server = request["serverName"].as_str().unwrap_or_default();
        let message = request["message"].as_str().unwrap_or_default();
        let grant_key = format!("{server}\u{0}{message}");
        let acceptance = approval::mcp_elicitation_acceptance(request);
        let next = {
            let mut state = self.lock();
            let active = state.active_turn.is_some();
            match acceptance.clone() {
                Some(acceptance) if active => {
                    if state.mcp_session_grants.contains(&grant_key) {
                        Next::Answer(acceptance)
                    } else {
                        // The CLI waits on this answer, so what the turn holds shows now.
                        if state
                            .active_turn
                            .as_ref()
                            .is_some_and(|turn| !turn.held_root_frames.is_empty())
                        {
                            self.release_for_request(&mut state);
                        }
                        let native_request_id = format!(
                            "mcp-elicitation:{}",
                            params["requestId"]
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| params["requestId"].to_string())
                        );
                        let app_name = request["displayName"]
                            .as_str()
                            .or_else(|| request["title"].as_str())
                            .unwrap_or(server)
                            .to_owned();
                        let (waiting, pending) = self.open_card(
                            &mut state,
                            CardSpec {
                                native_item_id: &native_request_id,
                                native_request_id: &native_request_id,
                                parent_node_id: None,
                                request_kind: "mcp-elicitation",
                                own_tool: None,
                                prompt: Some(message),
                                app_name: Some(&app_name),
                                options: Some(approval::mcp_elicitation_options()),
                                presentation: Map::new(),
                                questions: None,
                            },
                        )?;
                        Next::Wait(waiting, pending)
                    }
                }
                _ => {
                    tracing::warn!(
                        server,
                        mode = request["mode"].as_str(),
                        active_turn = active,
                        "Cancelled an MCP request the approval card cannot answer"
                    );
                    Next::Answer(json!({ "action": "cancel" }))
                }
            }
        };
        let (waiting, pending) = match next {
            Next::Answer(answer) => return Ok(answer),
            Next::Wait(waiting, pending) => (waiting, pending),
        };
        let answer = waiting.answer(pending).await;
        let decision = answer
            .as_ref()
            .and_then(|answer| answer.decision.as_ref())
            .and_then(Value::as_str)
            .unwrap_or("cancel");
        let acceptance = acceptance.unwrap_or_else(|| json!({ "action": "cancel" }));
        Ok(match decision {
            "acceptForSession" => {
                self.lock().mcp_session_grants.insert(grant_key);
                acceptance
            }
            "accept" => acceptance,
            // Never null: the SDK reads null as answered elsewhere and leaves the server
            // waiting.
            "cancel" => json!({ "action": "cancel" }),
            _ => json!({ "action": "decline" }),
        })
    }

    /// `onUserDialog`: Claude Code asks whether to compact a session it resumes after a long
    /// pause. tern asks the person, unless the instance turned idle compaction off.
    pub(crate) async fn user_dialog(&self, params: &Value) -> Result<Value, CallbackError> {
        let request = &params["request"];
        if request["dialogKind"] != "resume_return" {
            return Ok(json!({ "behavior": "cancelled" }));
        }
        if self.host.idle_compaction(&self.instance().instance_id) == "off" {
            return Ok(json!({ "behavior": "completed", "result": "continue" }));
        }
        let question = approval::resume_compaction_question(
            approval::dialog_count(&request["payload"]["sessionAgeMinutes"]),
            approval::dialog_count(&request["payload"]["estimatedTokens"]),
        );
        let tool_use_id = request
            .get("toolUseID")
            .filter(|id| !id.is_null())
            .unwrap_or(&params["requestId"])
            .clone();
        let result = self
            .can_use_tool(
                &json!({
                    "toolName": "AskUserQuestion",
                    "input": approval::resume_compaction_input(&question),
                    "options": { "toolUseID": tool_use_id },
                }),
                false,
            )
            .await?;
        if result["behavior"] != "allow" {
            return Ok(json!({ "behavior": "cancelled" }));
        }
        let result = match result["updatedInput"]["answers"][&question].as_str() {
            Some(approval::RESUME_COMPACTION_COMPACT_ANSWER) => "compact",
            Some(approval::RESUME_COMPACTION_NEVER_ANSWER) => "never",
            _ => "continue",
        };
        Ok(json!({ "behavior": "completed", "result": result }))
    }

    /// A hook tern installed: `SubagentStart` gives native subagents the device instructions,
    /// as they start from their task and not this session's system prompt.
    pub(crate) fn hook(&self, params: &Value) -> Value {
        match params["event"].as_str() {
            Some("SubagentStart") => subagent_start_hook_output(),
            _ => json!({}),
        }
    }

    /// `respondToRuntimeRequest`.
    pub(crate) fn respond(&self, input: Value) -> Result<Value, AdapterError> {
        let request_id = input["requestId"].as_str().unwrap_or_default().to_owned();
        let fail = |detail: String| {
            adapter_error::runtime_request_response(
                DRIVER,
                &request_id,
                &adapter_error::protocol(DRIVER, detail),
            )
            .into_adapter_error()
        };
        let pending = self.lock().pending_requests.get(&request_id).cloned();
        let Some(pending) = pending else {
            return Err(fail(format!(
                "No pending Claude runtime request {request_id}."
            )));
        };
        if pending.kind != "user_input" && input["decision"].is_null() {
            return Err(fail(format!(
                "Claude {} request {request_id} requires an approval decision.",
                pending.kind
            )));
        }
        self.requests.respond(input)?;
        Ok(Value::Null)
    }
}
