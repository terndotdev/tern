//! The context links in a user message's text, such as
//! `![shot.png](tern-context://v1/image/image_1)` for an image it carries,
//! which the conversation shows as chips and the composer recalls as their
//! labels.
//!
//! Ported from `collectComposerContextReferences` and
//! `sanitizeComposerContextLabel` in
//! `upstream/packages/shared/src/composerContextReferences.ts`.

use std::ops::Range;

use tern_core::label_text::composed;
use tern_protocol::context_links;
use unicode_segmentation::UnicodeSegmentation as _;

/// The longest label a link may have, in characters.
const MAX_LINK_LABEL: usize = 512;
/// The longest href after its prefix, in characters.
const MAX_HREF: usize = 200;
/// The longest label shown, in characters.
const MAX_LABEL: usize = 200;
/// A context link in the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference<'a> {
    pub kind: &'a str,
    pub context_id: &'a str,
    /// Its label, cleaned as upstream cleans it.
    pub label: String,
    /// Where the link is in the text, with an image's `!`.
    pub range: Range<usize>,
}

/// The context links in `text`, in order. A link in a fenced code block
/// that is closed stays text.
pub fn references(text: &str) -> Vec<Reference<'_>> {
    let mut found = Vec::new();
    if !context_links::contains(text) {
        return found;
    }
    let fences = fenced_code(text);
    let mut from = 0;
    while let Some((at, marker_len)) = context_links::find(&text[from..]) {
        let marker = from + at;
        from = marker + 1;
        // The label runs back to its `[`, with no bracket or line break in it.
        let Some(open) = text[..marker].rfind(['[', ']', '\n']) else {
            continue;
        };
        if text.as_bytes()[open] != b'[' {
            continue;
        }
        let label = &text[open + 1..marker];
        if label.chars().count() > MAX_LINK_LABEL {
            continue;
        }
        let path_start = marker + marker_len;
        let rest = &text[path_start..];
        let Some(close) = rest.find(|c: char| c == ')' || c.is_whitespace()) else {
            continue;
        };
        if !rest[close..].starts_with(')') {
            continue;
        }
        let path = &rest[..close];
        let length = path.chars().count();
        if length == 0 || length > MAX_HREF {
            continue;
        }
        let end = path_start + close + 1;
        let start = if open > 0 && text.as_bytes()[open - 1] == b'!' {
            open - 1
        } else {
            open
        };
        if fences
            .iter()
            .any(|fence| start < fence.end && end > fence.start)
        {
            continue;
        }
        let Some((kind, context_id)) = parse_href(path) else {
            continue;
        };
        found.push(Reference {
            kind,
            context_id,
            label: clean_label(label, kind),
            range: start..end,
        });
        from = end;
    }
    found
}

/// The kind and id an href names after its prefix, as `image/image_1`.
fn parse_href(path: &str) -> Option<(&str, &str)> {
    let (kind, id) = path.split_once('/')?;
    let kind_ok = kind.len() <= 40
        && kind.starts_with(|c: char| c.is_ascii_lowercase())
        && kind
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    let id_ok = (1..=128).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    (kind_ok && id_ok).then_some((kind, id))
}

/// A label with no brackets, backslashes or line breaks, its spaces
/// collapsed, composed, at most 200 characters as people count them, or the
/// kind for an empty one.
fn clean_label(label: &str, kind: &str) -> String {
    let spaced: String = label
        .chars()
        .map(|c| match c {
            '[' | ']' | '\\' | '\r' | '\n' => ' ',
            c => c,
        })
        .collect();
    let collapsed = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned: String = composed(&collapsed)
        .graphemes(true)
        .take(MAX_LABEL)
        .collect();
    if cleaned.is_empty() {
        kind.to_owned()
    } else {
        cleaned
    }
}

/// Where the closed fenced code blocks of `text` are. One left open would
/// run to the end and hide the chips after it, so it does not count.
fn fenced_code(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    if !text.contains("```") && !text.contains("~~~") {
        return ranges;
    }
    let mut open: Option<(usize, char, usize)> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let body = line
            .trim_end_matches(['\n', '\r'])
            .trim_start_matches([' ', '\t', '>']);
        let fence = |c: char| body.chars().take_while(|&b| b == c).count();
        match open {
            None => {
                for c in ['`', '~'] {
                    if fence(c) >= 3 {
                        open = Some((start, c, fence(c)));
                        break;
                    }
                }
            }
            Some((from, c, length)) => {
                let run = fence(c);
                if run >= length && body[run..].trim().is_empty() {
                    ranges.push(from..at);
                    open = None;
                }
            }
        }
    }
    ranges
}
