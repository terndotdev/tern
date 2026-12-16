//! Terminal output sanitization for history, snapshot replay, and wire labels.
//!
//! Ported from `upstream/apps/server/src/terminal/Manager.ts` and
//! `upstream/packages/shared/src/terminalLabels.ts`.

use std::sync::LazyLock;

use regex::Regex;

use crate::buffer::History;
use crate::history::{sequence_end, state_after};

/// Clients keep 512 KiB of output (`DEFAULT_MAX_TERMINAL_BUFFER_BYTES`), so no held sequence
/// larger than that can ever be replayed whole.
const MAX_HELD_SEQUENCE_BYTES: usize = 512 * 1024;
/// ESC and four intermediates (`MAX_HELD_ESCAPE_LENGTH`).
const MAX_HELD_ESCAPE_LEN: usize = 5;
const OVERSIZED_SEQUENCE: char = '\x18';
const STRING_TERMINATOR: &str = "\x1b\\";
const MAX_SNAPSHOT_SEQUENCE_UNITS: usize = 4_096;
pub const MAX_TERMINAL_LABEL_LENGTH: usize = 128;

const INHERITED_INPUT_RESET: &str = "\x1b[?1049h\x1b[<100u\x1b[=0;1u\x1b[?1049l\
     \x1b[?1;9;66;67;1000;1002;1003;1004;1005;1006;1015;2004l\
     \x1b[?25;1035;1036h\x1b[<100u\x1b[=0;1u\x1b[>4m";

#[expect(
    clippy::expect_used,
    reason = "the fixed RGB pattern repeats three hex classes with bounds 1 through 4"
)]
static LONE_SHORT_RGB_SETTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\d+;rgb:(?:[\da-f]{1,4}/[\da-f]{1,4}/[\da-f]{1,4})$")
        .expect("valid lone short rgb setter regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed full RGB pattern uses exactly four hex digits per component"
)]
static FULL_RGB_SETTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\d+;rgb:[\da-f]{4}/[\da-f]{4}/[\da-f]{4}$")
        .expect("valid full rgb setter regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed mode pattern uses escaped CSI punctuation and balanced capture groups"
)]
static ALT_SCREEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b(?:\[\?([0-9;]+)([hl])|(c))").expect("valid alt screen re regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed terminal suffix uses digit groups and bounded UUID hex classes"
)]
static TERMINAL_NUMBER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^term(?:inal)?-(\d+)(?:-[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12})?$")
        .expect("valid terminal number re regex")
});

pub fn terminal_label(terminal_id: &str) -> String {
    if let Some(caps) = TERMINAL_NUMBER_RE.captures(terminal_id)
        && let Some(number) = caps.get(1)
    {
        return format!("Terminal {}", number.as_str());
    }
    terminal_id.to_owned()
}

pub fn truncate_wire_label(value: &str) -> String {
    let mut units = 0usize;
    let mut end = 0usize;
    for (offset, ch) in value.char_indices() {
        let len = ch.len_utf16();
        if units + len > MAX_TERMINAL_LABEL_LENGTH {
            break;
        }
        units += len;
        end = offset + ch.len_utf8();
    }
    value[..end].to_owned()
}

pub fn wire_label(
    terminal_id: &str,
    has_running_subprocess: bool,
    child_label: Option<&str>,
) -> String {
    if has_running_subprocess && let Some(label) = child_label {
        let trimmed = label.trim();
        if !trimmed.is_empty() {
            return truncate_wire_label(trimmed);
        }
    }
    truncate_wire_label(&terminal_label(terminal_id))
}

#[derive(Debug, Default)]
pub struct SanitizedChunk {
    pub visible_text: String,
    pub pending_control_sequence: String,
}

#[derive(Debug, Default)]
pub struct SnapshotHistoryOutput {
    pub history: String,
    pub sequence_state: Option<u32>,
}

