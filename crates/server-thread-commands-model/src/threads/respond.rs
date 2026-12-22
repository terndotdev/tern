//! What answering a runtime request decides, ported from `Orchestrator.ts`:
//! `runtime-request.respond` (`dispatchRuntimeRequestRespond`) for a live approval or question,
//! and `runtime-request.delivery.fail`, which an effect sends when the answer may not have
//! reached the agent, from the request, session, node and item that `tern-server-threads`'
//! `control` reads in the command's transaction and hands in.
//!
//! The reads come in steps, as the decision refuses: the request first (`live`), then its
//! session (`answers`), then what the answer settles (`respond`). A question whose provider takes
//! the answer as a message (`takes_message`) needs no live session: it checks who asked
//! (`asked_in`), builds the message (`answer_message`) and commits both plans (`with_message`).

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::Thread;
use tern_server_wire::time::iso;

use super::control::{scoped, settled};
use super::decide::thread_event;
use super::plan::{Effect, Event, Plan, Refusal, not_applied, not_applied_yet};
use crate::turns::schemas::ordered;

/// `RUNTIME_REQUEST_DELIVERY_FAILED_MESSAGE`, which names upstream's app; tern's names tern.
pub const DELIVERY_FAILED: &str = "tern could not confirm that your answer reached the agent. If the run stays stuck, stop it and try again.";

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

/// A pending request answered through its live session.
pub struct Live<'a> {
    pub request: &'a Map<String, Value>,
    /// Its `responseCapability`'s `providerSessionId`.
    pub session_id: &'a str,
}

/// The request as a live one, or why it takes no answer now.
pub fn live<'a>(
    request_id: &str,
    request: Option<&'a Map<String, Value>>,
) -> Result<Live<'a>, Refusal> {
    let dispatch = |cause: String| Err(Refusal::Dispatch(cause));
    let Some(request) = request else {
        return dispatch(format!("Runtime request {request_id} was not found."));
    };
    let status = text(request, "status").unwrap_or_default();
    if status != "pending" {
        return dispatch(format!("Runtime request {request_id} is {status}."));
    }
    let capability = request.get("responseCapability").unwrap_or(&Value::Null);
    match capability["type"].as_str() {
        Some("not_resumable") => {
            return dispatch(capability["reason"].as_str().unwrap_or_default().to_owned());
        }
        Some("live") => {}
        _ => {
            return Err(not_applied_yet("an answer the provider takes as a message"));
        }
    }
    Ok(Live {
        request,
        session_id: capability["providerSessionId"].as_str().unwrap_or_default(),
    })
}

/// The live request's session, as read for its `session_id`, and the answers it takes: a
/// question's (`decodeUserInputAnswers`) are text, a list of choices, or `{ answers }`, which is
/// unwrapped; an approval's are kept as given.
pub fn answers<'s>(
    live: &Live<'_>,
    session: Option<&'s Map<String, Value>>,
    answers: Option<&Value>,
) -> Result<(&'s Map<String, Value>, Option<Value>), Refusal> {
    let Some(session) = session else {
        return Err(Refusal::Dispatch(format!(
            "Provider session {} was not found.",
            live.session_id
        )));
    };
    let answers = if text(live.request, "kind") == Some("user_input") {
        question_answers(answers)?
    } else {
        answers.cloned()
    };
    Ok((session, answers))
}

pub fn question_answers(answers: Option<&Value>) -> Result<Option<Value>, Refusal> {
    let Some(Value::Object(given)) = answers else {
        return Ok(answers.cloned());
    };
    let mut decoded = Map::new();
    for (question, answer) in given {
        let answer = match answer {
            Value::String(_) => answer.clone(),
            Value::Array(items) if items.iter().all(Value::is_string) => answer.clone(),
            Value::Object(wrapped)
                if wrapped
                    .get("answers")
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().all(Value::is_string)) =>
            {
                wrapped["answers"].clone()
            }
            _ => {
                return Err(not_applied(
                    "an answer that is not text or a list of choices",
                    "upstream refuses it with its schema's message",
                ));
            }
        };
        decoded.insert(question.clone(), answer);
    }
    Ok(Some(Value::Object(decoded)))
}

/// Whether the pending question takes its answer as a message, which outlives the session that
/// asked it.
pub fn takes_message(request: &Map<String, Value>) -> bool {
    text(request, "kind") == Some("user_input")
        && text(request, "status") == Some("pending")
        && request
            .get("responseCapability")
            .is_some_and(|value| value["type"] == "message")
}

/// Whether the decision turns the request down.
pub fn declined(decision: Option<&str>) -> bool {
    matches!(decision, Some("decline" | "cancel"))
}

