//! Credentials and URL secrets out of provider failure text (`redactProviderFailureText`), and
//! the text cut to its bound (`boundedText`).

use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::js::{SPACE_CLASS, js_trim, utf16_len, utf16_prefix};

fn regex(pattern: &str) -> Regex {
    #[expect(
        clippy::expect_used,
        reason = "all callers use the fixed redaction expressions above or below, with SPACE_CLASS inserted only inside character classes and CREDENTIAL_WORD as a fixed alternation"
    )]
    let compiled = Regex::new(&pattern.replace("{s}", SPACE_CLASS)).expect("the pattern compiles");
    compiled
}

// The patterns carry JavaScript's `iu` flags: Unicode simple case folding, as `(?i)` folds, and
// ASCII `\b`. `\w` is written `[A-Za-z0-9_]`, which `(?i)` widens to U+017F and U+212A, as
// JavaScript's `\w` is widened under `iu`.
static URL: LazyLock<Regex> = LazyLock::new(|| regex(r#"(?i)(?-u:\b)https?://[^{s}<>"']+"#));
static URL_TRAILING: LazyLock<Regex> = LazyLock::new(|| regex(r"[),.;!?]+$"));
static AUTHORIZATION: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)(?-u:\b)(Bearer|Basic)[{s}]+[^{s},;]+"));
const CREDENTIAL_WORD: &str =
    "(?:access[_-]?token|api[_-]?key|authorization|credential|password|secret|token)";
// Unlike upstream, which stops a quoted value at the first `"` or `'`, a value runs to its own
// closing quote past escaped ones, or to the end of a cut-off text, so no part of a credential
// with a quote in it is left behind.
static QUOTED_CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)(["'][A-Za-z0-9_-]*{CREDENTIAL_WORD}["'][{{s}}]*:[{{s}}]*")(?:[^"\\]|\\.)*\\?("|$)"#
    ))
});
static SINGLE_QUOTED_CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)(["'][A-Za-z0-9_-]*{CREDENTIAL_WORD}["'][{{s}}]*:[{{s}}]*')(?:[^'\\]|\\.)*\\?('|$)"#
    ))
});
/// `((?<![\w-])[\w-]*<word>\b\s*[:=]\s*)(?:"[^"]*"|'[^']*'|[^\s,;]+)` without its lookbehind,
/// which [`replace_assignments`] checks, with quoted values read as [`QUOTED_CREDENTIAL`] reads
/// them.
static ASSIGNED_CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)([A-Za-z0-9_-]*{CREDENTIAL_WORD}(?-u:\b)[{{s}}]*[:=][{{s}}]*)(?:"(?:[^"\\]|\\.)*\\?(?:"|$)|'(?:[^'\\]|\\.)*\\?(?:'|$)|[^{{s}},;]+)"#
    ))
});
/// [`ASSIGNED_CREDENTIAL`] with a quoted value only, for the pass before URLs and schemes.
static QUOTED_ASSIGNED_CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r#"(?i)([A-Za-z0-9_-]*{CREDENTIAL_WORD}(?-u:\b)[{{s}}]*[:=][{{s}}]*)(?:"(?:[^"\\]|\\.)*\\?(?:"|$)|'(?:[^'\\]|\\.)*\\?(?:'|$))"#
    ))
});
static SECRET_KEY: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?-u:\b)sk-[A-Za-z0-9_-]{16,}(?-u:\b)"));

/// `[\w-]` under `iu`.
fn is_word_or_dash(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '\u{017F}' || c == '\u{212A}'
}

/// `redactUrl`: the URL without its user, password, query and fragment, or a placeholder when
/// it does not parse.
fn redact_url(found: &str) -> String {
    let trailing = URL_TRAILING.find(found).map_or("", |m| m.as_str());
    let candidate = &found[..found.len() - trailing.len()];
    let Ok(mut url) = url::Url::parse(candidate) else {
        return "[REDACTED_URL]".to_owned();
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    format!("{url}{trailing}")
}

/// `replaceUnsafeControlCharacters`: control characters other than tab, line feed and carriage
/// return as spaces.
fn replace_unsafe_control_characters(value: &str) -> String {
    value
        .chars()
        .map(|c| match c as u32 {
            0x00..=0x08 | 0x0B..=0x0C | 0x0E..=0x1F | 0x7F => ' ',
            _ => c,
        })
        .collect()
}

/// The assignment pattern's replacements, at each match whose start no `[\w-]` precedes.
fn replace_assignments(text: &str, pattern: &Regex) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at <= text.len() {
        let Some(captures) = pattern.captures_at(text, at) else {
            break;
        };
        #[expect(
            clippy::expect_used,
            reason = "a successful regex capture always has group zero, the entire match"
        )]
        let whole = captures.get(0).expect("the whole match");
        let preceded = text[..whole.start()]
            .chars()
            .next_back()
            .is_some_and(is_word_or_dash);
        if preceded {
            // The lookbehind fails here; JavaScript tries the next position.
            at = whole.start()
                + text[whole.start()..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8);
            continue;
        }
        out.push_str(&text[copied..whole.start()]);
        out.push_str(&captures[1]);
        out.push_str("[REDACTED]");
        copied = whole.end();
        at = if whole.is_empty() {
            whole.end() + 1
        } else {
            whole.end()
        };
    }
    out.push_str(&text[copied..]);
    out
}

