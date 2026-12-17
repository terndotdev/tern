//! A message as search shows it: links as their text, webhook URL tokens
//! withheld (`scheduledTasks/webhookUrlToken.ts`), and the snippet around the
//! match (`buildSearchSnippet` in `orchestration-v2/ThreadSearch.ts`).

use std::borrow::Cow;
use std::sync::OnceLock;

use regex::Regex;

use super::text::{self, is_mark, is_space};

pub(crate) const SNIPPET_LENGTH: usize = 240;
const SNIPPET_LEAD: usize = 24;
const ELLIPSIS: u16 = 0x2026;

/// JavaScript's `\s` and `\S`, as regular expression classes.
const SPACE: &str = r"\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}";

/// `MARKDOWN_LINK`: a link, whose text is what a thread shows.
fn markdown_link() -> &'static Regex {
    static LINK: OnceLock<Regex> = OnceLock::new();
    LINK.get_or_init(|| {
#[expect(clippy::expect_used, reason = "The pattern interpolates only the fixed SPACE class")]
        Regex::new(&format!(
            r"!?\[((?:[^\[\]\n]|\[[^\[\]\n]*\])*)\]\((?:\\[^{SPACE}]|[^(){SPACE}\\]|\([^(){SPACE}]*\))*\)"
        ))
        .expect("the link pattern compiles")
    })
}

/// `WEBHOOK_URL_TOKEN`.
fn webhook_url_token() -> &'static Regex {
    static TOKEN: OnceLock<Regex> = OnceLock::new();
    TOKEN.get_or_init(|| {
        #[expect(
            clippy::expect_used,
            reason = "The pattern interpolates only the fixed SPACE class"
        )]
        Regex::new(&format!(
            r#"(/(?:v1/hooks/[0-9a-f]{{16}}|api/hooks)/[^/{SPACE}"'\\]+/)[A-Za-z0-9_-]+"#
        ))
        .expect("the webhook pattern compiles")
    })
}

/// The message as it reads: `withoutWebhookUrlToken(text.replace(MARKDOWN_LINK, "$1"))`.
pub fn readable(text: &str) -> String {
    let linked: Cow<'_, str> = markdown_link().replace_all(text, "${1}");
    without_webhook_token(&linked)
}

/// Withholds the bearer embedded in a webhook URL.
pub fn without_webhook_token(text: &str) -> String {
    webhook_url_token()
        .replace_all(text, "${1}[withheld]")
        .into_owned()
}

fn is_low_surrogate(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| (0xDC00..=0xDFFF).contains(&unit))
}

/// `ATTACHED`: marks, joiners and skin tones draw on the character before
/// them. Upstream tests the first character of the next two units.
fn is_attached(units: &[u16]) -> bool {
    let Some(c) = char::decode_utf16(units.iter().copied())
        .next()
        .and_then(Result::ok)
    else {
        return false;
    };
    is_mark(c) || matches!(u32::from(c), 0x1F3FB..=0x1F3FF | 0x200D)
}

/// `buildSearchSnippet`: up to 240 units starting a few words before the
/// match at `match_start`, white space collapsed, with ellipses where the
/// text was cut. `None` when the cut leaves half a surrogate pair, which only
/// upstream can send.
pub fn snippet(text: &[u16], match_start: usize) -> Option<String> {
    let mut start = match_start.saturating_sub(SNIPPET_LEAD);
    let lead = &text[start.min(text.len())..match_start.min(text.len())];
    if start > 0
        && let Some(space) = lead.iter().position(|&unit| is_space(unit))
    {
        start += space + 1;
    }
    while start < match_start
        && (is_low_surrogate(text.get(start).copied())
            || is_attached(&text[start.min(text.len())..(start + 2).min(text.len())]))
    {
        start += 1;
    }
    let mut raw_end = text.len().min(start + SNIPPET_LENGTH * 2);
    if is_low_surrogate(text.get(raw_end).copied()) {
        raw_end += 1;
    }
    let shown = show(&text[start.min(text.len())..raw_end.min(text.len())]);
    let mut end = shown.len().min(SNIPPET_LENGTH - 2);
    if is_low_surrogate(shown.get(end).copied()) {
        end -= 1;
    }
    let cut = end < shown.len() || raw_end < text.len();
    let mut out = Vec::with_capacity(end + 2);
    if start > 0 {
        out.push(ELLIPSIS);
    }
    out.extend_from_slice(&shown[..end]);
    if cut {
        out.push(ELLIPSIS);
    }
    text::text(&out)
}

/// `.replace(/\*\*|`+/g, "").replace(/\s+/g, " ").trim()`, on units.
fn show(part: &[u16]) -> Vec<u16> {
    let mut plain = Vec::with_capacity(part.len());
    let mut at = 0;
    while at < part.len() {
        match part[at] {
            0x2A if part.get(at + 1) == Some(&0x2A) => at += 2,
            0x60 => at += 1,
            unit => {
                plain.push(unit);
                at += 1;
            }
        }
    }
    // Every white space unit becomes a space, so a space last means a run.
    let mut collapsed: Vec<u16> = Vec::with_capacity(plain.len());
    for unit in plain {
        if !is_space(unit) {
            collapsed.push(unit);
        } else if collapsed.last() != Some(&0x20) {
            collapsed.push(0x20);
        }
    }
    text::trim(&collapsed).to_vec()
}
