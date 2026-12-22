//! `assistantStreaming.ts`: what reaches storage of the assistant's text while it streams.
//!
//! In paragraph mode (the default) a streaming message or reasoning item is delivered at Markdown
//! boundaries, at most every 400 ms, and a snapshot held back that way is delivered whole once
//! its message has been idle for 800 ms. In turn mode no streaming snapshot is stored. Positions
//! are byte offsets: every boundary sits at a line start or after a newline, where UTF-8 and
//! UTF-16 offsets name the same place.

use serde_json::{Value, json};

/// `ASSISTANT_IDLE_FLUSH_MS`.
pub const IDLE_FLUSH_MS: i64 = 800;
/// The least time between two deliveries of one message.
const THROTTLE_MS: i64 = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Turn,
    Paragraph,
}

impl Mode {
    /// `responseStreamingMode`, as the settings of the project resolve it.
    pub fn of(settings: &Value, project_id: &str) -> Self {
        let mode = settings["projectSettingsOverrides"][project_id]["responseStreamingMode"]
            .as_str()
            .or_else(|| settings["responseStreamingMode"].as_str());
        match mode {
            Some("turn") => Self::Turn,
            _ => Self::Paragraph,
        }
    }
}

#[derive(Debug, Clone)]
struct Fence {
    marker: String,
    indent: usize,
    /// A fence opened on a list item line ends with the item, at a line indented less than this.
    min_indent: usize,
}

/// `AssistantTextScan`.
#[derive(Debug, Clone, Default)]
struct Scan {
    text: String,
    /// Start of the partial line; every line before it has been scanned.
    line_start: usize,
    open_fence: Option<Fence>,
    /// `-1` in upstream: no boundary yet.
    boundary: Option<usize>,
    title_awaiting_content: bool,
}

/// `skipIndent`: skips spaces and tabs from `i`, counting columns with 4-column tab stops.
fn skip_indent(line: &[u8], mut i: usize, mut col: usize) -> (usize, usize) {
    while i < line.len() {
        match line[i] {
            b' ' => col += 1,
            b'\t' => col += 4 - (col % 4),
            _ => break,
        }
        i += 1;
    }
    (i, col)
}

fn leading_indent(line: &[u8]) -> usize {
    skip_indent(line, 0, 0).1
}

/// `LIST_MARKER_PATTERN` (`/[-*+]|\d{1,9}[.)]/y`) at `i`: the marker's length.
fn list_marker(line: &[u8], i: usize) -> Option<usize> {
    match line.get(i)? {
        b'-' | b'*' | b'+' => Some(1),
        _ => {
            let digits = line[i..]
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            ((1..=9).contains(&digits) && matches!(line.get(i + digits), Some(b'.' | b')')))
                .then_some(digits + 1)
        }
    }
}

/// `MARKDOWN_FENCE_PATTERN`: the indent's length and the fence marker. A backtick fence's info
/// string cannot hold a backtick.
fn fence(line: &[u8]) -> Option<(usize, String)> {
    let prefix = line
        .iter()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    let rest = &line[prefix..];
    let run = |marker: u8| rest.iter().take_while(|byte| **byte == marker).count();
    let backticks = run(b'`');
    if backticks >= 3 {
        let after = &rest[backticks..];
        let info = after
            .iter()
            .take_while(|byte| !matches!(byte, b'\r' | b'\n'))
            .collect::<Vec<_>>();
        if info.iter().any(|byte| **byte == b'`') {
            return None;
        }
        return Some((prefix, "`".repeat(backticks)));
    }
    let tildes = run(b'~');
    (tildes >= 3).then(|| (prefix, "~".repeat(tildes)))
}

/// `matchListItemFence`: a fence after list markers (`- ```` ```), with its content column.
fn list_item_fence(line: &[u8]) -> Option<(String, usize)> {
    let (mut i, mut col) = skip_indent(line, 0, 0);
    let mut matched = false;
    while let Some(length) = list_marker(line, i) {
        let after_marker = col + length;
        (i, col) = skip_indent(line, i + length, after_marker);
        if col == after_marker || col - after_marker > 4 {
            return None;
        }
        matched = true;
    }
    if !matched {
        return None;
    }
    let (_, marker) = fence(&line[i..])?;
    // The fence must start right at `i`: its pattern allows leading blanks, which `skipIndent`
    // already consumed.
    Some((marker, col))
}

