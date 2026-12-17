//! A form field: the options it offers and how its answer is typed (`parseField`,
//! `typedAnswer`).

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Number, Value, json};
use tern_server_wire::schema::js_trim;

use super::UserInputOption;

/// How a field's answer is typed.
#[derive(Debug, Clone)]
pub(super) enum Field {
    Text,
    Number {
        integer: bool,
    },
    Boolean,
    Choice {
        values: HashSet<String>,
    },
    MultiChoice {
        values: HashSet<String>,
        min_items: f64,
        max_items: f64,
    },
}

/// `text`: a trimmed string with something in it.
pub(super) fn text(value: Option<&Value>) -> Option<&str> {
    let trimmed = js_trim(value?.as_str()?);
    (!trimmed.is_empty()).then_some(trimmed)
}

/// `choiceOptions`: all of `entries` as options, or `None` when any entry cannot be one.
fn choice_options(
    entries: Option<&Value>,
    to_option: fn(&Value) -> Option<UserInputOption>,
) -> Option<Vec<UserInputOption>> {
    let entries = entries?.as_array().filter(|entries| !entries.is_empty())?;
    entries.iter().map(to_option).collect()
}

/// A string as `JSON.stringify` writes it.
fn quoted(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// `enumOptions`: plain values, labelled by their trimmed text when that is distinct, else
/// quoted.
fn enum_options(entries: Option<&Value>) -> Option<Vec<UserInputOption>> {
    let entries = entries?.as_array().filter(|entries| !entries.is_empty())?;
    let values: Vec<&str> = entries.iter().map(Value::as_str).collect::<Option<_>>()?;
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for value in &values {
        *counts.entry(js_trim(value)).or_default() += 1;
    }
    let option = |value: &str, label: String| UserInputOption {
        description: label.clone(),
        label,
        value: Some(value.to_owned()),
        preview: None,
    };
    let options: Vec<UserInputOption> = values
        .iter()
        .map(|value| {
            let plain = js_trim(value);
            let label = if !plain.is_empty() && counts[plain] == 1 {
                plain.to_owned()
            } else {
                quoted(value)
            };
            option(value, label)
        })
        .collect();
    let labels: HashSet<&str> = options.iter().map(|option| option.label.as_str()).collect();
    if labels.len() == options.len() {
        return Some(options);
    }
    // A quoted fallback can collide with a literal label; quote every value in that case.
    Some(
        values
            .iter()
            .map(|value| option(value, quoted(value)))
            .collect(),
    )
}

/// `titledOption`: an entry (`oneOf` on strings, `anyOf` on array items) whose title names its
/// `const`.
fn titled_option(entry: &Value) -> Option<UserInputOption> {
    let option = entry.as_object()?;
    let label = text(option.get("title")).or_else(|| text(option.get("const")))?;
    let value = option.get("const")?.as_str()?;
    Some(UserInputOption {
        label: label.to_owned(),
        description: text(option.get("description")).unwrap_or(label).to_owned(),
        value: Some(value.to_owned()),
        preview: None,
    })
}

/// `optionValue`.
fn option_value(option: &UserInputOption) -> String {
    option.value.clone().unwrap_or_else(|| option.label.clone())
}

/// A present value that is not `null` (`value ?? undefined`).
fn given(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

/// `parseField`.
pub(super) fn parse_field(property: &Map<String, Value>) -> Option<(Field, Vec<UserInputOption>)> {
    match property.get("type").and_then(Value::as_str) {
        Some("string") => {
            // ACP treats a null `enum` or `oneOf` like an omitted one.
            if given(property.get("enum"))
                .or(given(property.get("oneOf")))
                .is_none()
            {
                return Some((Field::Text, Vec::new()));
            }
            let options = if property.get("oneOf").is_some_and(Value::is_array) {
                choice_options(property.get("oneOf"), titled_option)
            } else {
                enum_options(property.get("enum"))
            }?;
            let values = options.iter().map(option_value).collect();
            Some((Field::Choice { values }, options))
        }
        Some("array") => {
            // String items list plain values in `enum`; titled items list `{ const, title }` in
            // `anyOf`.
            let items = property.get("items").and_then(Value::as_object)?;
            let options = match items.get("type") {
                Some(Value::String(kind)) if kind == "string" => enum_options(items.get("enum")),
                None => choice_options(items.get("anyOf"), titled_option),
                Some(_) => None,
            }?;
            // The schema decode already limits counts to non-negative integers.
            let values: HashSet<String> = options.iter().map(option_value).collect();
            let count = |key: &str, default: f64| {
                property.get(key).and_then(Value::as_f64).unwrap_or(default)
            };
            let min_items = count("minItems", 0.0);
            let max_items = count("maxItems", f64::INFINITY);
            // Empty-only questions carry no choice worth asking.
            if max_items == 0.0 || min_items > max_items || min_items > values.len() as f64 {
                return None;
            }
            Some((
                Field::MultiChoice {
                    values,
                    min_items,
                    max_items,
                },
                options,
            ))
        }
        Some("boolean") => {
            let option = |label: &str, description: &str| UserInputOption {
                label: label.to_owned(),
                description: description.to_owned(),
                value: Some(label.to_owned()),
                preview: None,
            };
            Some((
                Field::Boolean,
                vec![option("true", "Yes"), option("false", "No")],
            ))
        }
        Some(kind @ ("number" | "integer")) => Some((
            Field::Number {
                integer: kind == "integer",
            },
            Vec::new(),
        )),
        _ => None,
    }
}

/// `Number(text)` for a trimmed, nonempty string; NaN when it is not a number.
fn js_number(text: &str) -> f64 {
    let radix = |digits: &str, radix: u32| {
        if digits.is_empty() {
            return f64::NAN;
        }
        digits
            .chars()
            .try_fold(0.0, |total: f64, c| {
                c.to_digit(radix)
                    .map(|digit| total * f64::from(radix) + f64::from(digit))
            })
            .unwrap_or(f64::NAN)
    };
    let lower = text.get(..2).map(str::to_ascii_lowercase);
    match lower.as_deref() {
        Some("0x") => radix(&text[2..], 16),
        Some("0o") => radix(&text[2..], 8),
        Some("0b") => radix(&text[2..], 2),
        _ => {
            let decimal = text.trim_start_matches(['+', '-']);
            // Rust also reads `inf` and `nan`; JavaScript reads `Infinity` only, and neither is
            // a finite answer.
            if decimal.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
                text.parse().unwrap_or(f64::NAN)
            } else {
                f64::NAN
            }
        }
    }
}

/// A number as `JSON.stringify` writes it: integers without a fraction.
fn js_number_value(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 1e21 {
        if let Ok(integer) = i64::try_from(number as i128) {
            return Value::from(integer);
        }
        if number > 0.0 && number <= u64::MAX as f64 {
            return Value::from(number as u64);
        }
    }
    Number::from_f64(number).map_or(Value::Null, Value::Number)
}

/// `typedAnswer`: an answer as its field's type, or `None` when it does not fit.
pub(super) fn typed_answer(field: &Field, answer: &Value) -> Option<Value> {
    match field {
        Field::Text => answer.is_string().then(|| answer.clone()),
        Field::Boolean => match answer {
            Value::Bool(_) => Some(answer.clone()),
            Value::String(text) if text == "true" => Some(Value::Bool(true)),
            Value::String(text) if text == "false" => Some(Value::Bool(false)),
            _ => None,
        },
        Field::Number { integer } => {
            let parsed = match answer {
                Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
                Value::String(text) if !js_trim(text).is_empty() => js_number(js_trim(text)),
                _ => f64::NAN,
            };
            if !parsed.is_finite() || (*integer && parsed.fract() != 0.0) {
                return None;
            }
            Some(js_number_value(parsed))
        }
        Field::Choice { values } => answer
            .as_str()
            .filter(|answer| values.contains(*answer))
            .map(|_| answer.clone()),
        Field::MultiChoice {
            values,
            min_items,
            max_items,
        } => {
            let entries = answer.as_array()?;
            let mut selected: Vec<&str> = Vec::new();
            for entry in entries.iter().filter_map(Value::as_str) {
                if values.contains(entry) && !selected.contains(&entry) {
                    selected.push(entry);
                }
            }
            // `[]` is an explicit empty selection, but a selection of only unknown options is
            // not one.
            if selected.is_empty() && !entries.is_empty() {
                return None;
            }
            let count = selected.len() as f64;
            (count >= *min_items && count <= *max_items).then(|| json!(selected))
        }
    }
}