/// The provider thread that asked the question of `item`, whose record `answer_message` reads: the
/// one the thread still talks to, or an answer would reach another conversation.
pub fn asked_in<'a>(
    thread: &Thread,
    item: Option<&'a Map<String, Value>>,
) -> Result<&'a str, Refusal> {
    let Some(item) = item else {
        return Err(Refusal::Dispatch(
            "The original question could not be found.".into(),
        ));
    };
    text(item, "providerThreadId")
        .filter(|id| thread.text("activeProviderThreadId") == Some(*id))
        .ok_or_else(|| {
            Refusal::Dispatch("The question belongs to a different provider conversation.".into())
        })
}

/// The `message.dispatch` that carries the answers to the question of `item`, asked in the provider
/// thread `source`: the user's, behind a run under way, from the account that asked.
pub fn answer_message(
    thread: &Thread,
    request_id: &str,
    item: Option<&Map<String, Value>>,
    source: Option<&Map<String, Value>>,
    answers: Option<&Value>,
) -> Result<Map<String, Value>, Refusal> {
    if !source.is_some_and(|source| {
        text(source, "providerInstanceId").is_some()
            && text(source, "providerInstanceId") == thread.provider_instance_id()
    }) {
        return Err(Refusal::Dispatch(
            "The question belongs to a different provider account.".into(),
        ));
    }
    let Some(text) = item.and_then(|item| answer_text(item, answers)) else {
        return Err(Refusal::Dispatch(
            "Provide an answer to each Codex question.".into(),
        ));
    };
    Ok(Map::from_iter([
        (
            "messageId".into(),
            json!(format!("async-answer:{request_id}")),
        ),
        ("text".into(), json!(text)),
        ("attachments".into(), json!([])),
        ("createdBy".into(), json!("user")),
        ("creationSource".into(), json!("web")),
        (
            "dispatchMode".into(),
            json!({ "type": "queue_after_active" }),
        ),
        ("deliveryIntent".into(), json!("auto")),
    ]))
}

/// Codex receives async answers as an ordinary user message. Use the stored question order.
fn answer_text(item: &Map<String, Value>, answers: Option<&Value>) -> Option<String> {
    let questions = item.get("questions")?.as_array()?;
    let answers = answers?.as_object()?;
    if questions.is_empty() || questions.len() != answers.len() {
        return None;
    }
    let mut message = String::from("Answers to your questions:");
    for question in questions {
        let title = question["question"].as_str()?;
        let answer = answers.get(question["id"].as_str()?)?;
        let answer = match answer {
            Value::String(text) => text.clone(),
            Value::Array(choices) => choices
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?
                .join(", "),
            _ => return None,
        };
        if answer.trim().is_empty() {
            return None;
        }
        message.push_str(&format!("\n\n{title}\n{answer}"));
    }
    Some(message)
}

/// The plan of an answer sent as a message: what the answer settles, then what the message writes,
/// whose effects and other parts are the plan's.
pub fn with_message(settled: Plan, message: Option<Plan>) -> Plan {
    let Some(mut message) = message else {
        return settled;
    };
    let mut events = settled.events;
    events.append(&mut message.events);
    message.events = events;
    message
}

/// What `respond` reads of a request and what its answer settles.
pub struct Respond<'a> {
    pub thread_id: &'a str,
    pub thread: &'a Thread,
    pub command_id: &'a str,
    pub request_id: &'a str,
    pub request: &'a Map<String, Value>,
    /// The provider session for a live response. A message is planned separately.
    pub delivery: Option<(&'a str, &'a Map<String, Value>)>,
    pub decision: Option<&'a str>,
    /// As `answers` decoded them.
    pub answers: Option<Value>,
    /// The request's node, as stored; one of another thread is not settled.
    pub node: Option<Map<String, Value>>,
    /// The request's first approval or question item on its node.
    pub item: Option<Map<String, Value>>,
    pub now: i64,
}

