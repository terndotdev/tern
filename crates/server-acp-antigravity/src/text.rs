//! Antigravity's bounded tool text: what a long text keeps, and the marks a cut leaves. Lengths
//! and cuts count UTF-16 code units, as upstream's do.

use tern_server_acp_core::model::js::{js_prefix, utf16_len};

/// `TOOL_TEXT_LIMIT`: the most a tool text keeps.
pub const TOOL_TEXT_LIMIT: usize = 8_000;
/// `TOOL_TEXT_TRUNCATED`: what leads a text cut to its tail.
pub const TOOL_TEXT_TRUNCATED: &str = "[Earlier output truncated]\n\n";
/// `COMMAND_LINE_TRUNCATED`: what ends a command line cut to its head.
const COMMAND_LINE_TRUNCATED: &str = "\n\n[Command truncated]";

fn is_high_surrogate(unit: u16) -> bool {
    (0xD800..0xDC00).contains(&unit)
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xDC00..0xE000).contains(&unit)
}

/// `text.slice(-limit)`. With `drop_split`, a low surrogate the cut left alone is dropped, as
/// upstream's `/^[\uDC00-\uDFFF]/u` replace does. Without it, JavaScript keeps the lone surrogate;
/// it becomes U+FFFD here, as it does when Node writes the string out as UTF-8.
fn utf16_tail(text: &str, limit: usize, drop_split: bool) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut tail = &units[units.len().saturating_sub(limit)..];
    if drop_split && tail.first().copied().is_some_and(is_low_surrogate) {
        tail = &tail[1..];
    }
    String::from_utf16_lossy(tail)
}

/// `text.slice(0, limit)` with a high surrogate the cut left alone dropped (`/[\uD800-\uDBFF]$/u`).
fn utf16_head(text: &str, limit: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(limit).collect();
    let mut head = units.as_slice();
    if head.last().copied().is_some_and(is_high_surrogate) {
        head = &head[..head.len() - 1];
    }
    String::from_utf16_lossy(head)
}

/// `boundAntigravityToolText` (`boundText`): the tail of a long tool text, behind
/// [`TOOL_TEXT_TRUNCATED`].
pub fn bound_antigravity_tool_text(text: &str, limit: usize) -> String {
    if utf16_len(text) <= limit {
        return text.to_owned();
    }
    format!("{TOOL_TEXT_TRUNCATED}{}", utf16_tail(text, limit, false))
}

/// `isCutAntigravityToolText`: whether bounding cut some of this text.
pub fn is_cut_antigravity_tool_text(text: &str) -> bool {
    text.contains(TOOL_TEXT_TRUNCATED)
}

/// `boundCommandText`: a command's output, cut to its tail without splitting a character. Text
/// already cut to this limit is kept as it is.
pub(crate) fn bound_command_text(text: &str, limit: usize) -> String {
    let length = utf16_len(text);
    if length <= limit
        || (length <= limit + TOOL_TEXT_TRUNCATED.len() && text.starts_with(TOOL_TEXT_TRUNCATED))
    {
        return text.to_owned();
    }
    format!("{TOOL_TEXT_TRUNCATED}{}", utf16_tail(text, limit, true))
}

/// `boundCommandLine`: a command line's program and target are at its start, so it keeps its
/// head.
pub(crate) fn bound_command_line(text: &str, limit: usize) -> String {
    let length = utf16_len(text);
    if length <= limit
        || (length <= limit + COMMAND_LINE_TRUNCATED.len()
            && text.ends_with(COMMAND_LINE_TRUNCATED))
    {
        return text.to_owned();
    }
    format!("{}{COMMAND_LINE_TRUNCATED}", utf16_head(text, limit))
}

/// `boundQuestionText`: the head of a long question or choice, with `...`.
pub(crate) fn bound_question_text(text: &str, limit: usize) -> String {
    if utf16_len(text) <= limit {
        return text.to_owned();
    }
    format!("{}...", utf16_head(text, limit - 3))
}

/// The head of a long warning, with `...`. Upstream does not drop a split surrogate here.
pub(crate) fn bound_warning_text(text: &str, limit: usize) -> String {
    if utf16_len(text) <= limit {
        return text.to_owned();
    }
    format!("{}...", js_prefix(text, limit - 3))
}
