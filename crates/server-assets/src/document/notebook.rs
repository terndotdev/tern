//! Jupyter notebook (`.ipynb`) extractor and terminal output stream helper, ported from
//! `upstream/apps/server/src/provider/documentTextWorker.ts`,
//! `upstream/packages/shared/src/notebookOutput.ts`, and
//! `upstream/packages/shared/src/terminalOutput.ts`.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::AtomicBool;

use regex::Regex;
use serde_json::Value;
use tern_server_wire::vt::strip_vt_control_characters;
use unicode_width::UnicodeWidthChar;

use super::xml::{ExtractError, check_cancelled};
use super::{Sink, TextPart};

#[expect(
    clippy::expect_used,
    reason = "the fixed erase pattern matches two literal CSI forms and a digit and semicolon class"
)]
static ERASE_IN_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:\x1b\[|\u{009b})[\d;]*K").expect("valid erase in line regex"));
#[expect(
    clippy::expect_used,
    reason = "Mark and Default_Ignorable_Code_Point are supported Unicode properties"
)]
static ZERO_WIDTH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\p{Mark}\p{Default_Ignorable_Code_Point}]").expect("valid zero width regex")
});
fn char_width(ch: char) -> usize {
    if ch.is_ascii() {
        return 1;
    }
    let mut buf = [0u8; 4];
    if ZERO_WIDTH.is_match(ch.encode_utf8(&mut buf)) {
        return 0;
    }
    UnicodeWidthChar::width(ch).unwrap_or(1)
}

fn text_width(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.chars().map(char_width).sum()
}

fn slice_plain_columns(text: &str, start: usize, end: usize) -> String {
    if text.is_ascii() {
        let s = start.min(text.len());
        let e = end.min(text.len());
        return if s < e {
            text[s..e].to_owned()
        } else {
            String::new()
        };
    }
    let mut out = String::new();
    let mut col = 0usize;
    let mut base = 0usize;
    let mut base_end = 0usize;
    for ch in text.chars() {
        let width = char_width(ch);
        if width > 0 {
            base = col;
            base_end = col + width;
        }
        if width == 0 {
            if base >= start && base < end && base_end <= end {
                out.push(ch);
            }
        } else if col < end && col + width > start {
            if col >= start && col + width <= end {
                out.push(ch);
            } else {
                let spaces = end.min(col + width) - start.max(col);
                for _ in 0..spaces {
                    out.push(' ');
                }
            }
        }
        col += width;
    }
    out
}

fn last_frame(line: &str) -> String {
    let mut frames: Vec<&str> = line.split('\r').collect();
    let mut row = frames.pop().unwrap_or("").to_owned();
    if frames.is_empty() {
        return row;
    }
    let mut width = text_width(&row);
    for frame in frames.into_iter().rev() {
        let frame_width = text_width(frame);
        if frame_width <= width {
            continue;
        }
        row.push_str(&slice_plain_columns(frame, width, frame_width));
        width = frame_width;
    }
    row
}

