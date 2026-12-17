//! Turns that end unfinished and streamed text cut inside code, ported from upstream's
//! `adapter.ts` (`acpUnfinishedStopMessage` and `acpUnnamedTextEndsInsideCode`).

use std::sync::LazyLock;

use regex::Regex;
use tern_server_acp_core::model::js::JS_DOT;
use tern_server_wire::schema::js_trim;

/// `acpUnfinishedStopMessage`: what to show for a stop reason where the agent ended without
/// finishing. ACP asks clients to show refusals.
pub(crate) fn acp_unfinished_stop_message(stop_reason: Option<&str>) -> Option<&'static str> {
    match stop_reason? {
        "refusal" => Some(
            "The agent refused this request. The agent's next turn won't include this message or its reply.",
        ),
        "max_tokens" => Some("The agent stopped because its reply reached the output token limit."),
        "max_turn_requests" => {
            Some("The agent stopped because it reached its request limit for this turn.")
        }
        _ => None,
    }
}

/// `ACP_FENCE_OPEN_RE`.
#[expect(
    clippy::expect_used,
    reason = "the fixed fence regex interpolates only the fixed JS_DOT class"
)]
static FENCE_OPEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("^[ ]{{0,3}}(`{{3,}}|~{{3,}})({JS_DOT}*)$")).expect("the pattern compiles")
});
/// `ACP_FENCE_CLOSE_RE`.
#[expect(
    clippy::expect_used,
    reason = "the short literal uses supported regex syntax"
)]
static FENCE_CLOSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[ ]{0,3}(`{3,}|~{3,})[ \t]*$").expect("the pattern compiles"));

const BACKTICK: u16 = b'`' as u16;
const BACKSLASH: u16 = b'\\' as u16;

/// `acpUnnamedTextEndsInsideCode`: whether unnamed streaming ACP text ends inside an unclosed
/// code fence or inline code span, where splitting the message before a new tool call would
/// break the Markdown.
pub(crate) fn acp_unnamed_text_ends_inside_code(text: &str) -> bool {
    let mut fence: Option<(char, usize)> = None;
    let mut inline_code_ticks = 0;

    // `text.split(/\r?\n/)`.
    for line in text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
    {
        if let Some((fence_char, fence_length)) = fence {
            if let Some(close) = FENCE_CLOSE.captures(line) {
                let marker = &close[1];
                if marker.starts_with(fence_char) && marker.len() >= fence_length {
                    fence = None;
                    inline_code_ticks = 0;
                }
            }
            continue;
        }

        if let Some(open) = FENCE_OPEN.captures(line) {
            let marker = &open[1];
            let info = open.get(2).map_or("", |info| info.as_str());
            if marker.starts_with('~') || !info.contains('`') {
                let fence_char = if marker.starts_with('~') { '~' } else { '`' };
                fence = Some((fence_char, marker.len()));
                inline_code_ticks = 0;
                continue;
            }
        }

        if js_trim(line).is_empty() {
            inline_code_ticks = 0;
            continue;
        }

        // Indexed in UTF-16 code units, as JavaScript indexes the line.
        let units: Vec<u16> = line.encode_utf16().collect();
        let mut index = 0;
        while index < units.len() {
            let unit = units[index];
            if inline_code_ticks == 0 && unit == BACKSLASH {
                index += 2;
                continue;
            }
            if unit != BACKTICK {
                index += 1;
                continue;
            }
            let mut end = index + 1;
            while end < units.len() && units[end] == BACKTICK {
                end += 1;
            }
            let run_length = end - index;
            if inline_code_ticks == 0 {
                inline_code_ticks = run_length;
            } else if run_length == inline_code_ticks {
                inline_code_ticks = 0;
            }
            index = end;
        }
    }

    fence.is_some() || inline_code_ticks > 0
}
