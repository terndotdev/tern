//! What tern answers when Claude asks: the questions of `AskUserQuestion` and their answers,
//! an approval card's wording and the `PermissionResult` a decision makes, the consent an MCP
//! server's form asks for, and the question Claude Code asks when a session resumes after a
//! long pause.

use serde_json::{Map, Value, json};
use tern_server_wire::vt::strip_vt_control_characters;

use super::tool::{first_string_field, stringify, utf16_prefix};

/// `claudeUserInputQuestions`: the questions of an `AskUserQuestion` call, each named by its
/// text. A question without text, and an option without a label, are left out.
pub fn user_input_questions(input: &Value) -> Vec<Value> {
    let Some(questions) = input["questions"].as_array() else {
        return Vec::new();
    };
    let trimmed = |value: &Value| value.as_str().map(str::trim).unwrap_or_default().to_owned();
    questions
        .iter()
        .enumerate()
        .filter(|(_, record)| record.is_object())
        .filter_map(|(index, record)| {
            let question = trimmed(&record["question"]);
            if question.is_empty() {
                return None;
            }
            let header = match trimmed(&record["header"]) {
                header if header.is_empty() => format!("Question {}", index + 1),
                header => header,
            };
            let options: Vec<Value> = record["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|option| option.is_object())
                .filter_map(|option| {
                    let label = trimmed(&option["label"]);
                    if label.is_empty() {
                        return None;
                    }
                    let description = match trimmed(&option["description"]) {
                        description if description.is_empty() => label.clone(),
                        description => description,
                    };
                    let mut entry = json!({ "label": label, "description": description });
                    if let Some(preview) = option["preview"].as_str() {
                        entry["preview"] = json!(preview);
                    }
                    Some(entry)
                })
                .collect();
            Some(json!({
                "id": question,
                "header": header,
                "question": question,
                "options": options,
                "multiSelect": record["multiSelect"] == true,
            }))
        })
        .collect()
}

/// `claudeSdkUserInputAnswers`: each answer as the one string `AskUserQuestion` takes, several
/// choices joined with commas.
pub fn sdk_user_input_answers(answers: &Value) -> Value {
    let Some(answers) = answers.as_object() else {
        return json!({});
    };
    let text = |answer: &Value| match answer {
        Value::Array(values) => values
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Object(_) => "[object Object]".to_owned(),
    };
    Value::Object(
        answers
            .iter()
            .map(|(question, answer)| (question.clone(), json!(text(answer))))
            .collect(),
    )
}

/// `claudeProposedPlan`: the plan an `ExitPlanMode` call proposes, when it has one.
pub fn proposed_plan(input: &Value) -> Option<&str> {
    input["plan"]
        .as_str()
        .map(str::trim)
        .filter(|plan| !plan.is_empty())
}

/// `summarizeClaudeToolRequest`: what an approval asks about when the CLI gave no words for it.
pub fn summarize_tool_request(tool_name: &str, input: &Value) -> String {
    if let Some(text) = first_string_field(input, &["command", "cmd", "script"])
        .or_else(|| first_string_field(input, &["file_path", "path", "filename", "fileName"]))
    {
        return format!("{tool_name}: {}", utf16_prefix(text, 400));
    }
    let serialized = stringify(input);
    if serialized.encode_utf16().count() <= 400 {
        format!("{tool_name}: {serialized}")
    } else {
        format!("{tool_name}: {}...", utf16_prefix(&serialized, 397))
    }
}

/// The CLI's reason for asking, without the terminal escapes its own prompt renderer adds.
pub fn decision_reason(options: &Value) -> String {
    strip_vt_control_characters(options["decisionReason"].as_str().unwrap_or_default())
        .trim()
        .to_owned()
}

/// The answer to a Bash call Claude Code's removal safety check stopped under bypass, so the
/// user is not asked about what the check already refused. The SDK leaves out the CLI's
/// `dangerousRemoval` marker, so the check's warnings are matched.
pub fn removal_safety_denial(
    tool_name: &str,
    permission_mode: &str,
    options: &Value,
) -> Option<String> {
    if tool_name != "Bash"
        || permission_mode != "bypassPermissions"
        || options
            .get("matchedAskRule")
            .is_some_and(|rule| !rule.is_null())
    {
        return None;
    }
    let reason = decision_reason(options);
    let lower = reason.to_lowercase();
    let removal = lower
        .strip_prefix("dangerous rm")
        .map(|rest| rest.strip_prefix("dir").unwrap_or(rest))
        .is_some_and(|rest| !rest.starts_with(|ch: char| ch.is_alphanumeric() || ch == '_'));
    let dangerous_removal = lower.match_indices("dangerous removal").any(|(at, found)| {
        let before = lower[..at].chars().next_back();
        let after = lower[at + found.len()..].chars().next();
        let word = |ch: Option<char>| ch.is_some_and(|ch| ch.is_alphanumeric() || ch == '_');
        !word(before) && !word(after)
    });
    let unchecked = reason == "This shell -c script runs rm and could not be checked"
        || reason == "A permission rule denies a command in this shell -c script";
    (removal || dangerous_removal || unchecked).then(|| {
        format!(
            "Claude Code's removal safety check denied this command; the user did not reject it. The command did not run. Do not bypass the check by splitting the removal, putting it in a script, or using another tool or shell. If the warning below supplies a safe rewrite, use it and let the same check evaluate it. Otherwise continue the rest of the task without the removal and tell the user what you needed to delete and why. Warning: {reason}"
        )
    })
}

/// `claudeApprovalPresentation`: what an approval card shows besides its prompt: the CLI's
/// reason when it says more than the prompt, why full access still asks, and no standing grant
/// when the CLI offers none.
pub fn approval_presentation(
    permission_mode: &str,
    prompt: &str,
    options: &Value,
) -> Map<String, Value> {
    let mut presentation = Map::new();
    let reason = decision_reason(options);
    if !reason.is_empty() && reason != prompt {
        presentation.insert("reason".into(), json!(reason));
    }
    // Bypass allows everything it can, so an ask that still comes is one bypass refused. The
    // SDK leaves out why; only a matched ask rule tells the two causes apart.
    if permission_mode == "bypassPermissions" {
        let matched = options
            .get("matchedAskRule")
            .is_some_and(|rule| !rule.is_null());
        presentation.insert(
            "fullAccessOverride".into(),
            json!(if matched {
                "ask_rule"
            } else {
                "provider_check"
            }),
        );
    }
    if options["suppressAlwaysAllowRule"] == true {
        presentation.insert(
            "options".into(),
            json!([
                { "decision": "decline", "label": "Decline" },
                { "decision": "accept", "label": "Approve" },
            ]),
        );
    }
    presentation
}

/// What a person decided on an approval card.
pub struct Decision<'a> {
    pub decision: &'a str,
    pub feedback: Option<&'a str>,
}

