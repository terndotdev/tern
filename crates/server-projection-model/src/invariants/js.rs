//! The JavaScript semantics' invariants: `JSON.stringify` leaves out a key set to `undefined`
//! and writes it as `null` in an array, its byte counts are its text's, the wire carries
//! `undefined` as `null`, and a reorder puts the named keys first.

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::js::{
    is_undefined, json_bytes, object_bytes, or_undefined, parse_object, reorder, stringify,
    to_wire, undefined,
};

const KEYS: &[&str] = &["a", "b", "é", "\"k\"", "z", "id"];

/// A JSON value a few levels deep, with `undefined` among its scalars.
fn value(draw: &mut Draw, depth: usize) -> Value {
    match draw.below(if depth == 0 { 6 } else { 8 }) {
        0 => Value::Null,
        1 => Value::Bool(draw.below(2) == 0),
        2 => json!(draw.below(1_000) as i64 - 500),
        3 => json!(draw.below(1_000) as f64 / 8.0),
        4 => json!(*draw.pick(&["", "text", "줄\n바꿈", "\"q\"", "😀", "\u{1}"])),
        5 => undefined(),
        6 => Value::Array((0..draw.below(4)).map(|_| value(draw, depth - 1)).collect()),
        _ => Value::Object(object(draw, depth - 1)),
    }
}

fn object(draw: &mut Draw, depth: usize) -> Map<String, Value> {
    (0..draw.below(5))
        .map(|_| ((*draw.pick(KEYS)).to_owned(), value(draw, depth)))
        .collect()
}

/// The value as `JSON.parse(JSON.stringify(value))` reads it back.
fn defined(value: &Value) -> Value {
    match value {
        Value::Array(values) => Value::Array(
            values
                .iter()
                .map(|value| {
                    if is_undefined(value) {
                        Value::Null
                    } else {
                        defined(value)
                    }
                })
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .filter(|(_, value)| !is_undefined(value))
                .map(|(key, value)| (key.clone(), defined(value)))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[test]
fn invariant_stringify_leaves_out_undefined_keys_and_nulls_undefined_in_arrays() {
    let mut draw = Draw::new(0x5EED_3301);
    for _ in 0..CASES {
        let value = Value::Object(object(&mut draw, 3));
        let text = stringify(&value);
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Bool(false));
        assert_eq!(parsed, defined(&value), "{text}");
        assert!(!text.contains("undefined"), "{text}");
        // Defined values print as serde prints them.
        assert_eq!(text, defined(&value).to_string(), "{value:?}");
    }
}

#[test]
fn invariant_byte_counts_are_the_stringified_texts() {
    let mut draw = Draw::new(0x5EED_3302);
    for _ in 0..CASES {
        let object = object(&mut draw, 3);
        let value = Value::Object(object.clone());
        let length = stringify(&value).len();
        assert_eq!(json_bytes(&value), length, "{value:?}");
        assert_eq!(object_bytes(&object), length, "{value:?}");
        let array = Value::Array(vec![value, undefined()]);
        assert_eq!(json_bytes(&array), stringify(&array).len(), "{array:?}");
    }
}

#[test]
fn invariant_the_wire_carries_undefined_as_null() {
    let mut draw = Draw::new(0x5EED_3303);
    for _ in 0..CASES {
        let original = Value::Object(object(&mut draw, 3));
        let mut wire = original.clone();
        to_wire(&mut wire);
        fn nulled(value: &Value) -> Value {
            match value {
                value if is_undefined(value) => Value::Null,
                Value::Array(values) => Value::Array(values.iter().map(nulled).collect()),
                Value::Object(object) => Value::Object(
                    object
                        .iter()
                        .map(|(key, value)| (key.clone(), nulled(value)))
                        .collect(),
                ),
                other => other.clone(),
            }
        }
        assert_eq!(wire, nulled(&original), "{original:?}");
    }
    assert!(is_undefined(&or_undefined(None)));
    assert_eq!(or_undefined(Some(json!(1))), json!(1));
}

#[test]
fn invariant_a_reorder_puts_the_named_keys_first_and_keeps_every_key() {
    let mut draw = Draw::new(0x5EED_3304);
    for _ in 0..CASES {
        let original = object(&mut draw, 1);
        let order: Vec<&str> = (0..draw.below(4)).map(|_| *draw.pick(KEYS)).collect();
        let mut object = original.clone();
        reorder(&mut object, &order);
        let mut expected: Vec<&str> = Vec::new();
        for key in &order {
            if original.contains_key(*key) && !expected.contains(key) {
                expected.push(key);
            }
        }
        for key in original.keys() {
            if !expected.contains(&key.as_str()) {
                expected.push(key);
            }
        }
        assert_eq!(
            object.keys().map(String::as_str).collect::<Vec<_>>(),
            expected,
            "{original:?} {order:?}"
        );
        for (key, value) in &original {
            assert_eq!(object.get(key), Some(value), "{key}");
        }
    }
}

#[test]
fn invariant_a_payload_parses_only_as_an_object() {
    let mut draw = Draw::new(0x5EED_3305);
    for _ in 0..CASES {
        let value = defined(&value(&mut draw, 2));
        let text = value.to_string();
        assert_eq!(parse_object(&text), value.as_object().cloned(), "{text}");
    }
    assert_eq!(parse_object("{"), None);
}
