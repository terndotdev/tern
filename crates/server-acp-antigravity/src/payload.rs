//! Antigravity's tool payloads bounded to what a card keeps (`sanitizeAntigravityToolPayload`), and
//! a bounded content entry read back as ACP `ToolCallContent`.

use serde_json::{Map, Value};
use tern_server_acp_core::model::js::utf16_len;
use tern_server_provider::tool_output::{
    MAX_TOOL_OUTPUT_IMAGE_BASE64_LENGTH, MAX_TOOL_OUTPUT_IMAGES,
};

use super::text::{
    TOOL_TEXT_LIMIT, bound_antigravity_tool_text, bound_command_line, bound_command_text,
};

/// `ToolPayloadBudget`: what a payload may still keep. Counts go below zero, as upstream's do.
pub(crate) struct Budget {
    pub nodes: i64,
    pub text: i64,
    pub images: usize,
    pub exhausted_text: bool,
}

impl Budget {
    /// The budget of one tool payload.
    pub(crate) fn payload() -> Self {
        Self {
            nodes: 512,
            text: 64_000,
            images: MAX_TOOL_OUTPUT_IMAGES,
            exhausted_text: false,
        }
    }

    /// The budget every content entry of one update shares.
    pub(crate) fn content() -> Self {
        Self {
            nodes: 512,
            text: 32_000,
            images: MAX_TOOL_OUTPUT_IMAGES,
            exhausted_text: false,
        }
    }
}

const COMMAND_LINE_FIELDS: [&str; 4] = ["CommandLine", "command_line", "commandLine", "command"];
const COMMAND_TEXT_FIELDS: [&str; 5] = [
    "aggregatedOutput",
    "combinedOutput",
    "combined_output",
    "output",
    "text",
];

/// `isKeptImageData`: base64 image bytes small enough to keep.
fn is_kept_image_data(value: &Value) -> bool {
    let Some(data) = value.as_str() else {
        return false;
    };
    // Base64 is ASCII, so bytes count as UTF-16 units do; anything else fails the pattern.
    let body = data.trim_end_matches('=');
    !data.is_empty()
        && data.len() <= MAX_TOOL_OUTPUT_IMAGE_BASE64_LENGTH
        && data.len() % 4 == 0
        && data.len() - body.len() <= 2
        && !body.is_empty()
        && body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
}

/// The array index a key names, as JavaScript orders an object's keys.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index != u32::MAX)
}

/// An object's entries in the order `Object.entries` gives them: array indices first, ascending.
fn js_entries(object: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut entries: Vec<(&String, &Value)> = object.iter().collect();
    if entries.iter().any(|(key, _)| array_index(key).is_some()) {
        entries.sort_by_key(|(key, _)| array_index(key).map_or((1, 0), |index| (0, index)));
    }
    entries
}

/// JavaScript's `===` between a value and a field of its object. Two JSON objects or arrays are
/// never the same object.
fn js_strict_equal(value: &Value, other: Option<&Value>) -> bool {
    match (value, other) {
        (_, None) | (Value::Object(_) | Value::Array(_), _) => false,
        (Value::Number(left), Some(Value::Number(right))) => left.as_f64() == right.as_f64(),
        (left, Some(right)) => left == right,
    }
}

