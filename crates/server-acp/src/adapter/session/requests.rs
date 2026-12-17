//! What the agent asks the user: approvals (`session/request_permission`,
//! `beginApprovalRequest`) and questions (`elicitation/create`, `beginUserInputRequest`). The
//! answers go back through [`super::answers`].
//!
//! An answer counts once it reached the agent's input: each is registered before it is sent,
//! and the runtime acknowledges it (`nativeResponseAcknowledgements`).

use serde_json::{Map, Value, json};
use tern_server_acp_core::elicitation::{
    ElicitationQuestionForm, parse_elicitation_form, with_optional_choices,
};
use tern_server_acp_core::flavor::{PermissionQuestion, PermissionRespond};
use tern_server_acp_core::model::{
    parse_permission_request, with_tracked_changed_paths, with_tracked_permission_tool_call,
    with_unknown_changed_paths,
};
use tern_server_acp_core::policy::{
    AcpApprovalGrantInput, AcpApprovalScope, AcpPermissionDisposition, AcpRuntimePolicy,
    AcpWorkspace, acp_mcp_tool_approval_elicitation_disposition,
};
use tern_server_acp_core::rpc::AcpError;
use tern_server_provider::ids;
use tokio::sync::oneshot;

use super::state::{PendingAnswer, PendingRequest, State};
use super::{NativeIds, Session, now};
use crate::adapter::schema::object;

/// The runtime policy a turn carries, as the client policy reads it.
pub(crate) fn runtime_policy(policy: &Value) -> AcpRuntimePolicy {
    AcpRuntimePolicy {
        runtime_mode: policy["runtimeMode"]
            .as_str()
            .unwrap_or("full-access")
            .to_owned(),
        cwd: policy["cwd"].as_str().map(str::to_owned),
        approval_policy: policy.get("approvalPolicy").cloned(),
        sandbox_policy: policy.get("sandboxPolicy").cloned(),
        workspace: policy.get("workspace").map(|workspace| AcpWorkspace {
            extra_roots: workspace["extraRoots"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|root| root.as_str().map(str::to_owned))
                .collect(),
        }),
    }
}

/// `selectPermissionOptionId`.
fn select_permission_option(params: &Value, decision: &str) -> Option<String> {
    let of_kind = |kind: &str| {
        params["options"]
            .as_array()?
            .iter()
            .find(|option| option["kind"] == kind)
            .and_then(|option| option["optionId"].as_str().map(str::to_owned))
    };
    match decision {
        "acceptForSession" => of_kind("allow_always").or_else(|| of_kind("allow_once")),
        "accept" => of_kind("allow_once"),
        _ => of_kind("reject_once"),
    }
}