fn is_blank(line: &[u8]) -> bool {
    line.iter().all(|byte| matches!(byte, b' ' | b'\t'))
}

/// `LIST_ITEM_START_PATTERN`: `^[ \t]*(?:[-*+]|\d{1,9}[.)])[ \t]`.
fn list_item_start(line: &[u8]) -> bool {
    let i = line
        .iter()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    list_marker(line, i).is_some_and(|length| matches!(line.get(i + length), Some(b' ' | b'\t')))
}

/// `#{1,6}(?:[ \t]|$)` at the start of `line`.
fn atx_heading(line: &[u8]) -> bool {
    let hashes = line.iter().take_while(|byte| **byte == b'#').count();
    (1..=6).contains(&hashes) && matches!(line.get(hashes), None | Some(b' ' | b'\t'))
}

/// `SECTION_TITLE_PATTERN`: a heading, or a whole line in bold, after up to three spaces.
fn section_title(line: &[u8]) -> bool {
    let spaces = line
        .iter()
        .take(3)
        .take_while(|byte| **byte == b' ')
        .count();
    let line = &line[spaces..];
    if atx_heading(line) {
        return true;
    }
    let Some(body) = line.strip_prefix(b"**") else {
        return false;
    };
    let bold = |content: &[u8]| {
        !content.is_empty()
            && !content.ends_with(b"*")
            && !content.windows(2).any(|pair| pair == b"**")
    };
    body.strip_suffix(b"**").is_some_and(bold) || body.strip_suffix(b"**:").is_some_and(bold)
}

/// `trimLineEnd`.
fn trim_line_end(text: &[u8], start: usize, mut end: usize) -> &[u8] {
    while end > start && matches!(text[end - 1], b' ' | b'\t' | b'\r') {
        end -= 1;
    }
    &text[start..end]
}

/// `advanceScan`: scans the terminated lines of `text`, resuming after `previous` when `text`
/// extends it.
fn advance_scan(previous: &Scan, text: &str) -> Scan {
    let resumed = text.starts_with(&previous.text);
    let empty = Scan::default();
    let base = if resumed { previous } else { &empty };
    let mut open_fence = base.open_fence.clone();
    let mut boundary = base.boundary;
    let mut line_start = base.line_start;
    let mut title_awaiting_content = base.title_awaiting_content;
    let bytes = text.as_bytes();
    let mut search_from = if resumed { previous.text.len() } else { 0 };
    if resumed
        && search_from > 0
        && bytes.get(search_from - 1) == Some(&b'\r')
        && bytes.get(search_from) == Some(&b'\n')
    {
        if boundary == Some(line_start) {
            boundary = Some(line_start + 1);
        }
        search_from += 1;
        line_start = search_from;
    }
    while let Some(offset) = bytes[search_from..]
        .iter()
        .position(|byte| matches!(byte, b'\n' | b'\r'))
    {
        let mut newline = search_from + offset;
        let line = trim_line_end(bytes, line_start, newline);
        if bytes[newline] == b'\r' && bytes.get(newline + 1) == Some(&b'\n') {
            newline += 1;
        }
        if let Some(fence) = &open_fence
            && fence.min_indent > 0
            && !line.is_empty()
            && leading_indent(line) < fence.min_indent
        {
            open_fence = None;
        }
        if open_fence.is_none()
            && line_start > 0
            && !title_awaiting_content
            && list_item_start(line)
        {
            boundary = Some(line_start);
        }
        let fence_match = fence(line);
        let list_fence = if open_fence.is_none() && fence_match.is_none() {
            list_item_fence(line)
        } else {
            None
        };
        if let Some((prefix, marker)) = fence_match {
            let indent = leading_indent(&line[..prefix]);
            match &open_fence {
                None => {
                    open_fence = Some(Fence {
                        marker,
                        indent,
                        min_indent: 0,
                    });
                    title_awaiting_content = false;
                }
                Some(open)
                    if marker.as_bytes()[0] == open.marker.as_bytes()[0]
                        && marker.len() >= open.marker.len()
                        && indent <= open.indent + 3
                        && line.len() == prefix + marker.len() =>
                {
                    // CommonMark: a closing fence carries no info string.
                    open_fence = None;
                    boundary = Some(newline + 1);
                }
                Some(_) => {}
            }
        } else if let Some((marker, indent)) = list_fence {
            open_fence = Some(Fence {
                marker,
                indent,
                min_indent: indent,
            });
            title_awaiting_content = false;
        } else if open_fence.is_none() && is_blank(line) && line_start > 0 {
            if !title_awaiting_content {
                boundary = Some(newline + 1);
            }
        } else if open_fence.is_none() {
            if line_start > 0 && !title_awaiting_content && atx_heading(line) {
                boundary = Some(line_start);
            }
            title_awaiting_content = section_title(line);
        }
        line_start = newline + 1;
        search_from = line_start;
    }
    Scan {
        text: text.to_owned(),
        line_start,
        open_fence,
        boundary,
        title_awaiting_content,
    }
}

