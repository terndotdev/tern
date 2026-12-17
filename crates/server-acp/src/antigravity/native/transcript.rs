//! A child conversation's `transcript.jsonl`: one JSON step a line, and the child work view's
//! steps (`transcriptSteps`). Lengths and cuts count UTF-16 code units, as upstream's do.

use serde::Serialize;
use serde_json::{Map, Value};
use tern_server_acp_core::model::js::{js_prefix, js_trim, utf16_len};
use tern_server_provider::js::safe_integer;

use crate::antigravity::swarm::js_spread;

pub(crate) const STEP_TEXT_CAP: usize = 4_000;
const TOOL_INPUT_CAP: usize = 1_000;
/// A tool call a planner step made.
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptToolCall {
    pub name: String,
    pub args: Option<Value>,
}

/// One line of a transcript (`TranscriptLine`).
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptStep {
    pub step_index: u64,
    pub step_type: String,
    pub status: Option<String>,
    pub created_at: Option<String>,
    pub thinking: Option<String>,
    pub content: Option<String>,
    pub error: Option<String>,
    pub model: Option<String>,
    pub tool_calls: Option<Vec<TranscriptToolCall>>,
}

/// An optional string field: `Ok(None)` when absent, an error when it is not a string.
fn optional_string(object: &Map<String, Value>, key: &str) -> Result<Option<String>, ()> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(()),
    }
}

fn decode_tool_call(value: &Value) -> Option<TranscriptToolCall> {
    let object = value.as_object()?;
    Some(TranscriptToolCall {
        name: object.get("name")?.as_str()?.to_owned(),
        args: object.get("args").cloned(),
    })
}

/// `decodeTranscriptLine`: a line as a step; `None` for a line that is not one.
///
/// `serde_json` refuses an escaped lone surrogate that `JSON.parse` would take, so such a line
/// is left out here.
pub fn decode_transcript_line(line: &str) -> Option<TranscriptStep> {
    let value: Value = serde_json::from_str(line).ok()?;
    let object = value.as_object()?;
    let step_index = safe_integer(object.get("step_index")?).filter(|index| *index >= 0)? as u64;
    let step_type = object.get("type")?.as_str()?.to_owned();
    optional_string(object, "source").ok()?;
    let tool_calls = match object.get("tool_calls") {
        None => None,
        Some(Value::Array(calls)) => Some(
            calls
                .iter()
                .map(decode_tool_call)
                .collect::<Option<Vec<_>>>()?,
        ),
        Some(_) => return None,
    };
    Some(TranscriptStep {
        step_index,
        step_type,
        status: optional_string(object, "status").ok()?,
        created_at: optional_string(object, "created_at").ok()?,
        thinking: optional_string(object, "thinking").ok()?,
        content: optional_string(object, "content").ok()?,
        error: optional_string(object, "error").ok()?,
        model: optional_string(object, "model").ok()?,
        tool_calls,
    })
}

/// The steps of every line that decodes.
pub(crate) fn decode_steps(contents: &str) -> Vec<TranscriptStep> {
    contents
        .split('\n')
        .filter_map(decode_transcript_line)
        .collect()
}

/// `toolArguments`: the runtime records each tool argument value as JSON text, so a string that
/// parses as JSON is replaced by its value.
pub(crate) fn tool_arguments(args: Option<&Value>) -> Value {
    match args {
        Some(value @ (Value::Object(_) | Value::Array(_))) => Value::Object(
            js_spread(Some(value))
                .into_iter()
                .map(|(key, value)| {
                    let value = match &value {
                        Value::String(text) => serde_json::from_str(text).unwrap_or(value),
                        _ => value,
                    };
                    (key, value)
                })
                .collect(),
        ),
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(other) => other.clone(),
    }
}

/// `capText`: the text's head, with `…` when it was cut.
pub(crate) fn cap_text(value: &str, limit: usize) -> String {
    if utf16_len(value) <= limit {
        value.to_owned()
    } else {
        format!("{}…", js_prefix(value, limit))
    }
}

/// A tool call in the child work view: its name and its input as JSON text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeChildToolCall {
    pub name: String,
    pub input: String,
}

/// `OrchestrationV2NativeChildStep`: one step of a child's work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeChildStep {
    pub index: u64,
    #[serde(rename = "type")]
    pub step_type: String,
    pub status: Option<String>,
    pub text: Option<String>,
    pub tool_calls: Vec<NativeChildToolCall>,
}

/// `transcriptSteps`: a transcript as the child work view's steps, without the runtime's opening
/// envelope around the launch prompt the view already shows.
pub fn transcript_steps(contents: &str, prompt: &str) -> Vec<NativeChildStep> {
    let launch_prompt = js_trim(prompt);
    decode_steps(contents)
        .into_iter()
        .filter(|step| {
            !(step.step_index == 0
                && step.step_type == "SYSTEM_MESSAGE"
                && !launch_prompt.is_empty()
                && step
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains(launch_prompt)))
        })
        .map(|step| NativeChildStep {
            index: step.step_index,
            text: (step.content.is_some() || step.error.is_some()).then(|| {
                cap_text(
                    step.content
                        .as_deref()
                        .or(step.error.as_deref())
                        .unwrap_or_default(),
                    STEP_TEXT_CAP,
                )
            }),
            tool_calls: step
                .tool_calls
                .unwrap_or_default()
                .into_iter()
                .map(|call| NativeChildToolCall {
                    input: cap_text(
                        &tool_arguments(call.args.as_ref()).to_string(),
                        TOOL_INPUT_CAP,
                    ),
                    name: call.name,
                })
                .collect(),
            step_type: step.step_type,
            status: step.status,
        })
        .collect()
}