fn collapse_redraws(text: &str) -> String {
    let has_bare_cr = text
        .as_bytes()
        .windows(2)
        .any(|w| w[0] == b'\r' && w[1] != b'\n')
        || text.ends_with('\r');
    if !has_bare_cr {
        return text.to_owned();
    }
    text.replace("\r\n", "\n")
        .split('\n')
        .map(last_frame)
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_string_introducer(ch: char) -> bool {
    matches!(ch, ']' | 'P' | 'X' | '_' | '^')
}

fn escape_length_bytes(line: &str, start: usize) -> Option<usize> {
    let rest = &line[start..];
    let mut chars = rest.char_indices();
    chars.next()?; // ESC
    let (_, next) = chars.next()?;
    if next == '\x1b' {
        return Some(1);
    }
    if next == '[' {
        for (off, ch) in chars {
            let code = ch as u32;
            if code == 0x1b {
                return Some(off);
            }
            if code == 0x18 || code == 0x1a || (0x40..=0x7e).contains(&code) || code >= 0x80 {
                return Some(off + ch.len_utf8());
            }
        }
        return None;
    }
    if is_string_introducer(next) {
        let mut iter = chars.peekable();
        while let Some((off, ch)) = iter.next() {
            if next == ']' && ch == '\x07' {
                return Some(off + 1);
            }
            if matches!(ch, '\x18' | '\x1a' | '\u{009c}') {
                return Some(off + ch.len_utf8());
            }
            if ch == '\n' {
                return Some(off);
            }
            if ch == '\x1b' {
                let (_, after) = iter.peek()?;
                return Some(if *after == '\\' { off + 2 } else { off });
            }
        }
        return None;
    }
    let mut cursor_off = 1usize;
    let mut had_intermediates = false;
    for (off, ch) in rest[1..].char_indices() {
        let abs_off = 1 + off;
        let code = ch as u32;
        if (0x20..=0x2f).contains(&code) {
            had_intermediates = true;
            cursor_off = abs_off + ch.len_utf8();
            continue;
        }
        if had_intermediates && !(0x30..=0x7e).contains(&code) {
            return Some(abs_off);
        }
        return Some(abs_off + ch.len_utf8());
    }
    let _ = cursor_off;
    None
}

fn replay_line_edits(line: &str) -> Option<String> {
    let mut columns: Vec<u32> = Vec::new();
    let mut prefixes: HashMap<usize, String> = HashMap::new();
    let mut suffixes: HashMap<usize, String> = HashMap::new();
    let mut base: Option<usize> = None;
    let mut wrote_prefix = false;
    let mut length: usize = 0;
    let mut col: usize = 0;
    let mut saved_col: Option<usize> = None;
    let mut plain_parts: Option<Vec<&str>> = Some(Vec::new());
    let mut plain_start: usize = 0;
    let mut erase_budget: i64 = (4 * line.encode_utf16().count()) as i64;
    let line_utf16_len = line.encode_utf16().count();

    let clear_boundary = |at: usize, columns: &mut [u32], suffixes: &mut HashMap<usize, String>| {
        if columns.get(at) == Some(&1) && at > 0 {
            suffixes.remove(&(at - 1));
            columns[at - 1] = 0;
            columns[at] = 0;
        }
    };

    let bytes = line.as_bytes();
    let mut index: usize = 0;
    while index < line.len() {
        let ch = line.get(index..)?.chars().next()?;
        let point = ch as u32;
        if point == 0x1b || (0x80..=0x9f).contains(&point) {
            let start = index;
            // Try CSI: ESC [ or U+009B followed by [0-?]* [ -/]* [@-~]
            let csi_body_start = if point == 0x1b && bytes.get(index + 1) == Some(&b'[') {
                Some(index + 2)
            } else if point == 0x9b {
                Some(index + ch.len_utf8())
            } else {
                None
            };
            if let Some(body) = csi_body_start {
                let mut cur = body;
                while cur < bytes.len() && (0x30..=0x3f).contains(&bytes[cur]) {
                    cur += 1;
                }
                let params_end = cur;
                while cur < bytes.len() && (0x20..=0x2f).contains(&bytes[cur]) {
                    cur += 1;
                }
                let inter_end = cur;
                if cur < bytes.len() && (0x40..=0x7e).contains(&bytes[cur]) {
                    let command = bytes[cur] as char;
                    let params = &line[body..params_end];
                    let has_inter = inter_end > params_end;
                    index = cur + 1;
                    if let Some(parts) = plain_parts.as_mut()
                        && start > plain_start
                    {
                        parts.push(&line[plain_start..start]);
                    }
                    plain_start = index;
                    if has_inter || !params.bytes().all(|b| b.is_ascii_digit() || b == b';') {
                        continue;
                    }
                    let mut nums = params.split(';').take(2);
                    let first = nums
                        .next()
                        .and_then(|s| {
                            if s.is_empty() {
                                Some(0)
                            } else {
                                s.parse::<usize>().ok()
                            }
                        })
                        .unwrap_or(0);
                    let second = nums
                        .next()
                        .and_then(|s| {
                            if s.is_empty() {
                                Some(0)
                            } else {
                                s.parse::<usize>().ok()
                            }
                        })
                        .unwrap_or(0);
                    let distance = first.max(1);
                    if command == 'K' && first <= 2 {
                        plain_parts = None;
                        base = None;
                        wrote_prefix = false;
                        if first == 2 {
                            erase_budget -= length as i64;
                            if erase_budget < 0 {
                                return None;
                            }
                            // A zero-width prefix can extend the line past the allocated cells.
                            let end = length.min(columns.len());
                            columns[..end].fill(0);
                            length = 0;
                            prefixes.clear();
                            suffixes.clear();
                        } else {
                            let boundary = length.min(if first == 0 { col } else { col + 1 });
                            let s = if first == 0 { boundary } else { 0 };
                            let e = if first == 0 { length } else { boundary };
                            if first == 0 {
                                prefixes.remove(&e);
                            }
                            if s != e {
                                erase_budget -= (e - s) as i64;
                                if erase_budget < 0 {
                                    return None;
                                }
                                clear_boundary(boundary, &mut columns, &mut suffixes);
                                let end = e.min(columns.len());
                                columns[s.min(end)..end].fill(0);
                                if !prefixes.is_empty() || !suffixes.is_empty() {
                                    for at in s..e {
                                        prefixes.remove(&at);
                                        suffixes.remove(&at);
                                    }
                                }
                                if first == 0 {
                                    length = boundary;
                                }
                            }
                        }
                    } else if command == 's' {
                        saved_col = Some(col);
                    } else if command == 'u' {
                        if let Some(sc) = saved_col {
                            base = None;
                            wrote_prefix = false;
                            col = sc;
                        }
                    } else if matches!(command, 'E' | 'F') {
                        base = None;
                        wrote_prefix = false;
                        col = 0;
                    } else if matches!(command, 'C' | 'D' | 'G' | 'H' | 'f') {
                        let next = match command {
                            'C' => col.saturating_add(distance),
                            'D' => col.saturating_sub(distance),
                            'G' => distance - 1,
                            _ => second.max(1) - 1,
                        };
                        let cap = length.max(line_utf16_len);
                        base = None;
                        wrote_prefix = false;
                        col = next.min(cap);
                    }
                    continue;
                }
            }
            let esc = point == 0x1b;
            let introducer = if esc {
                line[index + 1..].chars().next()
            } else {
                None
            };
            let osc = point == 0x9d || (esc && introducer == Some(']'));
            if osc
                || matches!(point, 0x90 | 0x98 | 0x9e | 0x9f)
                || (esc && introducer.is_some_and(is_string_introducer))
            {
                let search_from = index + if esc { 2 } else { ch.len_utf8() };
                let mut cur = search_from;
                let mut found_end = line.len();
                while cur < line.len() {
                    let c = line.get(cur..)?.chars().next()?;
                    if c == '\x1b' {
                        if line.as_bytes().get(cur + 1) == Some(&b'\\') {
                            found_end = cur + 2;
                        } else {
                            found_end = cur;
                        }
                        break;
                    }
                    if c == '\u{009c}' || c == '\x18' || c == '\x1a' || (osc && c == '\x07') {
                        found_end = cur + c.len_utf8();
                        break;
                    }
                    cur += c.len_utf8();
                }
                index = found_end;
            } else if esc {
                if introducer == Some('7') {
                    saved_col = Some(col);
                } else if introducer == Some('8')
                    && let Some(sc) = saved_col
                {
                    base = None;
                    wrote_prefix = false;
                    col = sc;
                }
                index = match escape_length_bytes(line, index) {
                    Some(sz) => index + sz,
                    None => line.len(),
                };
            } else {
                index += ch.len_utf8();
            }
            if let Some(parts) = plain_parts.as_mut()
                && start > plain_start
            {
                parts.push(&line[plain_start..start]);
            }
            plain_start = index;
            continue;
        }
        index += ch.len_utf8();
        if point < 0x20 && point != 0x09 {
            base = None;
            wrote_prefix = false;
            if point == 0x0d {
                col = 0;
            } else if point == 0x08 {
                col = col.saturating_sub(1);
            }
            continue;
        }
        if point == 0x7f {
            continue;
        }
        let width = char_width(ch);
        if width == 0 {
            if let Some(b) = base {
                suffixes.entry(b).or_default().push(ch);
            } else {
                prefixes.entry(col).or_default().push(ch);
                wrote_prefix = true;
                length = length.max(col);
            }
            continue;
        }
        let end = col + width;
        if end > columns.len() {
            columns.resize(end.max(columns.len() * 2).max(32), 0);
        }
        clear_boundary(col, &mut columns, &mut suffixes);
        if columns.get(end) == Some(&1) {
            columns[end] = 0;
        }
        if !wrote_prefix {
            prefixes.remove(&col);
        }
        suffixes.remove(&col);
        columns[col] = point + 2;
        if width == 2 {
            columns[col + 1] = 1;
            prefixes.remove(&(col + 1));
            suffixes.remove(&(col + 1));
        }
        base = Some(col);
        wrote_prefix = false;
        col = end;
        length = length.max(end);
    }

    if let Some(mut parts) = plain_parts {
        parts.push(&line[plain_start..]);
        return Some(parts.concat());
    }

    let mut out = String::new();
    for at in 0..length {
        if let Some(p) = prefixes.get(&at) {
            out.push_str(p);
        }
        match columns.get(at).copied().unwrap_or(0) {
            0 => out.push(' '),
            1 => {}
            encoded => {
                if let Some(c) = char::from_u32(encoded - 2) {
                    out.push(c);
                }
            }
        }
        if let Some(s) = suffixes.get(&at) {
            out.push_str(s);
        }
    }
    if let Some(p) = prefixes.get(&length) {
        out.push_str(p);
    }
    Some(out)
}

fn notebook_stream_text(text: &str) -> String {
    if !ERASE_IN_LINE.is_match(text) {
        return collapse_redraws(&strip_vt_control_characters(text));
    }
    let mut out = String::with_capacity(text.len());
    let mut start = 0usize;
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i <= bytes.len() {
        let sep_len = if i == bytes.len() {
            0
        } else if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            2
        } else if bytes[i] == b'\n' {
            1
        } else {
            i += 1;
            continue;
        };
        let line = &text[start..i];
        if ERASE_IN_LINE.is_match(line) {
            match replay_line_edits(line) {
                Some(replayed) => out.push_str(&replayed),
                None => out.push_str(&strip_vt_control_characters(line)),
            }
        } else {
            out.push_str(&strip_vt_control_characters(line));
        }
        if sep_len > 0 {
            out.push_str(&text[i..i + sep_len]);
            i += sep_len;
            start = i;
        } else {
            break;
        }
    }
    collapse_redraws(&out)
}

