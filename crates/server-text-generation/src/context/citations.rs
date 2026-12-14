//! `assistantCitationsToPlainText` (`packages/shared/src/assistantCitations.ts`): an assistant
//! quote link becomes the quoted text, with the user's comment under it.

use std::sync::LazyLock;

use regex::{Captures, Regex};
use url::Url;

use crate::utf16::{self, js_trim};

const MAX_TEXT: usize = 8_000;
const MAX_COMMENT: usize = 8_000;
const MAX_ID: usize = 4_096;
const CONTEXT: usize = 32;
/// `MAX_CITATION_HREF_LENGTH`.
const MAX_HREF: usize = 9 * (MAX_TEXT + MAX_COMMENT + 3 * MAX_ID + 2 * CONTEXT) + 1_000;

/// `CITATION_LINK` with an unbounded href: one longer than upstream's bound matches nowhere
/// there, so [`to_plain_text`] leaves it as it is.
#[expect(
    clippy::expect_used,
    reason = "the fixed citation pattern has escaped delimiters, one capture and a finite negated class of valid Unicode ranges"
)]
static CITATION_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[Assistant quote\]\((t3-citation://v1/[^\t\n\x0B\x0C\r \u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF})]+)\)")
        .expect("a valid regex")
});

struct Citation {
    text: String,
    comment: Option<String>,
}

/// `assistantCitationsToPlainText`.
pub(crate) fn to_plain_text(prompt: &str) -> String {
    if !prompt.contains("[Assistant quote](") {
        return prompt.to_owned();
    }
    CITATION_LINK
        .replace_all(prompt, |captures: &Captures<'_>| {
            let href = &captures[1];
            let parsed = (utf16::len(href) <= MAX_HREF)
                .then(|| parse(href))
                .flatten();
            match parsed {
                None => captures[0].to_owned(),
                Some(Citation {
                    text,
                    comment: None,
                }) => text,
                Some(Citation {
                    text,
                    comment: Some(comment),
                }) => format!("{text}\nComment: {comment}"),
            }
        })
        .into_owned()
}

/// `parseAssistantCitationHref` and `AssistantCitation`'s checks, for what the text needs.
fn parse(href: &str) -> Option<Citation> {
    let url = Url::parse(href).ok()?;
    let parts: Vec<&str> = url.path().strip_prefix('/')?.split('/').collect();
    if url.scheme() != "t3-citation"
        || url.host_str() != Some("v1")
        || parts.len() != 3
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let count = |key: &str| pairs.iter().filter(|(name, _)| name == key).count();
    let get = |key: &str| {
        pairs
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    };
    let required = ["text", "start", "end", "prefix", "suffix"];
    let comment = get("comment");
    if pairs.len() != required.len() + usize::from(comment.is_some())
        || required.iter().any(|key| count(key) != 1)
    {
        return None;
    }
    let number = |key: &str| {
        let value = get(key)?;
        (!value.is_empty() && value.len() <= 16 && value.bytes().all(|b| b.is_ascii_digit()))
            .then(|| value.parse::<u64>().ok())
            .flatten()
    };
    let (start, end) = (number("start")?, number("end")?);
    for part in &parts {
        let id = decode_component(part)?;
        if js_trim(&id).is_empty() || utf16::len(&id) > MAX_ID {
            return None;
        }
    }
    let text = get("text")?;
    let within = |value: &str, max| utf16::len(value) <= max;
    if end > 9_007_199_254_740_991
        || end <= start
        || js_trim(&text).is_empty()
        || !within(&text, MAX_TEXT)
        || !within(&get("prefix")?, CONTEXT)
        || !within(&get("suffix")?, CONTEXT)
        || comment
            .as_deref()
            .is_some_and(|comment| !within(comment, MAX_COMMENT))
    {
        return None;
    }
    Some(Citation { text, comment })
}

/// `decodeURIComponent`, which fails on a malformed escape.
fn decode_component(part: &str) -> Option<String> {
    let bytes = part.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let escape = bytes.get(index + 1..index + 3)?;
            if !escape.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    percent_encoding::percent_decode_str(part)
        .decode_utf8()
        .ok()
        .map(|text| text.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_link_reads_as_its_text_and_comment() {
        let link = "[Assistant quote](t3-citation://v1/env/thread/msg?text=Use+a+cache&start=0&end=11&prefix=&suffix=&comment=Why%3F)";
        assert_eq!(
            to_plain_text(&format!("See {link} please")),
            "See Use a cache\nComment: Why? please"
        );
        let broken = "[Assistant quote](t3-citation://v1/env/thread/msg?text=x&start=5&end=1&prefix=&suffix=)";
        assert_eq!(to_plain_text(broken), broken);
        let whitespace = link.replace("Use+a", "Use\u{00a0}a");
        assert_eq!(to_plain_text(&whitespace), whitespace);
    }
}