/// `sanitizeToolValue`: the value bounded to the budget. `None` drops it, as upstream's
/// `undefined` does.
pub(crate) fn sanitize_tool_value(
    value: &Value,
    budget: &mut Budget,
    depth: usize,
    field: Option<&str>,
) -> Option<Value> {
    if depth > 12 {
        return None;
    }
    budget.nodes -= 1;
    if budget.nodes < 0 {
        return None;
    }
    match value {
        Value::String(text) => {
            let data_image = text
                .get(..11)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:image/"));
            if data_image {
                return None;
            }
            if budget.text <= 0 {
                budget.exhausted_text |= !text.is_empty();
                return None;
            }
            let limit = TOOL_TEXT_LIMIT.min(usize::try_from(budget.text).unwrap_or(0));
            budget.exhausted_text |= limit < TOOL_TEXT_LIMIT && utf16_len(text) > limit;
            let text = match field {
                Some(field) if COMMAND_LINE_FIELDS.contains(&field) => {
                    bound_command_line(text, limit)
                }
                Some(field) if COMMAND_TEXT_FIELDS.contains(&field) => {
                    bound_command_text(text, limit)
                }
                _ => bound_antigravity_tool_text(text, limit),
            };
            budget.text -= utf16_len(&text) as i64;
            Some(Value::String(text))
        }
        Value::Array(entries) => {
            let mut result = Vec::new();
            for entry in entries {
                if budget.nodes <= 0 {
                    break;
                }
                if let Some(sanitized) = sanitize_tool_value(entry, budget, depth + 1, None) {
                    result.push(sanitized);
                }
            }
            Some(Value::Array(result))
        }
        Value::Object(object) => {
            let image = object.get("type").and_then(Value::as_str) == Some("image");
            let image_mime = object
                .get("mimeType")
                .and_then(Value::as_str)
                .is_some_and(|mime| mime.starts_with("image/"));
            let mut result = Map::new();
            for (key, entry) in js_entries(object) {
                if budget.nodes <= 0 {
                    break;
                }
                // Screenshot tools return their result as image bytes; keep them outside the
                // text budget.
                if image && key == "data" && budget.images > 0 && is_kept_image_data(entry) {
                    budget.images -= 1;
                    result.insert(key.clone(), entry.clone());
                    continue;
                }
                let formatted_copy = (key == "formatted_output" || key == "formattedOutput")
                    && (js_strict_equal(entry, object.get("combinedOutput"))
                        || js_strict_equal(entry, object.get("combined_output")));
                if (image && (key == "data" || key == "blob"))
                    || (key == "blob" && image_mime)
                    || formatted_copy
                {
                    continue;
                }
                if let Some(sanitized) = sanitize_tool_value(entry, budget, depth + 1, Some(key)) {
                    result.insert(key.clone(), sanitized);
                }
            }
            Some(Value::Object(result))
        }
        other => Some(other.clone()),
    }
}

/// `sanitizeAntigravityToolPayload`: bounds nested tool data and drops image blobs and data URLs.
/// `None` when the payload itself is dropped.
pub fn sanitize_antigravity_tool_payload(payload: &Value) -> Option<Value> {
    sanitize_tool_value(payload, &mut Budget::payload(), 0, None)
}

/// How a field of a decoded struct is checked.
#[derive(Clone, Copy)]
enum Field {
    String,
    /// `string | null`.
    NullableString,
    /// `int | null`.
    NullableInt,
    /// `number | null`; JSON numbers are finite.
    NullableNumber,
    /// `Role[] | null`.
    NullableRoles,
    /// `_meta`: a JSON record, or null.
    Meta,
    /// `Annotations | null`.
    Annotations,
    /// `EmbeddedResourceResource`.
    Resource,
    ContentBlock,
}