/// Neutralizes modes left active at the tail of an inherited on-disk history.
pub fn neutralize_inherited_history(history: &str, max_lines: usize, max_bytes: usize) -> String {
    let reset_bytes = if history.contains('\x1b') {
        INHERITED_INPUT_RESET.len() + "\x1b7\x1b[?1049l".len()
    } else {
        0
    };
    let effective_lines = if reset_bytes > 0 && history.ends_with('\n') {
        max_lines.saturating_sub(1)
    } else {
        max_lines
    };
    let mut bounded = History::new(effective_lines, max_bytes.saturating_sub(reset_bytes));
    bounded.append(history);
    let history = bounded.value();
    if !history.contains('\x1b') {
        return history;
    }
    let mut alternate_screen: Option<u32> = None;
    for caps in ALT_SCREEN_RE.captures_iter(&history) {
        if caps.get(3).is_some() {
            alternate_screen = None;
        }
        if let Some(params) = caps.get(1)
            && let Some(dir) = caps.get(2)
        {
            for param in params.as_str().split(';') {
                if let Ok(mode) = param.parse::<u32>()
                    && matches!(mode, 47 | 1047 | 1049)
                {
                    alternate_screen = if dir.as_str() == "h" {
                        Some(alternate_screen.unwrap_or(mode))
                    } else {
                        None
                    };
                }
            }
        }
    }
    let leave_alt = match alternate_screen {
        Some(mode) => format!("\x1b7\x1b[?{mode}l"),
        None => String::new(),
    };
    format!("{history}{leave_alt}{INHERITED_INPUT_RESET}")
}

/// Builds the wire snapshot's `history` and optional `historySequenceState`.
pub fn snapshot_history(
    history: &str,
    pending_control_sequence: &str,
    supports_snapshot_sequence_state: bool,
) -> SnapshotHistoryOutput {
    let oversized = pending_control_sequence.starts_with(OVERSIZED_SEQUENCE);
    let held_units = pending_control_sequence.encode_utf16().count();
    if !supports_snapshot_sequence_state
        || (!oversized
            && (held_units <= MAX_SNAPSHOT_SEQUENCE_UNITS
                || pending_control_sequence.starts_with("\x1b[")))
    {
        return SnapshotHistoryOutput {
            history: format!(
                "{history}{}",
                unfinished_sequence_replay(pending_control_sequence)
            ),
            sequence_state: None,
        };
    }
    let held_slice = if oversized {
        &pending_control_sequence[OVERSIZED_SEQUENCE.len_utf8()..]
    } else {
        pending_control_sequence
    };
    let state = state_after(0, held_slice);
    let closed_history = if state_after(0, history) == 0 {
        history.to_owned()
    } else {
        format!("{history}{STRING_TERMINATOR}")
    };
    SnapshotHistoryOutput {
        history: closed_history,
        sequence_state: (state != 0).then_some(state),
    }
}

fn unfinished_sequence_replay(held: &str) -> String {
    if let Some(rest) = held.strip_prefix(OVERSIZED_SEQUENCE) {
        return rest.to_owned();
    }
    if held.encode_utf16().count() <= MAX_SNAPSHOT_SEQUENCE_UNITS {
        return held.to_owned();
    }
    let mut chars = held.chars();
    let introducer: String = chars.by_ref().take(2).collect();
    let tail = if held.ends_with('\x1b') { "\x1b" } else { "" };
    if introducer == "\x1b[" {
        let middle = &held[introducer.len()..held.len() - tail.len()];
        let mut body = String::new();
        let mut prev_cr = false;
        for b in middle.bytes() {
            if matches!(b, 0x01..=0x0f | 0x20..=0x3f) {
                if b == b'\r' {
                    if !prev_cr {
                        body.push('\r');
                    }
                    prev_cr = true;
                } else {
                    prev_cr = false;
                    body.push(b as char);
                }
            }
        }
        let budget = MAX_SNAPSHOT_SEQUENCE_UNITS.saturating_sub(introducer.len() + tail.len());
        if body.len() <= budget {
            return format!("{introducer}{body}{tail}");
        }
        let params: String = body
            .bytes()
            .filter(|b| matches!(b, 0x20..=0x3f))
            .map(|b| b as char)
            .collect();
        let replay_params = if params.len() <= budget {
            params.as_str()
        } else {
            ""
        };
        let controls: String = body
            .bytes()
            .filter(|b| matches!(b, 0x01..=0x0f))
            .map(|b| b as char)
            .collect();
        let keep_controls = budget.saturating_sub(replay_params.len());
        let skip = controls.len().saturating_sub(keep_controls);
        return format!("{introducer}{replay_params}{}{tail}", &controls[skip..]);
    }
    format!("{introducer}{tail}")
}

fn is_csi_final_byte(byte: u8) -> bool {
    matches!(byte, 0x40..=0x7e)
}