fn selected(option: Option<String>) -> Value {
    match option {
        Some(option_id) => json!({ "outcome": { "outcome": "selected", "optionId": option_id } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

/// `providerRequestKind`.
fn provider_request_kind(kind: &str) -> &'static str {
    match kind {
        "read" | "search" | "fetch" => "file-read",
        "edit" | "delete" | "move" => "file-change",
        _ => "command",
    }
}

/// What a request handler does before it waits.
enum Admission<T> {
    /// The runtime was replaced: it never answers.
    Stale,
    Answer(Result<Value, AcpError>),
    Wait(T),
}

/// What a permission request waits on.
enum PermissionWait {
    /// An approval card: its decision.
    Approval {
        receiver: oneshot::Receiver<String>,
        request_id: String,
        turn_key: String,
        params: Value,
    },
    /// A question the flavor found in it: the user's answers, and the response they make.
    Question {
        receiver: oneshot::Receiver<Option<Value>>,
        request_id: String,
        respond: PermissionRespond,
    },
}

fn no_turn() -> AcpError {
    AcpError::transport("ACP agent requested input without an active turn")
}

/// A request handler of a runtime that was replaced never answers (`Effect.never`).
async fn never<T>() -> T {
    std::future::pending().await
}

impl Session {
    /// The `session/request_permission` handler.
    pub(crate) async fn permission_request(
        &self,
        generation: u64,
        transport_request_id: String,
        params: Value,
    ) -> Result<Value, AcpError> {
        let cancelled = || Ok(json!({ "outcome": { "outcome": "cancelled" } }));
        {
            let state = self.lock();
            // Only the root session's requests wake a run.
            if self.wakes_on_detached_request(&state)
                && params["sessionId"].as_str() != state.active_session_id.as_deref()
            {
                return cancelled();
            }
        }
        let _hold = self.hold_request(generation);
        match self.await_request_turn(generation).await {
            None => return never().await,
            Some(false) => return cancelled(),
            Some(true) => {}
        }
        let waiting = match self.admit_permission(generation, &transport_request_id, &params) {
            Admission::Stale => return never().await,
            Admission::Answer(answer) => return answer,
            Admission::Wait(waiting) => waiting,
        };
        let (receiver, request_id, turn_key, params) = match waiting {
            PermissionWait::Approval {
                receiver,
                request_id,
                turn_key,
                params,
            } => (receiver, request_id, turn_key, params),
            PermissionWait::Question {
                receiver,
                request_id,
                respond,
            } => {
                let answers = receiver.await.unwrap_or(None);
                if self.take_answered(generation, &request_id) {
                    return never().await;
                }
                let response = answers
                    .as_ref()
                    .and_then(Value::as_object)
                    .and_then(&respond);
                return response.map_or_else(cancelled, Ok);
            }
        };
        let decision = receiver.await.unwrap_or_else(|_| "cancel".to_owned());
        match self.settle_permission(generation, &request_id, &turn_key, &params, &decision) {
            Some(answer) => Ok(answer),
            None => never().await,
        }
    }

    /// The permission request's disposition: an answer now, or an approval card to wait on.
    fn admit_permission(
        &self,
        generation: u64,
        transport_request_id: &str,
        params: &Value,
    ) -> Admission<PermissionWait> {
        let mut state = self.lock();
        if state.generation != generation {
            return Admission::Stale;
        }
        let tool_call_id = params["toolCall"]["toolCallId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let session_id = params["sessionId"].as_str().unwrap_or_default();
        let root = state.active_session_id.as_deref() == Some(session_id);
        let known = state
            .active_turn
            .as_ref()
            .filter(|_| root)
            .and_then(|turn| turn.tools.get(&tool_call_id).cloned());
        let params = with_tracked_permission_tool_call(params, known.as_ref());
        if let Some(question) = self.flavor.extract_permission_question(&params) {
            return self.ask_permission_question(
                &mut state,
                generation,
                transport_request_id,
                &format!("{session_id}:question:{tool_call_id}"),
                &tool_call_id,
                question,
            );
        }
        let Some(turn) = state.active_turn.as_ref() else {
            return Admission::Answer(Err(AcpError::transport(format!(
                "Failed to handle an ACP permission request: {}",
                no_turn()
            ))));
        };
        let turn_key = turn.provider_turn_id.clone();
        let policy = runtime_policy(turn.runtime_policy());
        let mut policy_params = params.clone();
        if params["toolCall"]["kind"].is_null()
            && let Some(kind) = known.as_ref().and_then(|tool| tool.kind.clone())
        {
            policy_params["toolCall"]["kind"] = json!(kind);
        }
        let tracked = if state.unread_tool_calls.has(session_id, &tool_call_id) {
            Some(with_unknown_changed_paths(known.as_ref(), &tool_call_id))
        } else {
            known
        };
        let policy_request = with_tracked_changed_paths(&policy_params, tracked.as_ref());
        match self.flavor.permission_disposition(&policy, &policy_request) {
            AcpPermissionDisposition::Allow => {
                let option = select_permission_option(&params, "accept")
                    .or_else(|| select_permission_option(&params, "acceptForSession"));
                self.register_acknowledgement(&mut state, generation, transport_request_id);
                Admission::Answer(Ok(selected(option)))
            }
            AcpPermissionDisposition::Deny => {
                let option = select_permission_option(&params, "decline");
                self.register_acknowledgement(&mut state, generation, transport_request_id);
                Admission::Answer(Ok(selected(option)))
            }
            AcpPermissionDisposition::Ask => {
                let (answer, receiver) = oneshot::channel();
                let request_id = self.begin_approval_request(
                    &mut state,
                    &params,
                    generation,
                    transport_request_id,
                    PendingAnswer::Approval(answer),
                );
                Admission::Wait(PermissionWait::Approval {
                    receiver,
                    request_id,
                    turn_key,
                    params,
                })
            }
        }
    }

    /// A permission request the flavor reads as a question: a question card, whose answers
    /// make the permission response.
    fn ask_permission_question(
        &self,
        state: &mut State,
        generation: u64,
        transport_request_id: &str,
        native_item_id: &str,
        native_request_id: &str,
        question: PermissionQuestion,
    ) -> Admission<PermissionWait> {
        if state.active_turn.is_none() {
            return Admission::Answer(Err(AcpError::transport(format!(
                "Failed to handle ACP user input request: {}",
                no_turn()
            ))));
        }
        let questions = serde_json::to_value([&question.question]).unwrap_or_default();
        let (answer, receiver) = oneshot::channel();
        let request_id = self.begin_user_input_request(
            state,
            native_item_id,
            native_request_id,
            questions,
            generation,
            transport_request_id,
            PendingAnswer::UserInput(answer),
        );
        Admission::Wait(PermissionWait::Question {
            receiver,
            request_id,
            respond: question.respond,
        })
    }

    /// Forgets an answered request; true when its runtime was replaced, which never answers.
    fn take_answered(&self, generation: u64, request_id: &str) -> bool {
        let mut state = self.lock();
        state.pending_requests.remove(request_id);
        state.generation != generation
    }

    /// The answer to a decided approval; `None` for a runtime that was replaced.
    fn settle_permission(
        &self,
        generation: u64,
        request_id: &str,
        turn_key: &str,
        params: &Value,
        decision: &str,
    ) -> Option<Value> {
        let mut state = self.lock();
        if state.generation != generation {
            return None;
        }
        state.pending_requests.remove(request_id);
        // A card that never offered "this session" cannot be answered with it.
        let decision = match self.flavor.approval_options(params) {
            Some(offered)
                if decision == "acceptForSession"
                    && !offered
                        .iter()
                        .any(|option| option["decision"] == "acceptForSession") =>
            {
                "accept"
            }
            _ => decision,
        };
        if decision == "accept" || decision == "acceptForSession" {
            let kind = parse_permission_request(params).kind;
            state.policy_grants.record_approval(AcpApprovalGrantInput {
                tool_kind: &kind,
                scope: if decision == "acceptForSession" {
                    AcpApprovalScope::Session
                } else {
                    AcpApprovalScope::Turn
                },
                turn_key,
            });
        }
        if decision == "cancel" {
            return Some(json!({ "outcome": { "outcome": "cancelled" } }));
        }
        Some(selected(select_permission_option(params, decision)))
    }

    /// `beginApprovalRequest`: the approval card, its node and its runtime request.
    fn begin_approval_request(
        &self,
        state: &mut State,
        params: &Value,
        generation: u64,
        transport_request_id: &str,
        answer: PendingAnswer,
    ) -> String {
        self.close_text_streams(state);
        let parsed = parse_permission_request(params);
        let native_request_id = params["toolCall"]["toolCallId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let Some(turn) = state.active_turn.as_mut() else {
            return String::new();
        };
        let request_id = ids::allocate_runtime_request(
            self.driver,
            Some(&turn.provider_turn_id),
            Some(&native_request_id),
        );
        let now = now();
        let node_id = ids::runtime_request_node(&request_id);
        let request_kind = provider_request_kind(&parsed.kind);
        let reference = self.native_ref(&native_request_id, "weak");
        let ordinal = turn.item_ordinal(&format!(
            "{}:approval:{native_request_id}",
            turn.native_turn_id
        ));
        let runtime_request = object(json!({
            "id": request_id,
            "nodeId": node_id,
            "providerTurnId": turn.provider_turn_id,
            "nativeRequestRef": reference,
            "kind": request_kind,
            "status": "pending",
            "responseCapability": { "type": "live", "providerSessionId": self.provider_session_id },
            "createdAt": now,
            "resolvedAt": null,
        }));
        let node = self.request_node(
            turn,
            &node_id,
            "approval_request",
            &reference,
            &request_id,
            &now,
        );
        let mut turn_item = object(json!({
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
            "startedAt": now,
            "completedAt": null,
            "updatedAt": now,
            "type": "approval_request",
            "requestId": request_id,
            "requestKind": request_kind,
        }));
        if let Some(tool) = self.flavor.own_approval_tool(params) {
            turn_item.insert("toolName".into(), json!(tool));
        }
        if let Some(detail) = parsed.detail {
            turn_item.insert("prompt".into(), json!(detail));
        }
        if let Some(options) = self.flavor.approval_options(params) {
            turn_item.insert("options".into(), json!(options));
        }
        let thread_id = turn.thread_id().to_owned();
        self.register_acknowledgement(state, generation, transport_request_id);
        self.open_request(
            state,
            &thread_id,
            PendingRequest {
                generation,
                transport_request_id: transport_request_id.to_owned(),
                answer: Some(answer),
                runtime_request,
                node,
                turn_item,
            },
        );
        request_id
    }

    fn request_node(
        &self,
        turn: &super::state::ActiveTurn,
        node_id: &str,
        kind: &str,
        reference: &Value,
        request_id: &str,
        now: &str,
    ) -> Map<String, Value> {
        object(json!({
            "id": node_id,
            "threadId": turn.thread_id(),
            "runId": turn.run_id(),
            "parentNodeId": turn.root_node_id(),
            "rootNodeId": turn.root_node_id(),
            "kind": kind,
            "status": "waiting",
            "countsForRun": false,
            "providerThreadId": turn.provider_thread_id(),
            "providerTurnId": turn.provider_turn_id,
            "nativeItemRef": reference,
            "runtimeRequestId": request_id,
            "checkpointScopeId": null,
            "startedAt": now,
            "completedAt": null,
        }))
    }

    /// Keeps the request until it is answered and shows it.
    fn open_request(&self, state: &mut State, thread_id: &str, request: PendingRequest) {
        self.emit_node(&request.node);
        self.emit_runtime_request(thread_id, &request.runtime_request);
        self.emit_turn_item(&request.turn_item);
        let id = request.runtime_request["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        state.pending_requests.insert(id, request);
    }

    /// The `elicitation/create` handler.
    pub(crate) async fn elicitation(
        &self,
        generation: u64,
        transport_request_id: String,
        params: Value,
    ) -> Result<Value, AcpError> {
        let _hold = self.hold_request(generation);
        match self.await_request_turn(generation).await {
            None => return never().await,
            Some(false) => return Ok(json!({ "action": "cancel" })),
            Some(true) => {}
        }
        let (receiver, request_id, form) =
            match self.admit_elicitation(generation, &transport_request_id, &params) {
                Admission::Stale => return never().await,
                Admission::Answer(answer) => return answer,
                Admission::Wait(waiting) => waiting,
            };
        let answers = receiver.await.unwrap_or(None);
        if self.take_answered(generation, &request_id) {
            return never().await;
        }
        Ok(match answers.as_ref().and_then(Value::as_object) {
            None => json!({ "action": "cancel" }),
            Some(answers) => (form.respond)(answers),
        })
    }

    /// The elicitation's disposition: an answer now, or a question card to wait on.
    fn admit_elicitation(
        &self,
        generation: u64,
        transport_request_id: &str,
        params: &Value,
    ) -> Admission<(
        oneshot::Receiver<Option<Value>>,
        String,
        ElicitationQuestionForm,
    )> {
        let form_mode = params["mode"] == "form";
        if form_mode
            && (params["_meta"]["codex_approval_kind"] == "mcp_tool_call"
                || transport_request_id.starts_with("mcp_tool_call_approval_"))
        {
            let mut state = self.lock();
            if state.generation != generation {
                return Admission::Stale;
            }
            let Some(turn) = state.active_turn.as_ref() else {
                return Admission::Answer(Err(no_turn()));
            };
            let policy = runtime_policy(turn.runtime_policy());
            let disposition = acp_mcp_tool_approval_elicitation_disposition(
                &policy,
                params,
                Some(transport_request_id),
            );
            if let Some(disposition) = disposition
                && disposition != AcpPermissionDisposition::Ask
            {
                self.register_acknowledgement(&mut state, generation, transport_request_id);
                if disposition == AcpPermissionDisposition::Allow {
                    return Admission::Answer(Ok(json!({ "action": "accept", "content": {} })));
                }
            }
        }
        if params["mode"] == "url"
            && params["url"].is_string()
            && params["elicitationId"].is_string()
        {
            let mut state = self.lock();
            if state.generation != generation {
                return Admission::Stale;
            }
            self.register_acknowledgement(&mut state, generation, transport_request_id);
            return Admission::Answer(Ok(json!({ "action": "decline" })));
        }
        let decline = || Admission::Answer(Ok(json!({ "action": "decline" })));
        if !form_mode || params.get("requestedSchema").is_none() {
            return decline();
        }
        let form = match self.flavor.extract_elicitation_form(params) {
            Some(native) => with_optional_choices(native, params.get("requestedSchema")),
            None => {
                let allow_other = params["_meta"]["cognition.ai/allowOther"] == true;
                let message = params["message"].as_str().unwrap_or_default();
                let Some(parsed) =
                    parse_elicitation_form(params.get("requestedSchema"), message, allow_other)
                else {
                    return decline();
                };
                ElicitationQuestionForm {
                    questions: parsed.questions.clone(),
                    respond: Box::new(move |answers| match parsed.content(answers) {
                        None => json!({ "action": "cancel" }),
                        Some(content) => json!({ "action": "accept", "content": content }),
                    }),
                }
            }
        };
        let scope = match params.get("sessionId").and_then(Value::as_str) {
            Some(session_id) => session_id.to_owned(),
            None => format!(
                "request:{}",
                params["requestId"].as_str().unwrap_or_default()
            ),
        };
        let questions = serde_json::to_value(&form.questions).unwrap_or_default();
        let mut state = self.lock();
        if state.generation != generation {
            return Admission::Stale;
        }
        if state.active_turn.is_none() {
            return Admission::Answer(Err(AcpError::transport(format!(
                "Failed to handle ACP user input request: {}",
                no_turn()
            ))));
        }
        let ordinal = state.next_elicitation_ordinal;
        state.next_elicitation_ordinal += 1;
        let native_request_id = format!("{scope}:elicitation:{ordinal}");
        let (answer, receiver) = oneshot::channel();
        let request_id = self.begin_user_input_request(
            &mut state,
            &native_request_id,
            &native_request_id,
            questions,
            generation,
            transport_request_id,
            PendingAnswer::UserInput(answer),
        );
        Admission::Wait((receiver, request_id, form))
    }

    /// `beginUserInputRequest`: the card is the item `native_item_id`, and the request the
    /// agent's `native_request_id`.
    #[allow(clippy::too_many_arguments)]
    fn begin_user_input_request(
        &self,
        state: &mut State,
        native_item_id: &str,
        native_request_id: &str,
        questions: Value,
        generation: u64,
        transport_request_id: &str,
        answer: PendingAnswer,
    ) -> String {
        self.close_text_streams(state);
        let ids = NativeIds::of(self, state);
        let Some(turn) = state.active_turn.as_mut() else {
            return String::new();
        };
        let request_id = ids::allocate_runtime_request(
            self.driver,
            Some(&turn.provider_turn_id),
            Some(native_request_id),
        );
        let now = now();
        let node_id = ids.node(native_item_id);
        let reference = self.native_ref(native_item_id, "weak");
        let ordinal = turn.item_ordinal(native_item_id);
        let runtime_request = object(json!({
            "id": request_id,
            "nodeId": node_id,
            "providerTurnId": turn.provider_turn_id,
            "nativeRequestRef": self.native_ref(native_request_id, "weak"),
            "kind": "user_input",
            "status": "pending",
            "responseCapability": { "type": "live", "providerSessionId": self.provider_session_id },
            "createdAt": now,
            "resolvedAt": null,
        }));
        let node = self.request_node(
            turn,
            &node_id,
            "user_input_request",
            &reference,
            &request_id,
            &now,
        );
        let turn_item = object(json!({
            "id": ids.turn_item(native_item_id),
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
            "startedAt": now,
            "completedAt": null,
            "updatedAt": now,
            "type": "user_input_request",
            "requestId": request_id,
            "questions": questions,
        }));
        let thread_id = turn.thread_id().to_owned();
        self.register_acknowledgement(state, generation, transport_request_id);
        self.open_request(
            state,
            &thread_id,
            PendingRequest {
                generation,
                transport_request_id: transport_request_id.to_owned(),
                answer: Some(answer),
                runtime_request,
                node,
                turn_item,
            },
        );
        request_id
    }
}