/// A struct field: its name, whether it may be absent, and its type.
type FieldSpec = (&'static str, bool, Field);

fn is_safe_int(value: &Value) -> bool {
    value
        .as_f64()
        .is_some_and(|number| number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0)
}

const ANNOTATIONS: &[FieldSpec] = &[
    ("audience", true, Field::NullableRoles),
    ("lastModified", true, Field::NullableString),
    ("priority", true, Field::NullableNumber),
    ("_meta", true, Field::Meta),
];
const TEXT_RESOURCE: &[FieldSpec] = &[
    ("mimeType", true, Field::NullableString),
    ("text", false, Field::String),
    ("uri", false, Field::String),
    ("_meta", true, Field::Meta),
];
const BLOB_RESOURCE: &[FieldSpec] = &[
    ("blob", false, Field::String),
    ("mimeType", true, Field::NullableString),
    ("uri", false, Field::String),
    ("_meta", true, Field::Meta),
];

/// One field decoded, or `None` when it does not fit.
fn decode_field(value: &Value, field: Field) -> Option<Value> {
    let fits = match field {
        Field::String => value.is_string(),
        Field::NullableString => value.is_string() || value.is_null(),
        Field::NullableInt => value.is_null() || is_safe_int(value),
        Field::NullableNumber => value.is_null() || value.is_number(),
        Field::NullableRoles => {
            value.is_null()
                || value.as_array().is_some_and(|roles| {
                    roles
                        .iter()
                        .all(|role| matches!(role.as_str(), Some("assistant" | "user")))
                })
        }
        Field::Meta => value.is_object() || value.is_null(),
        Field::Annotations if value.is_null() => true,
        Field::Annotations => return decode_struct(value, ANNOTATIONS),
        Field::Resource => {
            return decode_struct(value, TEXT_RESOURCE)
                .or_else(|| decode_struct(value, BLOB_RESOURCE));
        }
        Field::ContentBlock => return decode_content_block(value),
    };
    fits.then(|| value.clone())
}

/// A struct decoded as Effect Schema does by default: its fields in the schema's order, keys it
/// does not declare dropped.
fn decode_struct(value: &Value, fields: &[FieldSpec]) -> Option<Value> {
    let object = value.as_object()?;
    let mut result = Map::new();
    for (name, optional, field) in fields {
        match object.get(*name) {
            None if *optional => {}
            None => return None,
            Some(entry) => {
                result.insert((*name).to_owned(), decode_field(entry, *field)?);
            }
        }
    }
    Some(Value::Object(result))
}

/// `ContentBlock`'s decoding.
fn decode_content_block(value: &Value) -> Option<Value> {
    let fields: &[FieldSpec] = match value.get("type")?.as_str()? {
        "text" => &[
            ("type", false, Field::String),
            ("annotations", true, Field::Annotations),
            ("text", false, Field::String),
            ("_meta", true, Field::Meta),
        ],
        "image" => &[
            ("type", false, Field::String),
            ("annotations", true, Field::Annotations),
            ("data", false, Field::String),
            ("mimeType", false, Field::String),
            ("uri", true, Field::NullableString),
            ("_meta", true, Field::Meta),
        ],
        "audio" => &[
            ("type", false, Field::String),
            ("annotations", true, Field::Annotations),
            ("data", false, Field::String),
            ("mimeType", false, Field::String),
            ("_meta", true, Field::Meta),
        ],
        "resource_link" => &[
            ("type", false, Field::String),
            ("annotations", true, Field::Annotations),
            ("description", true, Field::NullableString),
            ("mimeType", true, Field::NullableString),
            ("name", false, Field::String),
            ("size", true, Field::NullableInt),
            ("title", true, Field::NullableString),
            ("uri", false, Field::String),
            ("_meta", true, Field::Meta),
        ],
        "resource" => &[
            ("type", false, Field::String),
            ("annotations", true, Field::Annotations),
            ("resource", false, Field::Resource),
            ("_meta", true, Field::Meta),
        ],
        _ => return None,
    };
    decode_struct(value, fields)
}

/// `decodeToolCallContent` (`schema-v1`'s `ToolCallContent`): the entry as ACP defines it, keys
/// it does not declare dropped; `None` when it is not one.
pub(crate) fn decode_tool_call_content(value: &Value) -> Option<Value> {
    let fields: &[FieldSpec] = match value.get("type")?.as_str()? {
        "content" => &[
            ("type", false, Field::String),
            ("content", false, Field::ContentBlock),
            ("_meta", true, Field::Meta),
        ],
        "diff" => &[
            ("type", false, Field::String),
            ("path", false, Field::String),
            ("oldText", true, Field::NullableString),
            ("newText", false, Field::String),
            ("_meta", true, Field::Meta),
        ],
        "terminal" => &[
            ("type", false, Field::String),
            ("terminalId", false, Field::String),
            ("_meta", true, Field::Meta),
        ],
        _ => return None,
    };
    decode_struct(value, fields)
}