fn is_cancel_byte(byte: u8) -> bool {
    matches!(byte, 0x18 | 0x1a)
}

fn should_strip_csi(body: &str, final_byte: char) -> bool {
    match final_byte {
        'n' => true,
        'R' => body.bytes().all(|b| matches!(b, b'0'..=b'9' | b';' | b'?')),
        'c' => body
            .bytes()
            .all(|b| matches!(b, b'>' | b'=' | b'0'..=b'9' | b';' | b'?')),
        'p' | 'y' => {
            body.ends_with('$')
                && body[..body.len() - 1]
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b';' | b'?'))
        }
        'q' => body.starts_with('>') && body[1..].bytes().all(|b| matches!(b, b'0'..=b'9' | b';')),
        'u' => body.starts_with('?'),
        _ => false,
    }
}

fn should_strip_dcs(content: &str) -> bool {
    let bytes = content.as_bytes();
    let rest = match bytes.first() {
        Some(b'0' | b'1') => &bytes[1..],
        _ => bytes,
    };
    matches!(rest, [b'$' | b'+', b'q' | b'r', ..])
}

fn should_strip_osc(content: &str) -> bool {
    let rest = if let Some(r) = content.strip_prefix("10;") {
        r
    } else if let Some(r) = content.strip_prefix("11;") {
        r
    } else if let Some(r) = content.strip_prefix("12;") {
        r
    } else {
        return false;
    };
    if !(rest.starts_with('?') || rest.starts_with("rgb:")) {
        return false;
    }
    !(LONE_SHORT_RGB_SETTER.is_match(content) && !FULL_RGB_SETTER.is_match(content))
}

fn is_osc_palette_query(content: &str) -> bool {
    if !content.contains('?') {
        return false;
    }
    let trimmed = content.trim_start_matches(|c: char| (c as u32) <= 0x1f);
    if !trimmed.starts_with('4') {
        return false;
    }
    let cleaned: String = content.chars().filter(|&c| (c as u32) > 0x1f).collect();
    let mut fields = cleaned.split(';').filter(|f| !f.is_empty());
    let Some(code) = fields.next() else {
        return false;
    };
    if code != "4" {
        return false;
    }
    let pairs: Vec<&str> = fields.collect();
    pairs.len() > 1
        && pairs
            .iter()
            .enumerate()
            .all(|(i, field)| i % 2 == 0 || *field == "?")
}

fn strip_string_terminator(value: &str) -> &str {
    if let Some(s) = value.strip_suffix("\x1b\\") {
        s
    } else if let Some(s) = value.strip_suffix('\x07') {
        s
    } else if let Some(s) = value.strip_suffix('\u{9c}') {
        s
    } else {
        value
    }
}

struct C1Effect {
    next: String,
    query: bool,
    safe: String,
}

fn c1_effect(ch: char) -> Option<C1Effect> {
    let cp = ch as u32;
    let mut next: Option<String> = None;
    let mut query = false;
    let mut safe = String::new();
    let start_shift = if cp > 0xffff {
        12
    } else if cp > 0x7ff {
        6
    } else {
        0
    };
    let mut shift = start_shift;
    loop {
        let byte = (0x80 | ((cp >> shift) & 0x3f)) as u8;
        if next.as_deref() == Some("") {
            safe.push('\u{fffd}');
        } else if next.as_deref().is_some_and(|n| n.starts_with("\x1b]")) {
            if let Some(ref mut n) = next {
                n.push('\u{fffd}');
            }
        } else if byte == 0x9b {
            next = Some("\x1b[".to_owned());
        } else if byte == 0x9d {
            next = Some("\x1b]".to_owned());
        } else if byte == 0x90 {
            next = Some("\x1bP".to_owned());
        } else if matches!(byte, 0x98 | 0x9e | 0x9f) {
            next = Some("\x1b_".to_owned());
        } else if byte < 0xa0 {
            next = Some(String::new());
            query = byte == 0x9a;
            if !query && byte != 0x9c {
                safe = format!("\x1b{}", char::from(byte - 0x40));
            } else {
                safe.clear();
            }
        }
        if shift == 0 {
            break;
        }
        shift -= 6;
    }
    next.map(|next| C1Effect { next, query, safe })
}

enum StringEnd {
    At(usize),
    C1 {
        end: usize,
        index: usize,
        effect: C1Effect,
    },
}