/// `permissionResultFromDecision`: the `PermissionResult` a decision makes. A session grant
/// keeps the CLI's suggestions for the session; under an administrator's ceiling tern's mode
/// is the only one, so a suggestion to switch it is dropped.
pub fn permission_result(
    tool_name: &str,
    decision: &Decision<'_>,
    tool_input: &Value,
    tool_use_id: &Value,
    suggestions: Option<&Value>,
    managed_ceiling: bool,
) -> Value {
    if matches!(decision.decision, "accept" | "acceptForSession") {
        let for_session = decision.decision == "acceptForSession";
        let mut result = json!({
            "behavior": "allow",
            "updatedInput": tool_input,
            "toolUseID": tool_use_id,
            "decisionClassification": if for_session { "user_permanent" } else { "user_temporary" },
        });
        if for_session {
            let suggestions = suggestions.and_then(Value::as_array).map(|list| {
                list.iter()
                    .filter(|suggestion| !managed_ceiling || suggestion["type"] != "setMode")
                    .cloned()
                    .collect::<Vec<_>>()
            });
            result["updatedPermissions"] = session_permission_updates(tool_name, suggestions);
        }
        return result;
    }
    let feedback = decision
        .feedback
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let message = match feedback {
        Some(feedback) => format!("The user declined this tool call and said:\n{feedback}"),
        None if decision.decision == "cancel" => "User cancelled tool execution.".to_owned(),
        None => "User declined tool execution.".to_owned(),
    };
    let mut result = json!({
        "behavior": "deny",
        "message": message,
        "toolUseID": tool_use_id,
        "decisionClassification": "user_reject",
    });
    if decision.decision == "cancel" {
        result["interrupt"] = json!(true);
    }
    result
}