/// `dispatchRuntimeRequestRespond`'s events and its `runtime-request.respond` effect: the request
/// resolved, its node and item settled (cancelled when declined), a question's answers on its
/// item, and a snoozed thread woken by an answered question.
pub fn respond(respond: Respond<'_>) -> Result<Plan, Refusal> {
    let Respond {
        thread_id,
        thread,
        command_id,
        request_id,
        request,
        delivery,
        decision,
        answers,
        node,
        item,
        now,
    } = respond;
    let node_id = text(request, "nodeId").unwrap_or_default();
    let request_node = node.filter(|node| text(node, "threadId") == Some(thread_id));
    let resolved_status = if declined(decision) {
        "cancelled"
    } else {
        "completed"
    };
    let now_iso = iso(now);
    let with_session = |mut event: Event| {
        if let Some((_, session)) = delivery {
            event.driver = text(session, "driver").map(str::to_owned);
            event.provider_instance_id = text(session, "providerInstanceId").map(str::to_owned);
        }
        event
    };
    let mut resolved = request.clone();
    resolved.insert("status".into(), json!("resolved"));
    resolved.insert("resolvedAt".into(), json!(now_iso));
    if let Some(decision) = decision {
        resolved.insert("decision".into(), json!(decision));
    }
    if let Some(answers) = &answers {
        resolved.insert("answers".into(), answers.clone());
    }
    let run_id = request_node.as_ref().and_then(|node| text(node, "runId"));
    let mut events = vec![with_session(scoped(
        "runtime-request.updated",
        thread_id,
        run_id,
        Some(node_id),
        None,
        &now_iso,
        resolved,
    ))];
    if let Some(request_node) = &request_node {
        events.push(with_session(scoped(
            "node.updated",
            thread_id,
            text(request_node, "runId"),
            text(request_node, "id"),
            None,
            &now_iso,
            settled(request_node, resolved_status, &now_iso),
        )));
    }
    if let Some(item) = &item {
        let mut updated = item.clone();
        if text(item, "type") == Some("user_input_request")
            && let Some(answers) = &answers
        {
            let questions: Map<String, Value> = item
                .get("questions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|question| {
                    Some((
                        question["id"].as_str()?.to_owned(),
                        question["question"].clone(),
                    ))
                })
                .collect();
            updated.insert(
                "questionAnswer".into(),
                json!({
                    "requestId": request_id,
                    "questionTextById": questions,
                    "answers": answers,
                    "attachmentsByQuestionId": {},
                }),
            );
        }
        updated.insert("status".into(), json!(resolved_status));
        updated.insert("completedAt".into(), json!(now_iso));
        updated.insert("updatedAt".into(), json!(now_iso));
        events.push(with_session(scoped(
            "turn-item.updated",
            thread_id,
            text(item, "runId"),
            text(item, "nodeId"),
            None,
            &now_iso,
            updated,
        )));
    }
    if delivery.is_some()
        && text(request, "kind") == Some("user_input")
        && resolved_status == "completed"
        && thread.has("snoozedUntil")
    {
        let mut awake = thread.clone();
        awake.set("snoozedUntil", Value::Null);
        awake.set("snoozedAt", Value::Null);
        awake.set("updatedAt", json!(now_iso));
        events.push(thread_event("thread.unsnoozed", &awake, &now_iso)?);
    }
    let effects = delivery
        .map(|(session_id, _)| {
            let mut effect_request = json!({
                "type": "runtime-request.respond",
                "providerSessionId": session_id,
                "requestId": request_id,
            });
            if let Some(decision) = decision {
                effect_request["decision"] = json!(decision);
            }
            if let Some(answers) = answers {
                effect_request["answers"] = answers;
            }
            Effect {
                id: format!("effect:{command_id}:runtime-request.respond:{request_id}"),
                request: effect_request,
            }
        })
        .into_iter()
        .collect();
    Ok(Plan {
        events,
        effects,
        ..Plan::default()
    })
}

/// `runtime-request.delivery.fail`: an error item on the request's `node`, as the answer may not
/// have reached the agent.
pub fn delivery_failure(
    thread_id: &str,
    thread: &Thread,
    request_id: &str,
    node: &Map<String, Value>,
    now: i64,
) -> Plan {
    let now_iso = iso(now);
    let item = ordered(&[
        (
            "id",
            json!(format!(
                "turn-item:runtime-request-delivery-failure:{request_id}"
            )),
        ),
        ("threadId", json!(thread_id)),
        ("runId", node.get("runId").cloned().unwrap_or(Value::Null)),
        ("nodeId", node["id"].clone()),
        (
            "providerThreadId",
            node.get("providerThreadId").cloned().unwrap_or(Value::Null),
        ),
        (
            "providerTurnId",
            node.get("providerTurnId").cloned().unwrap_or(Value::Null),
        ),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(0)),
        ("status", json!("failed")),
        ("title", json!("Answer delivery not confirmed")),
        ("startedAt", json!(now_iso)),
        ("completedAt", json!(now_iso)),
        ("updatedAt", json!(now_iso)),
        ("type", json!("error")),
        (
            "failure",
            json!({ "class": "transport_error", "message": DELIVERY_FAILED, "code": null, "retryable": null }),
        ),
    ]);
    Plan {
        events: vec![scoped(
            "turn-item.updated",
            thread_id,
            text(node, "runId"),
            text(node, "id"),
            thread.provider_instance_id(),
            &now_iso,
            item,
        )],
        ..Plan::default()
    }
}