fn find_string_end(input: &str, start: usize, is_osc: bool) -> Option<StringEnd> {
    for (rel, ch) in input[start..].char_indices() {
        let index = start + rel;
        let cp = ch as u32;
        if (is_osc && cp == 0x07) || cp == 0x18 || cp == 0x1a {
            return Some(StringEnd::At(index + 1));
        }
        if cp == 0x1b {
            let after = index + 1;
            if after >= input.len() {
                return None;
            }
            return Some(StringEnd::At(if input.as_bytes()[after] == b'\\' {
                index + 2
            } else {
                index
            }));
        }
        if cp >= 0x80 && !is_osc {
            let end = index + ch.len_utf8();
            if let Some(effect) = c1_effect(ch) {
                return Some(StringEnd::C1 { end, index, effect });
            }
        }
    }
    None
}

fn find_escape_sequence_end(input: &str, start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut cursor = start;
    while cursor < bytes.len() && matches!(bytes[cursor], 0x20..=0x2f) {
        cursor += 1;
    }
    if cursor >= bytes.len() {
        return None;
    }
    if bytes[cursor] == 0x1b {
        return Some(cursor);
    }
    Some(if matches!(bytes[cursor], 0x30..=0x7e) {
        cursor + 1
    } else {
        let step = input[start..].chars().next().map_or(1, char::len_utf8);
        start + step
    })
}

fn truncate_held_escape(slice: &str) -> String {
    let mut end = 0;
    for (i, ch) in slice.char_indices() {
        if i >= MAX_HELD_ESCAPE_LEN {
            break;
        }
        end = i + ch.len_utf8();
    }
    slice[..end].to_owned()
}