/// `redactProviderFailureText`.
pub(super) fn redact_provider_failure_text(value: &str) -> String {
    let text = replace_unsafe_control_characters(value);
    // Quoted values go first, unlike upstream: a URL's rewrite can drop the escape before a
    // quote inside the value, and a scheme's token runs to the next comma and would take the
    // value's closing quote. Either way part of a credential would be left behind. Unquoted
    // assignments stay after schemes, so `Authorization: Bearer x` loses its token first.
    let text = QUOTED_CREDENTIAL.replace_all(&text, "${1}[REDACTED]${2}");
    let text = SINGLE_QUOTED_CREDENTIAL.replace_all(&text, "${1}[REDACTED]${2}");
    let text = replace_assignments(&text, &QUOTED_ASSIGNED_CREDENTIAL);
    let text = URL.replace_all(&text, |captures: &Captures<'_>| redact_url(&captures[0]));
    let text = AUTHORIZATION.replace_all(&text, "${1} [REDACTED]");
    let text = replace_assignments(&text, &ASSIGNED_CREDENTIAL);
    let text = SECRET_KEY.replace_all(&text, "[REDACTED]");
    js_trim(&text).to_owned()
}

/// `boundedText`: the redacted text, cut to `max_length` UTF-16 units with an ellipsis, never
/// through a surrogate pair.
pub(super) fn bounded_text(value: &str, max_length: usize) -> String {
    let redacted = redact_provider_failure_text(value);
    if utf16_len(&redacted) <= max_length {
        return redacted;
    }
    format!(
        "{}\u{2026}",
        utf16_prefix(&redacted, max_length.saturating_sub(1))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_an_assignment_only_where_its_key_starts() {
        assert_eq!(
            redact_provider_failure_text("api_key=a my-token: b xtoken=c"),
            "api_key=[REDACTED] my-token: [REDACTED] xtoken=[REDACTED]"
        );
        assert_eq!(
            redact_provider_failure_text("see https://a.test/x?q=1), then\u{7}"),
            "see https://a.test/x), then"
        );
    }

    #[test]
    fn redacts_all_of_a_quoted_credential_with_quotes_in_it() {
        for (text, redacted) in [
            (
                r#"{"password":"prefix'secret-suffix"}"#,
                r#"{"password":"[REDACTED]"}"#,
            ),
            (
                r#"{"token":"a\"b-secret"} next"#,
                r#"{"token":"[REDACTED]"} next"#,
            ),
            (
                r#"{'secret': 'it"s-secret'}"#,
                r#"{'secret': '[REDACTED]'}"#,
            ),
            (r#"{"api_key":"cut-off-sec"#, r#"{"api_key":"[REDACTED]"#),
            (r#"password="a\"b-secret" ok"#, "password=[REDACTED] ok"),
            (
                r#"password="https://example.test/?q=fake\"secret-suffix" ok"#,
                "password=[REDACTED] ok",
            ),
            (
                r#"token='Bearer fake,secret' Authorization: Bearer fake-token"#,
                "token=[REDACTED] Authorization: [REDACTED] [REDACTED]",
            ),
            (
                r#"{"authorization":"Bearer fake-token","password":"fake-password"}"#,
                r#"{"authorization":"[REDACTED]","password":"[REDACTED]"}"#,
            ),
            (
                r#"{"password":"https://example.test/?q=fake\"secret-suffix"}"#,
                r#"{"password":"[REDACTED]"}"#,
            ),
            (
                r#"{"header":"Bearer fake-token","password":"fake-password"}"#,
                r#"{"header":"Bearer [REDACTED],"password":"[REDACTED]"}"#,
            ),
        ] {
            assert_eq!(redact_provider_failure_text(text), redacted, "{text}");
        }
    }
}
