//! What Antigravity asks the user: approvals, its native questions, which share the permission
//! method, and `ask_question` forms. `request` is the ACP request's params as sent.

use serde_json::{Map, Value, json};
use tern_server_acp_core::elicitation::{
    ElicitationQuestionForm, UserInputOption, UserInputQuestion, parse_elicitation_form,
};
use tern_server_acp_core::model::js::js_trim;

use super::text::{TOOL_TEXT_LIMIT, bound_question_text, bound_warning_text};

const QUESTION_LABEL_LIMIT: usize = 512;
const SECURITY_WARNING_META_KEY: &str = "agy.security.warning";
const WARNING_TEXT_LIMIT: usize = 512;

fn tool_call_id(request: &Value) -> &str {
    request["toolCall"]["toolCallId"].as_str().unwrap_or("")
}

fn options(request: &Value) -> &[Value] {
    request["options"].as_array().map_or(&[], Vec::as_slice)
}

fn option_id(option: &Value) -> &str {
    option["optionId"].as_str().unwrap_or("")
}

/// `isAntigravityUserInputRequest`: native questions share the permission method, but their
/// choices are not approvals.
pub fn is_antigravity_user_input_request(request: &Value) -> bool {
    tool_call_id(request).starts_with("interaction_")
}

/// `antigravitySecurityWarning`: the shell and web Allow Always `_meta` warning, as option text.
fn security_warning(option: &Value) -> Option<String> {
    let warning = option
        .get("_meta")?
        .as_object()?
        .get(SECURITY_WARNING_META_KEY)?;
    let warning = warning.as_object()?;
    let field = |key: &str| match warning.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.as_str())),
        Some(_) => Err(()),
    };
    // A field of another type fails the whole decode.
    let (title, message) = (field("title").ok()?, field("message").ok()?);
    let text = message
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .or_else(|| title.map(js_trim))
        .filter(|text| !text.is_empty())?;
    Some(bound_warning_text(text, WARNING_TEXT_LIMIT))
}

/// `antigravityApprovalOptions`: the choices an approval card offers, each a
/// `ProviderApprovalOption`. A native question offers none.
pub fn antigravity_approval_options(request: &Value) -> Vec<Value> {
    if is_antigravity_user_input_request(request) {
        return Vec::new();
    }
    let with_kind = |kind: &str| {
        options(request).iter().find(|option| {
            option["kind"].as_str() == Some(kind) && !js_trim(option_id(option)).is_empty()
        })
    };
    let mut offered = Vec::new();
    if with_kind("allow_once").is_some() {
        offered.push(json!({ "decision": "accept", "label": "Allow once" }));
    }
    if let Some(always) = with_kind("allow_always") {
        let mut option =
            json!({ "decision": "acceptForSession", "label": "Allow for this thread" });
        if let Some(warning) = security_warning(always) {
            option["warning"] = Value::String(warning);
        }
        offered.push(option);
    }
    if with_kind("reject_once").is_some() {
        offered.push(json!({ "decision": "decline", "label": "Deny" }));
    }
    offered.push(json!({ "decision": "cancel", "label": "Cancel" }));
    offered
}

/// `questionLabel`: an option's name, or its id when the name is blank.
fn question_label(option: &Value) -> String {
    let name = js_trim(option["name"].as_str().unwrap_or(""));
    let label = if name.is_empty() {
        option_id(option)
    } else {
        name
    };
    bound_question_text(label, QUESTION_LABEL_LIMIT)
}

/// `extractAntigravityUserInputQuestion`: a native question as a single choice. `None` when the
/// request is not one, or its options lack distinct ids.
pub fn extract_antigravity_user_input_question(request: &Value) -> Option<UserInputQuestion> {
    let options = options(request);
    if !is_antigravity_user_input_request(request) || options.is_empty() {
        return None;
    }
    let mut ids = std::collections::HashSet::new();
    for option in options {
        let id = option_id(option);
        if js_trim(id).is_empty() || !ids.insert(id) {
            return None;
        }
    }
    let title = js_trim(request["toolCall"]["title"].as_str().unwrap_or(""));
    let question = if title.is_empty() {
        "Choose an option."
    } else {
        title
    };
    Some(UserInputQuestion {
        id: tool_call_id(request).to_owned(),
        header: "Question".to_owned(),
        question: bound_question_text(question, TOOL_TEXT_LIMIT),
        options: options
            .iter()
            .map(|option| UserInputOption {
                label: question_label(option),
                description: question_label(option),
                value: Some(option_id(option).to_owned()),
                preview: None,
            })
            .collect(),
        multi_select: Some(false),
        allow_custom_answer: Some(false),
        initial_answer: None,
        required: None,
    })
}

/// `makeAntigravityUserInputResponse`: the permission response that selects the answered option,
/// by its exact id or, from an older client, its one matching label. `None` keeps the question
/// open.
pub fn make_antigravity_user_input_response(
    request: &Value,
    answers: &Map<String, Value>,
) -> Option<Value> {
    extract_antigravity_user_input_question(request)?;
    // `decodeSingleAnswer`: a string, or a list of exactly one.
    let value = match answers.get(tool_call_id(request))? {
        Value::String(answer) => answer.as_str(),
        Value::Array(answer) if answer.len() == 1 => answer[0].as_str()?,
        _ => return None,
    };
    let options = options(request);
    let selected = |option: &Value| json!({ "outcome": { "outcome": "selected", "optionId": option_id(option) } });
    if let Some(exact) = options.iter().find(|option| option_id(option) == value) {
        return Some(selected(exact));
    }
    let mut labeled = options
        .iter()
        .filter(|option| question_label(option) == value);
    match (labeled.next(), labeled.next()) {
        (Some(option), None) => Some(selected(option)),
        _ => None,
    }
}

/// `extractAntigravityElicitationForm`: agy's `ask_question` puts each question in its field's
/// title and a count in the message, so a field with a title and no description asks its title.
pub fn extract_antigravity_elicitation_form(request: &Value) -> Option<ElicitationQuestionForm> {
    let schema = request.get("requestedSchema");
    let properties = schema
        .and_then(Value::as_object)
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object);
    if request.get("mode").and_then(Value::as_str) != Some("form") {
        return None;
    }
    let properties = properties?;
    let message = request.get("message").and_then(Value::as_str).unwrap_or("");
    let form = parse_elicitation_form(schema, message, false)?;
    let questions = form
        .questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            // `isAskQuestionField`: a string title and, if any, a string description.
            let field = properties.get(&question.id).and_then(Value::as_object);
            let title = field
                .and_then(|field| field.get("title"))
                .and_then(Value::as_str);
            let description = field.and_then(|field| field.get("description"));
            let asks_title = match (title, description) {
                (Some(title), None) => !js_trim(title).is_empty(),
                (Some(title), Some(Value::String(description))) => {
                    js_trim(description).is_empty() && !js_trim(title).is_empty()
                }
                _ => false,
            };
            match title.filter(|_| asks_title) {
                Some(title) => UserInputQuestion {
                    header: format!("Question {}", index + 1),
                    question: js_trim(title).to_owned(),
                    ..question.clone()
                },
                None => question.clone(),
            }
        })
        .collect();
    Some(ElicitationQuestionForm {
        questions,
        respond: Box::new(move |answers| match form.content(answers) {
            None => json!({ "action": "cancel" }),
            Some(content) => json!({ "action": "accept", "content": content }),
        }),
    })
}