/// Strips non-visual terminal queries/replies from `data` before appending to history, holding
/// unfinished escape sequences across chunks.
pub fn sanitize_history_chunk(pending: &str, data: &str) -> SanitizedChunk {
    if pending.is_empty() && !data.contains('\x1b') {
        return SanitizedChunk {
            visible_text: data.to_owned(),
            pending_control_sequence: String::new(),
        };
    }

    let resumes_oversized = pending.starts_with(OVERSIZED_SEQUENCE);
    let held = if resumes_oversized {
        &pending[OVERSIZED_SEQUENCE.len_utf8()..]
    } else {
        pending
    };
    let input = format!("{held}{data}");
    let pending_scan_start = held
        .len()
        .checked_sub(1)
        .map(|pos| input.floor_char_boundary(pos))
        .unwrap_or(0);

    let mut visible = String::new();
    let mut index = 0usize;
    let mut c1_introducer = String::new();

    while let Some(ch) = input[index..].chars().next() {
        if !c1_introducer.is_empty() || ch == '\x1b' {
            let prefix = std::mem::take(&mut c1_introducer);
            let oversized = resumes_oversized && index == 0;
            let content_start = if !prefix.is_empty() {
                index
            } else {
                index + 1 + 1
            };
            let next_byte = if !prefix.is_empty() {
                prefix.as_bytes().get(1).copied()
            } else {
                input.as_bytes().get(index + 1).copied()
            };
            let Some(next_byte) = next_byte else {
                return SanitizedChunk {
                    visible_text: visible,
                    pending_control_sequence: input[index..].to_owned(),
                };
            };

            if next_byte == b'[' {
                let mut cursor = if index == 0 {
                    content_start.max(pending_scan_start)
                } else {
                    content_start
                };
                let executed_controls = |end: usize| -> String {
                    input[content_start..end]
                        .bytes()
                        .filter(|b| matches!(b, 0x00..=0x0f))
                        .map(|b| b as char)
                        .collect()
                };
                let mut ended = false;
                while let Some(full) = input[cursor..].chars().next() {
                    if full.is_ascii() {
                        let b = full as u8;
                        let cancelled = is_cancel_byte(b);
                        if cancelled || is_csi_final_byte(b) {
                            let body: String = input[content_start..cursor]
                                .bytes()
                                .filter(|c| matches!(c, 0x20..=0x7e))
                                .map(|c| c as char)
                                .collect();
                            if !oversized && (cancelled || !should_strip_csi(&body, b as char)) {
                                visible.push_str(&prefix);
                                visible.push_str(&input[index..=cursor]);
                            } else {
                                visible.push_str(&executed_controls(cursor));
                            }
                            index = cursor + 1;
                            ended = true;
                            break;
                        }
                        if b == 0x1b {
                            visible.push_str(&executed_controls(cursor));
                            index = cursor;
                            ended = true;
                            break;
                        }
                        cursor += 1;
                    } else {
                        let end = cursor + full.len_utf8();
                        if let Some(effect) = c1_effect(full) {
                            if !oversized && effect.next.is_empty() && !effect.query {
                                visible.push_str(&prefix);
                                visible.push_str(&input[index..end]);
                            } else {
                                visible.push_str(&executed_controls(cursor));
                                visible.push_str(&effect.safe);
                            }
                            c1_introducer = effect.next;
                            index = end;
                            ended = true;
                            break;
                        }
                        cursor = end;
                    }
                }
                if !ended {
                    let unfinished = format!("{prefix}{}", &input[index..]);
                    if oversized || unfinished.len() > MAX_HELD_SEQUENCE_BYTES {
                        if !oversized {
                            visible.push_str(STRING_TERMINATOR);
                        }
                        visible.push_str(&executed_controls(input.len()));
                        return SanitizedChunk {
                            visible_text: visible,
                            pending_control_sequence: format!("{OVERSIZED_SEQUENCE}\x1b["),
                        };
                    }
                    return SanitizedChunk {
                        visible_text: visible,
                        pending_control_sequence: unfinished,
                    };
                }
                continue;
            }

            if matches!(next_byte, b']' | b'P' | b'^' | b'_') {
                let is_osc = next_byte == b']';
                let Some(string_end) =
                    find_string_end(&input, content_start.max(pending_scan_start), is_osc)
                else {
                    let unfinished = format!("{prefix}{}", &input[index..]);
                    if oversized || unfinished.len() > MAX_HELD_SEQUENCE_BYTES {
                        if !oversized {
                            visible.push_str(STRING_TERMINATOR);
                        }
                        let intro = &unfinished[..2.min(unfinished.len())];
                        let tail = if unfinished.ends_with('\x1b') {
                            "\x1b"
                        } else {
                            ""
                        };
                        return SanitizedChunk {
                            visible_text: visible,
                            pending_control_sequence: format!("{OVERSIZED_SEQUENCE}{intro}{tail}"),
                        };
                    }
                    return SanitizedChunk {
                        visible_text: visible,
                        pending_control_sequence: unfinished,
                    };
                };
                let (end, c1) = match string_end {
                    StringEnd::At(end) => (end, None),
                    StringEnd::C1 { end, index, effect } => (end, Some((index, effect))),
                };
                let raw_inner = match &c1 {
                    Some((c1_index, _)) => &input[content_start..*c1_index],
                    None => &input[content_start..end],
                };
                let prefixed_inner = if prefix.len() > 2 {
                    format!("{}{raw_inner}", &prefix[2..])
                } else {
                    raw_inner.to_owned()
                };
                let content = strip_string_terminator(&prefixed_inner);
                let seq = &input[index..end];
                if !oversized
                    && next_byte == b']'
                    && is_osc_palette_query(content)
                    && (seq.ends_with('\x07')
                        || seq.ends_with('\x18')
                        || seq.ends_with('\x1a')
                        || seq.ends_with("\x1b\\"))
                {
                    visible.push_str("\x1b\\");
                    index = end;
                    continue;
                }
                let strip = oversized
                    || (next_byte == b']' && should_strip_osc(content))
                    || (next_byte == b'P' && should_strip_dcs(content));
                match c1 {
                    Some((c1_index, effect))
                        if strip || !effect.next.is_empty() || effect.query =>
                    {
                        if !strip {
                            visible.push_str(&prefix);
                            visible.push_str(&input[index..c1_index]);
                            visible.push('\u{9c}');
                        }
                        visible.push_str(&effect.safe);
                        c1_introducer = effect.next;
                    }
                    _ => {
                        if !strip {
                            visible.push_str(&prefix);
                            visible.push_str(seq);
                        }
                    }
                }
                index = end;
                continue;
            }

            // Regular ESC sequence.
            let Some(esc_end) = find_escape_sequence_end(&input, index + 1) else {
                return SanitizedChunk {
                    visible_text: visible,
                    pending_control_sequence: truncate_held_escape(&input[index..]),
                };
            };
            if next_byte != b'Z' {
                visible.push_str(&input[index..esc_end]);
            }
            index = esc_end;
            continue;
        }

        let next_esc = input[index + ch.len_utf8()..]
            .find('\x1b')
            .map_or(input.len(), |offset| index + ch.len_utf8() + offset);
        visible.push_str(&input[index..next_esc]);
        index = next_esc;
    }

    SanitizedChunk {
        visible_text: visible,
        pending_control_sequence: c1_introducer,
    }
}