fn collect_lines(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .concat(),
        _ => String::new(),
    }
}

fn output_text(value: Option<&Value>, stream: bool) -> String {
    let text = collect_lines(value);
    if stream {
        notebook_stream_text(&text)
    } else {
        strip_vt_control_characters(&text)
    }
}

fn has_notebook_output_text(s: &str) -> bool {
    s.chars().any(|c| !c.is_whitespace() && c != '\0')
}

enum OutputGroup<'a> {
    Stream(String),
    Other(&'a Value),
}

fn notebook_output_groups(outputs: &[Value]) -> Vec<OutputGroup<'_>> {
    let mut groups = Vec::new();
    let mut stream_name: Option<&str> = None;
    let mut chunks = String::new();
    for output in outputs {
        let stream = output.as_object().and_then(|obj| {
            if obj.get("output_type").and_then(Value::as_str) != Some("stream") {
                return None;
            }
            let name = obj.get("name").and_then(Value::as_str)?;
            if name != "stdout" && name != "stderr" {
                return None;
            }
            let text = obj.get("text")?;
            if !text.is_string() && !text.is_array() {
                return None;
            }
            if obj.contains_key("data") {
                return None;
            }
            Some((name, text))
        });
        let next_name = stream.map(|(n, _)| n);
        if stream_name.is_some() && stream_name != next_name {
            groups.push(OutputGroup::Stream(std::mem::take(&mut chunks)));
        }
        stream_name = next_name;
        if let Some((_, text)) = stream {
            chunks.push_str(&collect_lines(Some(text)));
        } else {
            groups.push(OutputGroup::Other(output));
        }
    }
    if stream_name.is_some() {
        groups.push(OutputGroup::Stream(chunks));
    }
    groups
}