/// `PARTIAL_LIST_ITEM_START_PATTERN` at `at`: `[ \t]*(?:[-*+]|\d{1,9}[.)])[ \t][ \t\r]*[^ \t\r]`.
fn partial_list_item_start(text: &[u8], at: usize) -> bool {
    let i = at
        + text[at..]
            .iter()
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count();
    let Some(length) = list_marker(text, i) else {
        return false;
    };
    let mut j = i + length;
    if !matches!(text.get(j), Some(b' ' | b'\t')) {
        return false;
    }
    j += 1;
    j += text[j..]
        .iter()
        .take_while(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
        .count();
    j < text.len()
}

/// `readyBoundary`: the partial line's list item start is checked here, not kept in the scan.
fn ready_boundary(scan: &Scan) -> Option<usize> {
    if scan.open_fence.is_none()
        && scan.line_start > 0
        && !scan.title_awaiting_content
        && partial_list_item_start(scan.text.as_bytes(), scan.line_start)
    {
        return Some(scan.line_start);
    }
    scan.boundary
}

/// The streamed text of an adapter event: an assistant message or an assistant or reasoning item.
fn streamed(event: &Value) -> Option<&Value> {
    match event["type"].as_str()? {
        "message.updated" if event["message"]["role"] == "assistant" => Some(&event["message"]),
        "turn_item.updated"
            if matches!(
                event["turnItem"]["type"].as_str(),
                Some("assistant_message" | "reasoning")
            ) =>
        {
            Some(&event["turnItem"])
        }
        _ => None,
    }
}

fn with_text(event: &Value, text: &str) -> Value {
    let mut event = event.clone();
    match event["type"].as_str() {
        Some("message.updated") => event["message"]["text"] = json!(text),
        Some("turn_item.updated") => event["turnItem"]["text"] = json!(text),
        _ => {}
    }
    event
}

#[derive(Debug, Clone)]
struct Track {
    /// What was delivered.
    text: String,
    at: i64,
    /// The latest snapshot whose text has not all been delivered yet.
    held: Option<Value>,
    due_at: i64,
    scan: Scan,
}

/// `makeAssistantStreamingFilter`. Tracks keep upstream's `Map` order, so idle flushes come out
/// in the order upstream's do.
pub struct Filter {
    mode: Mode,
    tracks: Vec<(String, Track)>,
}

impl Filter {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            tracks: Vec::new(),
        }
    }

    fn get(&self, key: &str) -> Option<&Track> {
        self.tracks
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, track)| track)
    }

    fn set(&mut self, key: String, track: Track) {
        match self.tracks.iter_mut().find(|(k, _)| *k == key) {
            Some((_, existing)) => *existing = track,
            None => self.tracks.push((key, track)),
        }
    }

    /// The event as it should be stored, or `None` to store nothing now.
    pub fn filter(&mut self, event: &Value, now: i64) -> Option<Value> {
        if event["type"] == "node.updated"
            && event["node"]["kind"] == "assistant_message"
            && event["node"]["status"] == "running"
        {
            return None;
        }
        let Some(message) = streamed(event).cloned() else {
            return Some(event.clone());
        };
        let key = format!(
            "{}:{}",
            event["type"].as_str().unwrap_or_default(),
            message["id"].as_str().unwrap_or_default()
        );
        if message["streaming"] != true {
            self.tracks.retain(|(k, _)| *k != key);
            return Some(event.clone());
        }
        if self.mode == Mode::Turn {
            return None;
        }
        let text = message["text"].as_str().unwrap_or_default();
        let previous = self.get(&key).cloned();
        let delivered = previous
            .as_ref()
            .map(|track| track.text.clone())
            .unwrap_or_default();
        let hold = |filter: &mut Self, scan: Scan| {
            filter.set(
                key.clone(),
                Track {
                    text: delivered.clone(),
                    at: previous.as_ref().map_or(i64::MIN, |track| track.at),
                    held: (text != delivered).then(|| event.clone()),
                    due_at: now + IDLE_FLUSH_MS,
                    scan,
                },
            );
            None
        };
        if let Some(previous) = &previous
            && previous.at != i64::MIN
            && now - previous.at < THROTTLE_MS
        {
            return hold(self, previous.scan.clone());
        }
        let scan = advance_scan(
            previous
                .as_ref()
                .map(|track| &track.scan)
                .unwrap_or(&Scan::default()),
            text,
        );
        let ready = ready_boundary(&scan)
            .map_or("", |boundary| &text[..boundary])
            .to_owned();
        // An idle delivery may already show more than the next boundary; never shrink it.
        if delivered.starts_with(&ready) {
            return hold(self, scan);
        }
        self.set(
            key,
            Track {
                text: ready.clone(),
                at: now,
                held: (ready != text).then(|| event.clone()),
                due_at: now + IDLE_FLUSH_MS,
                scan,
            },
        );
        Some(with_text(event, &ready))
    }

    /// `nextIdleFlushAt`: the earliest deadline of a held snapshot.
    pub fn next_idle_flush_at(&self) -> Option<i64> {
        self.tracks
            .iter()
            .filter(|(_, track)| track.held.is_some())
            .map(|(_, track)| track.due_at)
            .min()
    }

    /// `takeIdleFlushes`: the held snapshots due by `now`, counted as delivered.
    pub fn take_idle_flushes(&mut self, now: i64) -> Vec<Value> {
        let mut due = Vec::new();
        for (_, track) in &mut self.tracks {
            let Some(event) = track.held.clone() else {
                continue;
            };
            if track.due_at > now {
                continue;
            }
            track.text = streamed(&event)
                .and_then(|message| message["text"].as_str())
                .map_or_else(|| track.text.clone(), str::to_owned);
            track.at = now;
            track.held = None;
            track.due_at = now;
            due.push(event);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(text: &str) -> Value {
        json!({
            "type": "message.updated",
            "message": { "id": "m", "role": "assistant", "text": text, "streaming": true },
        })
    }

    fn delivered(event: Option<Value>) -> Option<String> {
        event.map(|event| event["message"]["text"].as_str().unwrap().to_owned())
    }

    #[test]
    fn paragraphs_are_delivered_at_their_boundaries_and_throttled() {
        let mut filter = Filter::new(Mode::Paragraph);
        assert_eq!(delivered(filter.filter(&snapshot("One line"), 0)), None);
        assert_eq!(
            delivered(filter.filter(&snapshot("One line\n\nTwo"), 500)),
            Some("One line\n\n".to_owned())
        );
        // Within 400 ms the next boundary waits.
        assert_eq!(
            delivered(filter.filter(&snapshot("One line\n\nTwo\n\nThree"), 600)),
            None
        );
        assert_eq!(filter.next_idle_flush_at(), Some(600 + IDLE_FLUSH_MS));
        let flushed = filter.take_idle_flushes(600 + IDLE_FLUSH_MS);
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0]["message"]["text"], "One line\n\nTwo\n\nThree");
    }

    #[test]
    fn a_heading_waits_for_its_content_and_a_fence_for_its_end() {
        let mut filter = Filter::new(Mode::Paragraph);
        assert_eq!(
            delivered(filter.filter(&snapshot("Intro\n\n## Title\n"), 0)),
            Some("Intro\n\n".to_owned())
        );
        let mut filter = Filter::new(Mode::Paragraph);
        assert_eq!(
            delivered(filter.filter(&snapshot("```rust\nfn main() {}\n\n"), 0)),
            None
        );
        assert_eq!(
            delivered(filter.filter(&snapshot("```rust\nfn main() {}\n\n```\nAfter"), 500)),
            Some("```rust\nfn main() {}\n\n```\n".to_owned())
        );
    }

    #[test]
    fn turn_mode_stores_no_streaming_snapshot_but_the_final_message() {
        let mut filter = Filter::new(Mode::Turn);
        assert!(filter.filter(&snapshot("Partial\n\n"), 0).is_none());
        let mut done = snapshot("Partial\n\nDone");
        done["message"]["streaming"] = json!(false);
        assert!(filter.filter(&done, 10).is_some());
        let node =
            json!({ "type": "node.updated", "node": { "kind": "tool_call", "status": "running" } });
        assert_eq!(filter.filter(&node, 20), Some(node));
    }
}