/// Returns the first UTF-8 position after `sequence_end` if needed by callers.
pub fn snapshot_sequence_end(state: u32, text: &str) -> usize {
    sequence_end(state, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_terminal_labels_like_upstream() {
        assert_eq!(terminal_label("term-1"), "Terminal 1");
        assert_eq!(
            terminal_label("terminal-12-12345678-1234-1234-1234-1234567890ab"),
            "Terminal 12"
        );
        assert_eq!(terminal_label("setup-1"), "setup-1");
        assert_eq!(wire_label("term-1", true, Some("  python3  ")), "python3");
        assert_eq!(wire_label("term-1", false, Some("python3")), "Terminal 1");
    }

    #[test]
    fn unfinished_queries_resume_across_empty_and_unicode_chunks() {
        let text = "앞\x1b]10;?\x1b\\\x1b[6n끝";
        for (split, _) in text.char_indices() {
            let first = sanitize_history_chunk("", &text[..split]);
            let gap = sanitize_history_chunk(&first.pending_control_sequence, "");
            let last = sanitize_history_chunk(&gap.pending_control_sequence, &text[split..]);
            assert_eq!(
                first.visible_text + &gap.visible_text + &last.visible_text,
                "앞끝"
            );
            assert!(last.pending_control_sequence.is_empty());
        }
    }

    #[test]
    fn strips_terminal_queries_and_preserves_colors_across_chunks() {
        let first = sanitize_history_chunk("", "hi \x1b[31mred\x1b[0m \x1b[6n\x1b[?2004h\x1b[");
        assert_eq!(first.visible_text, "hi \x1b[31mred\x1b[0m \x1b[?2004h");
        assert_eq!(first.pending_control_sequence, "\x1b[");
        let second = sanitize_history_chunk(&first.pending_control_sequence, "c\x1b]10;?\x07done");
        assert_eq!(second.visible_text, "done");
        assert!(second.pending_control_sequence.is_empty());
    }

    #[test]
    fn strips_osc_palette_query_and_dcs_query() {
        let out = sanitize_history_chunk("", "a\x1b]4;1;?\x07b\x1bP$qm\x1b\\c");
        assert_eq!(out.visible_text, "a\x1b\\bc");
    }

    #[test]
    fn neutralizes_inherited_alternate_screen_and_input_modes() {
        let neutralized = neutralize_inherited_history("\x1b[?1049h\x1b[?2004hhello", 100, 8192);
        assert!(neutralized.starts_with("\x1b[?1049h\x1b[?2004hhello\x1b7\x1b[?1049l"));
        assert!(neutralized.ends_with(INHERITED_INPUT_RESET));
        assert_eq!(
            neutralize_inherited_history("plain\n", 100, 8192),
            "plain\n"
        );
    }

    #[test]
    fn snapshot_history_omits_long_osc_when_sequence_state_supported() {
        let long_osc = format!("\x1b]0;{}", "a".repeat(5_000));
        let snap = snapshot_history("abc", &long_osc, true);
        assert_eq!(snap.history, "abc");
        assert!(snap.sequence_state.is_some());
        let legacy = snapshot_history("abc", &long_osc, false);
        assert_eq!(legacy.history, "abc\x1b]");
        assert_eq!(legacy.sequence_state, None);
    }

    #[test]
    fn malformed_escape_before_multibyte_utf8_stays_on_char_boundary() {
        let out = sanitize_history_chunk("", "a\x1béc\x1b 😀ok");
        assert_eq!(out.visible_text, "a\x1béc\x1b 😀ok");
        assert!(out.pending_control_sequence.is_empty());
    }
}

#[cfg(test)]
#[test]
fn fixed_patterns_compile() {
    LazyLock::force(&LONE_SHORT_RGB_SETTER);
    LazyLock::force(&FULL_RGB_SETTER);
    LazyLock::force(&ALT_SCREEN_RE);
    LazyLock::force(&TERMINAL_NUMBER_RE);
}
