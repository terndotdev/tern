//! The JavaScript semantics the thread reads lean on: a key set to `undefined`, which
//! `JSON.stringify` drops and `Schema.toCodecJson` sends as `null`, and the byte sizes upstream
//! measures with `JSON.stringify`.

use std::io::Write;

use serde_json::{Map, Value};

/// A key upstream set to `undefined`, as in `{ ...plan, explanation: undefined }`. No stored
/// row holds this text.
const UNDEFINED: &str = "\u{0}\u{1}undefined\u{1}\u{0}";

pub fn undefined() -> Value {
    Value::String(UNDEFINED.to_owned())
}

pub fn is_undefined(value: &Value) -> bool {
    matches!(value, Value::String(text) if text == UNDEFINED)
}

/// `value ?? undefined`: the value, or `undefined` when there is none.
pub fn or_undefined(value: Option<Value>) -> Value {
    value.unwrap_or_else(undefined)
}

/// What the wire carries: every `undefined` as `null`, as the schemas' JSON codec writes it.
pub fn to_wire(value: &mut Value) {
    match value {
        Value::String(_) if is_undefined(value) => *value = Value::Null,
        Value::Array(values) => values.iter_mut().for_each(to_wire),
        Value::Object(object) => object.values_mut().for_each(to_wire),
        _ => {}
    }
}

/// `JSON.stringify(value)`: keys set to `undefined` left out, `undefined` in an array as `null`.
pub fn stringify(value: &Value) -> String {
    let mut out = Vec::new();
    #[expect(
        clippy::expect_used,
        reason = "Vec accepts every byte and only JSON scalars and string keys go through serde"
    )]
    write(&mut out, value).expect("writing to memory cannot fail");
    #[expect(
        clippy::expect_used,
        reason = "The writer emits only ASCII delimiters and UTF-8 JSON"
    )]
    String::from_utf8(out).expect("JSON is UTF-8")
}

/// `Buffer.byteLength(JSON.stringify(value), "utf8")`.
pub fn json_bytes(value: &Value) -> usize {
    let mut counter = Counter(0);
    #[expect(
        clippy::expect_used,
        reason = "Counter accepts every byte and serde writes only JSON scalars and string keys"
    )]
    write(&mut counter, value).expect("counting cannot fail");
    counter.0
}

/// The same for an object built in place.
pub fn object_bytes(object: &Map<String, Value>) -> usize {
    let mut counter = Counter(0);
    #[expect(
        clippy::expect_used,
        reason = "Counter accepts every byte and serde writes only JSON scalars and string keys"
    )]
    write_object(&mut counter, object).expect("counting cannot fail");
    counter.0
}

struct Counter(usize);

impl Write for Counter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn write(out: &mut impl Write, value: &Value) -> std::io::Result<()> {
    match value {
        Value::Array(values) => {
            out.write_all(b"[")?;
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    out.write_all(b",")?;
                }
                if is_undefined(value) {
                    out.write_all(b"null")?;
                } else {
                    write(out, value)?;
                }
            }
            out.write_all(b"]")
        }
        Value::Object(object) => write_object(out, object),
        // Strings and numbers print as JavaScript printed the stored text, which the reads
        // check when they parse it.
        other => serde_json::to_writer(out, other).map_err(std::io::Error::other),
    }
}

fn write_object(out: &mut impl Write, object: &Map<String, Value>) -> std::io::Result<()> {
    out.write_all(b"{")?;
    let mut first = true;
    for (key, value) in object {
        if is_undefined(value) {
            continue;
        }
        if !first {
            out.write_all(b",")?;
        }
        first = false;
        serde_json::to_writer(&mut *out, key).map_err(std::io::Error::other)?;
        out.write_all(b":")?;
        write(out, value)?;
    }
    out.write_all(b"}")
}

/// `DateTime.toEpochMillis` of a stored time.
pub fn epoch_millis(value: &Value) -> Option<i64> {
    let time: jiff::Timestamp = value.as_str()?.parse().ok()?;
    Some(time.as_millisecond())
}

/// Parses a stored payload. `None` for text that is not a JSON object.
pub fn parse_object(text: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str(text).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// Puts `object`'s keys in `order`, keys it does not name last in their own order, as a
/// schema's encoder writes a struct.
pub fn reorder(object: &mut Map<String, Value>, order: &[&str]) {
    let mut sorted = Map::with_capacity(object.len());
    for key in order {
        if let Some(value) = object.shift_remove(*key) {
            sorted.insert((*key).to_owned(), value);
        }
    }
    sorted.append(object);
    *object = sorted;
}
