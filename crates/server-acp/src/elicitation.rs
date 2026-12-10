//! An ACP form elicitation as questions the user answers, and their answers as the form's
//! content, ported from `packages/provider-acp/src/server/elicitationForm.ts`.
//!
//! A form that cannot be asked is declined. Answers are typed as the schema declares them and
//! their selection counts checked; other constraints are left to the agent. Questions serialize
//! as `OrchestrationV2UserInputQuestion` encodes, in its schema's key order.

mod field;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tern_server_provider::tool_activity::js_key_order;
use tern_server_wire::schema::js_trim;

use field::{Field, parse_field, text, typed_answer};

/// An answer option (`OrchestrationV2UserInputQuestion["options"][number]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserInputOption {
    pub label: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// `OrchestrationV2UserInputQuestion`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserInputQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<UserInputOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multi_select: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_custom_answer: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_answer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
}

/// `ElicitationForm`: a parsed form's questions, and the content its answers make.
#[derive(Debug, Clone)]
pub struct ElicitationForm {
    pub questions: Vec<UserInputQuestion>,
    fields: Vec<(String, Field)>,
    required: HashSet<String>,
    companions: HashMap<String, String>,
    folded: HashSet<String>,
    allow_other: bool,
}

/// `ElicitationQuestionForm`: a form as the user answers it, and the elicitation response
/// (`CreateElicitationResponse`) their answers make.
pub struct ElicitationQuestionForm {
    pub questions: Vec<UserInputQuestion>,
    pub respond: Respond,
}

/// What answers a form's questions: the elicitation response for the user's answers.
pub type Respond = Box<dyn Fn(&Map<String, Value>) -> Value + Send + Sync>;

/// `requiredIds`.
fn required_ids(schema: Option<&Map<String, Value>>) -> HashSet<String> {
    schema
        .and_then(|schema| schema.get("required"))
        .and_then(Value::as_array)
        .map(|required| {
            required
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The schema's properties, in the order JavaScript gives an object's keys.
fn properties(schema: Option<&Map<String, Value>>) -> Map<String, Value> {
    schema
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object)
        .map(|properties| js_key_order(properties.clone()))
        .unwrap_or_default()
}

/// `withOptionalChoices`: applies the schema's `required` list to a form mapped outside
/// [`parse_elicitation_form`]. A single choice the schema leaves optional can be skipped, and one
/// it requires must be answered.
pub fn with_optional_choices(
    form: ElicitationQuestionForm,
    requested_schema: Option<&Value>,
) -> ElicitationQuestionForm {
    let schema = requested_schema.and_then(Value::as_object);
    let properties = properties(schema);
    let required = required_ids(schema);
    let required_questions: Vec<String> = form
        .questions
        .iter()
        .filter(|question| required.contains(&question.id))
        .map(|question| question.id.clone())
        .collect();
    let questions = form
        .questions
        .into_iter()
        .map(|mut question| {
            if question.required.is_none()
                && question.multi_select != Some(true)
                && !question.options.is_empty()
                && properties.contains_key(&question.id)
                && !required.contains(&question.id)
            {
                question.required = Some(false);
            }
            question
        })
        .collect();
    let respond = form.respond;
    ElicitationQuestionForm {
        questions,
        respond: Box::new(move |answers| {
            if required_questions
                .iter()
                .any(|id| !answers.contains_key(id))
            {
                json!({ "action": "cancel" })
            } else {
                respond(answers)
            }
        }),
    }
}

/// `parseElicitationForm`: the questions a form's schema asks, or `None` when it cannot be asked.
/// `allow_other` lets single choices take typed text, sent as the field's value.
pub fn parse_elicitation_form(
    requested_schema: Option<&Value>,
    message: &str,
    allow_other: bool,
) -> Option<ElicitationForm> {
    let schema = requested_schema.and_then(Value::as_object);
    let required = required_ids(schema);
    let mut fields: Vec<(String, Field)> = Vec::new();
    let mut parsed_fields = Vec::new();
    for (id, value) in &properties(schema) {
        let property = value.as_object()?;
        let (field, options) = parse_field(property)?;
        // Question ids must survive the contract's trim to round-trip answers.
        if id.is_empty() || js_trim(id) != id {
            return None;
        }
        fields.push((id.clone(), field));
        parsed_fields.push((id.clone(), property.clone(), options));
    }
    let kind_of = |id: &str| {
        fields
            .iter()
            .find(|(field_id, _)| field_id == id)
            .map(|(_, field)| field)
    };

    // An optional `<id>__other` or `<id>_other` text field is the free-text answer to optional
    // single choice `<id>`: ask them as one question and send custom text to the companion.
    // Multi-select keeps both fields, since it can answer with options and text.
    let mut companions = HashMap::new();
    for (id, field) in &fields {
        if !matches!(field, Field::Choice { .. }) || required.contains(id) {
            continue;
        }
        let companion = [format!("{id}__other"), format!("{id}_other")]
            .into_iter()
            .find(|candidate| {
                matches!(kind_of(candidate), Some(Field::Text)) && !required.contains(candidate)
            });
        if let Some(companion) = companion {
            companions.insert(id.clone(), companion);
        }
    }
    let folded: HashSet<String> = companions.values().cloned().collect();

    let mut questions = Vec::new();
    for (id, property, options) in parsed_fields {
        if folded.contains(&id) {
            continue;
        }
        let field = kind_of(&id);
        let is_multi = matches!(field, Some(Field::MultiChoice { .. }));
        let free_text = matches!(field, Some(Field::Text | Field::Number { .. }))
            || companions.contains_key(&id)
            || (allow_other && matches!(field, Some(Field::Choice { .. })));
        let required_here = required.contains(&id);
        let required_flag = match field {
            // An empty selection answers "none" unless the schema demands a choice.
            Some(Field::MultiChoice { min_items, .. }) => {
                (*min_items > 0.0 && required_here).then_some(true)
            }
            _ => (!required_here).then_some(false),
        };
        questions.push(UserInputQuestion {
            header: text(property.get("title")).map_or_else(
                || format!("Question {}", questions.len() + 1),
                str::to_owned,
            ),
            question: text(property.get("description"))
                .unwrap_or(message)
                .to_owned(),
            id,
            options,
            multi_select: is_multi.then_some(true),
            allow_custom_answer: (!free_text).then_some(false),
            initial_answer: None,
            required: required_flag,
        });
    }
    Some(ElicitationForm {
        questions,
        fields,
        required,
        companions,
        folded,
        allow_other,
    })
}

impl ElicitationForm {
    /// `content`: the answers typed as the schema declares them. Unknown keys and options are
    /// dropped, as is an answer that does not fit its field. `None` when a required field is left
    /// without a valid answer.
    pub fn content(&self, answers: &Map<String, Value>) -> Option<Map<String, Value>> {
        let mut content = Map::new();
        for (id, field) in &self.fields {
            if self.folded.contains(id) {
                continue;
            }
            let answer = answers.get(id);
            let typed = answer.and_then(|answer| typed_answer(field, answer));
            let text_answer = answer.and_then(Value::as_str);
            if let Some(typed) = typed {
                content.insert(id.clone(), typed);
            } else if self.allow_other
                && matches!(field, Field::Choice { .. })
                && text_answer.is_some_and(|text| !js_trim(text).is_empty())
            {
                content.insert(id.clone(), answer.cloned().unwrap_or_default());
            } else if let (Some(companion), Some(text)) = (self.companions.get(id), text_answer) {
                content.insert(companion.clone(), Value::String(text.to_owned()));
            } else if self.required.contains(id) {
                return None;
            }
        }
        Some(js_key_order(content))
    }
}
