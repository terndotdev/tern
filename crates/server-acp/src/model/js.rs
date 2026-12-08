//! What the ported TypeScript reads of strings and JSON values as JavaScript does: `trim` with
//! JavaScript's whitespace, lengths and slices counted in UTF-16 code units, and the record check
//! upstream calls `isRecord`.

use serde_json::{Map, Value};

pub use tern_server_wire::schema::{js_trim, utf16_len};

/// The regex class of JavaScript's `\s`, for patterns ported from upstream.
pub const JS_WS_CLASS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// The regex class of what JavaScript's `.` matches without the `s` flag.
pub const JS_DOT: &str = r"[^\n\r\x{2028}\x{2029}]";

/// `value.slice(0, max)`. A cut inside a surrogate pair keeps a lone surrogate in JavaScript; it
/// becomes U+FFFD here, as it does when Node writes the string out as UTF-8.
pub fn js_prefix(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.to_owned();
    }
    let mut units = 0;
    for (index, c) in value.char_indices() {
        let width = c.len_utf16();
        if units + width > max {
            let mut out = value[..index].to_owned();
            if units < max {
                out.push('\u{FFFD}');
            }
            return out;
        }
        units += width;
    }
    value.to_owned()
}

/// `value.slice(start, end)` with offsets in UTF-16 code units, both already within bounds.
pub fn js_slice(value: &str, start: usize, end: usize) -> String {
    if value.is_ascii() {
        return value[start.min(value.len())..end.min(value.len())].to_owned();
    }
    let units: Vec<u16> = value.encode_utf16().collect();
    let end = end.min(units.len());
    let start = start.min(end);
    String::from_utf16_lossy(&units[start..end])
}

/// `value.slice(0, max)` after `trim()`, or `""` when there is no string: upstream's
/// `value?.trim().slice(0, max) ?? ""`.
pub fn bounded_trimmed(value: Option<&str>, max: usize) -> String {
    value
        .map(|value| js_prefix(js_trim(value), max))
        .unwrap_or_default()
}

/// The value as a record (`isRecord`): an object, not an array or null.
pub fn as_record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// The value at `key` when it is a string.
pub fn str_field<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a str> {
    value
        .and_then(|value| value.get(key))
        .and_then(Value::as_str)
}

/// A regex fragment matching `word` with ASCII letters in either case, as a JavaScript `/i`
/// pattern without the `u` flag does (Rust's `(?i)` would also fold `s` to `ſ` and `k` to the
/// Kelvin sign).
pub fn ascii_case_insensitive(word: &str) -> String {
    word.chars()
        .map(|c| {
            if c.is_ascii_alphabetic() {
                format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase())
            } else {
                regex::escape(&c.to_string())
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_and_slices_as_javascript_does() {
        assert_eq!(js_trim("\u{FEFF} a \u{85}"), "a \u{85}");
        assert_eq!(utf16_len("a🙂"), 3);
        assert_eq!(js_prefix("a🙂b", 2), "a\u{FFFD}");
        assert_eq!(js_prefix("a🙂b", 3), "a🙂");
        assert_eq!(js_slice("a🙂b", 1, 3), "🙂");
        assert_eq!(bounded_trimmed(Some("  abc  "), 2), "ab");
        assert_eq!(bounded_trimmed(None, 2), "");
    }
}