pub fn extract_notebook(
    source: &str,
    sink: &mut Sink,
    cancelled: &AtomicBool,
) -> Result<(), ExtractError> {
    let trimmed = source.strip_prefix('\u{feff}').unwrap_or(source);
    let book: Value =
        serde_json::from_str(trimmed).map_err(|err| ExtractError::Message(err.to_string()))?;
    let cells = book
        .as_object()
        .and_then(|obj| obj.get("cells"))
        .and_then(Value::as_array)
        .ok_or_else(|| ExtractError::Message("Invalid notebook".into()))?;
    for (index, cell) in cells.iter().enumerate() {
        check_cancelled(cancelled)?;
        if index >= 10_000 {
            return Err(ExtractError::Truncation("Notebook cell limit"));
        }
        let Some(cell_obj) = cell.as_object() else {
            continue;
        };
        let cell_type = cell_obj.get("cell_type").and_then(Value::as_str);
        let kind = match cell_type {
            Some("code") => "code",
            Some("raw") => "raw",
            _ => "markdown",
        };
        sink.push(TextPart::Str(&format!("## Cell {} ({kind})\n", index + 1)))?;
        if let Some(src) = cell_obj.get("source") {
            match src {
                Value::String(s) => sink.push(TextPart::Str(s))?,
                Value::Array(lines) => {
                    for line in lines {
                        if let Some(s) = line.as_str() {
                            sink.push(TextPart::Str(s))?;
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(outputs) = cell_obj.get("outputs").and_then(Value::as_array) {
            sink.begin_notebook_output();
            for group in notebook_output_groups(outputs) {
                match group {
                    OutputGroup::Stream(text) => {
                        let rendered = notebook_stream_text(&text);
                        sink.push_notebook_output(&rendered)?;
                        sink.push_notebook_output("\n")?;
                    }
                    OutputGroup::Other(output) => {
                        let Some(obj) = output.as_object() else {
                            continue;
                        };
                        if let Some(text) = obj.get("text") {
                            let is_stream =
                                obj.get("output_type").and_then(Value::as_str) == Some("stream");
                            sink.push_notebook_output(&output_text(Some(text), is_stream))?;
                        } else if let Some(data) = obj.get("data").and_then(Value::as_object)
                            && (data.contains_key("text/plain")
                                || data.contains_key("text/markdown"))
                        {
                            let plain = output_text(data.get("text/plain"), false);
                            if data.contains_key("text/markdown")
                                && !has_notebook_output_text(&plain)
                            {
                                sink.push_notebook_output(&output_text(
                                    data.get("text/markdown"),
                                    false,
                                ))?;
                            } else {
                                sink.push_notebook_output(&plain)?;
                            }
                        } else if obj.get("output_type").and_then(Value::as_str) == Some("error") {
                            let name = output_text(obj.get("ename"), false);
                            let value = output_text(obj.get("evalue"), false);
                            let combined = format!("{name}{value}");
                            if has_notebook_output_text(&combined) {
                                sink.push_notebook_output(&name)?;
                                if obj.contains_key("evalue") {
                                    sink.push_notebook_output(&format!(": {value}"))?;
                                }
                            } else {
                                sink.push_notebook_output(&combined)?;
                            }
                            sink.push_notebook_output("\n")?;
                            if let Some(tb) = obj.get("traceback") {
                                match tb {
                                    Value::String(s) => {
                                        sink.push_notebook_output(&strip_vt_control_characters(s))?;
                                        sink.push_notebook_output("\n")?;
                                    }
                                    Value::Array(lines) => {
                                        for line in lines {
                                            if let Some(s) = line.as_str() {
                                                sink.push_notebook_output(
                                                    &strip_vt_control_characters(s),
                                                )?;
                                                sink.push_notebook_output("\n")?;
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        sink.push_notebook_output("\n")?;
                    }
                }
            }
            sink.end_notebook_output();
        }
        sink.push(TextPart::Str("\n\n"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erase_after_a_zero_width_prefix_in_unwritten_columns() {
        for erase in ["2K", "K"] {
            let line = format!("\x1b[4G\u{301}\r\x1b[{erase}\rOK");
            assert_eq!(replay_line_edits(&line).unwrap().trim_end(), "OK");
        }
        assert_eq!(
            replay_line_edits("\x1b[4G\u{301}\x1b[1K\rOK")
                .unwrap()
                .trim_end(),
            "OK \u{301}"
        );
    }

    #[test]
    fn huge_cursor_moves_stay_inside_the_line() {
        let line = format!("a\x1b[{}C\x1b[2K\rOK", isize::MAX);
        assert_eq!(replay_line_edits(&line).as_deref(), Some("OK"));
    }
}

#[cfg(test)]
#[test]
fn fixed_patterns_compile() {
    LazyLock::force(&ERASE_IN_LINE);
    LazyLock::force(&ZERO_WIDTH);
}
