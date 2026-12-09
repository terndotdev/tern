//! The JavaScript string semantics the ported helpers lean on: lengths in UTF-16 units, `trim`,
//! and the pieces of a JavaScript pattern that read differently in Rust's `regex`.

pub use tern_server_wire::schema::{is_js_whitespace, js_trim, utf16_len};

/// JavaScript's `\s`: its white space and line terminators, inside a character class.
pub const SPACE_CLASS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// JavaScript's `\s`.
pub fn space() -> String {
    format!("[{SPACE_CLASS}]")
}

/// JavaScript's `\S`.
pub fn non_space() -> String {
    format!("[^{SPACE_CLASS}]")
}

/// JavaScript's `.`, which stops at every line terminator, not only `\n`.
pub const DOT: &str = r"[^\n\r\x{2028}\x{2029}]";

/// `String.prototype.trimEnd`.
pub fn js_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_whitespace)
}

/// `String.prototype.trimStart`.
pub fn js_trim_start(text: &str) -> &str {
    text.trim_start_matches(is_js_whitespace)
}

/// The byte index where the first `units` UTF-16 units of `text` end, as
/// `text.slice(0, units)` cuts it. A pair cut in half is left out, where JavaScript keeps its
/// first half as a lone surrogate, which a Rust string cannot hold.
pub fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut count = 0;
    for (at, c) in text.char_indices() {
        count += c.len_utf16();
        if count > units {
            return &text[..at];
        }
    }
    text
}

/// `text.replace(/\s+/g, " ")`.
pub fn collapse_space(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if is_js_whitespace(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// `Number.isSafeInteger`, as the number JavaScript would print it.
pub fn safe_integer(value: &serde_json::Value) -> Option<i64> {
    let number = value.as_f64()?;
    (number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0).then_some(number as i64)
}

/// `Number(text)` for a string: blank is 0, `0x`, `0o` and `0b` prefixes and `Infinity` count,
/// and anything else that is not a whole decimal literal is `NaN`.
pub fn number(text: &str) -> f64 {
    let text = tern_server_wire::schema::js_trim(text);
    if text.is_empty() {
        return 0.0;
    }
    let radix = |prefix: &str, radix: u32| {
        text.strip_prefix(prefix)
            .or_else(|| text.strip_prefix(&prefix.to_uppercase()))
            .map(|digits| {
                if digits.is_empty() {
                    f64::NAN
                } else {
                    digits
                        .chars()
                        .try_fold(0.0_f64, |total, c| {
                            c.to_digit(radix)
                                .map(|digit| total * f64::from(radix) + f64::from(digit))
                        })
                        .unwrap_or(f64::NAN)
                }
            })
    };
    if let Some(value) = radix("0x", 16)
        .or_else(|| radix("0o", 8))
        .or_else(|| radix("0b", 2))
    {
        return value;
    }
    let (sign, unsigned) = match text.as_bytes()[0] {
        b'+' => (1.0, &text[1..]),
        b'-' => (-1.0, &text[1..]),
        _ => (1.0, text),
    };
    if unsigned == "Infinity" {
        return sign * f64::INFINITY;
    }
    // Rust's parser also takes `inf`, `nan` and `infinity`, which JavaScript does not.
    let decimal = unsigned
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
        && unsigned
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_digit() || b == b'.');
    if !decimal {
        return f64::NAN;
    }
    unsigned
        .parse::<f64>()
        .map_or(f64::NAN, |value| sign * value)
}