/// `toSessionPermissionUpdates`: the suggestions, kept for this session only, or a rule that
/// allows the tool for the session when the CLI suggested nothing.
fn session_permission_updates(tool_name: &str, suggestions: Option<Vec<Value>>) -> Value {
    let updates: Vec<Value> = suggestions
        .unwrap_or_default()
        .into_iter()
        .map(|mut suggestion| {
            if let Some(object) = suggestion.as_object_mut() {
                object.insert("destination".into(), json!("session"));
            }
            suggestion
        })
        .collect();
    if !updates.is_empty() {
        return Value::Array(updates);
    }
    json!([{
        "type": "addRules",
        "rules": [{ "toolName": tool_name }],
        "behavior": "allow",
        "destination": "session",
    }])
}

/// The choices an MCP server's request offers. Servers such as Computer Use ask on every call
/// and expect the client to remember a session grant, and the CLI drops a reply's
/// `_meta.persist`, so tern keeps the grant itself.
pub fn mcp_elicitation_options() -> Value {
    json!([
        { "decision": "cancel", "label": "Cancel" },
        { "decision": "decline", "label": "Decline" },
        { "decision": "acceptForSession", "label": "Always allow this session" },
        { "decision": "accept", "label": "Approve" },
    ])
}

/// `mcpElicitationPersistenceDecision`: whether a choice's words ask to remember the grant.
fn persistence(value: &str) -> Option<&'static str> {
    let lower = value.to_lowercase();
    if lower.contains("session") {
        Some("acceptForSession")
    } else if ["always", "permanent", "forever", "persistent"]
        .iter()
        .any(|word| lower.contains(word))
    {
        Some("acceptAlways")
    } else {
        None
    }
}

/// Whether a choice grants this one call: `once`, `accept`, `approve` or `allow`, optionally
/// followed by `once`, `once only` or `this time`.
fn grants_once(value: &str) -> bool {
    let lower = value.trim().to_lowercase();
    let Some(rest) = ["once", "accept", "approve", "allow"]
        .iter()
        .find_map(|word| lower.strip_prefix(word))
    else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let separator = |ch: char| ch == '_' || ch == '-' || ch.is_whitespace();
    let rest = rest.trim_start_matches(separator);
    if let Some(after) = rest.strip_prefix("once") {
        return after.is_empty() || after.trim_start_matches(separator) == "only";
    }
    rest.strip_prefix("this")
        .map(|after| after.trim_start_matches(separator))
        .is_some_and(|after| after == "time")
}

/// A form field, as `McpElicitationFormField` reads it: `None` when it is not one.
struct FormField<'a> {
    kind: Option<&'a str>,
    title: Option<&'a str>,
    description: Option<&'a str>,
    /// `(value, label)`, from `oneOf` or `enum` and `enumNames`.
    options: Vec<&'a str>,
}

fn nullable_text<'a>(field: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, ()> {
    match field.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(()),
    }
}

fn texts<'a>(field: &'a Map<String, Value>, key: &str) -> Result<Vec<&'a str>, ()> {
    match field.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| value.as_str().ok_or(()))
            .collect(),
        Some(_) => Err(()),
    }
}

fn form_field(field: &Value) -> Option<FormField<'_>> {
    let field = field.as_object()?;
    let kind = nullable_text(field, "type").ok()?;
    let title = nullable_text(field, "title").ok()?;
    let description = nullable_text(field, "description").ok()?;
    let values = texts(field, "enum").ok()?;
    texts(field, "enumNames").ok()?;
    let one_of = match field.get("oneOf") {
        None | Some(Value::Null) => None,
        Some(Value::Array(options)) => Some(
            options
                .iter()
                .map(|option| {
                    let option = option.as_object()?;
                    nullable_text(option, "title").ok()?;
                    option.get("const")?.as_str()
                })
                .collect::<Option<Vec<_>>>()?,
        ),
        Some(_) => return None,
    };
    Some(FormField {
        kind,
        title,
        description,
        options: one_of.unwrap_or(values),
    })
}

/// `claudeMcpElicitationAcceptance`: what accepting an MCP server's form answers, or `None` when
/// the approval card cannot answer it (a link to open, or a form that needs more than consent).
/// The card collects consent only, so a field's default never grants what the person did not
/// see.
pub fn mcp_elicitation_acceptance(request: &Value) -> Option<Value> {
    if request["mode"] == "url" {
        return None;
    }
    let schema = request.get("requestedSchema")?.as_object()?;
    let properties = match schema.get("properties") {
        None => Map::new(),
        Some(Value::Object(properties)) => properties.clone(),
        Some(_) => return None,
    };
    let required = texts(schema, "required").ok()?;
    let mut content = Map::new();
    for (key, field) in &properties {
        let field = form_field(field)?;
        if let Some(choice) = field
            .options
            .iter()
            .find(|value| grants_once(value) && persistence(value).is_none())
        {
            content.insert(key.clone(), json!(choice));
        } else if field.kind == Some("boolean")
            && (persistence(key).is_some()
                || key.to_lowercase() == "persist"
                || persistence(field.title.unwrap_or_default()).is_some()
                || persistence(field.description.unwrap_or_default()).is_some())
        {
            content.insert(key.clone(), json!(false));
        }
    }
    if required.iter().any(|key| !content.contains_key(*key)) {
        return None;
    }
    Some(json!({ "action": "accept", "content": content }))
}

/// Claude Code's resume dialog answers, which tern's client matches too.
pub const RESUME_COMPACTION_NEVER_ANSWER: &str = "Don't ask again";
pub const RESUME_COMPACTION_COMPACT_ANSWER: &str = "Compact and continue";

/// `formatClaudeResumeCompactionQuestion`.
pub fn resume_compaction_question(age_minutes: u64, estimated_tokens: u64) -> String {
    let age = if age_minutes >= 60 {
        format!("{}h {}m", age_minutes / 60, age_minutes % 60)
    } else {
        format!("{age_minutes}m")
    };
    format!(
        "This session is {age} old and uses {} tokens. Compact it before continuing?",
        grouped(estimated_tokens)
    )
}

/// A count with commas between thousands, as `toLocaleString("en-US")` writes it.
fn grouped(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The questions of the resume dialog.
pub fn resume_compaction_input(question: &str) -> Value {
    json!({
        "questions": [{
            "header": "Resume session",
            "question": question,
            "options": [
                {
                    "label": RESUME_COMPACTION_COMPACT_ANSWER,
                    "description": "Resume with a summary and use fewer tokens.",
                },
                {
                    "label": "Keep full history",
                    "description": "Resume without changing the conversation.",
                },
                {
                    "label": RESUME_COMPACTION_NEVER_ANSWER,
                    "description": "Keep full history and skip future resume prompts.",
                },
            ],
            "multiSelect": false,
        }],
    })
}

/// A whole number of minutes or tokens the dialog reports, or 0.
pub fn dialog_count(value: &Value) -> u64 {
    value
        .as_f64()
        .filter(|number| number.is_finite())
        .map_or(0, |number| number.max(0.0).floor() as u64)
}

#[cfg(test)]
mod tests;
