//! A user message's words and the chips its context links stand for, such
//! as `![shot.png](t3-context://v1/image/image_1)` for an image it carries.
//!
//! Ported from `collectComposerContextReferences` and
//! `sanitizeComposerContextLabel` in
//! `upstream/packages/shared/src/composerContextReferences.ts`, and from the
//! image, file and thread handlers of `UserMessageContextChips.tsx` in
//! `upstream/apps/web/src/components/chat`. A link whose record is missing, or
//! whose attachment the message does not carry, shows as its label in the
//! text, where upstream draws an unavailable chip. So does a link of a kind
//! tern does not draw yet.

use std::ops::Range;

use tern_core::label_text::composed;
use tern_protocol::command::ContextRecord;
use tern_protocol::ids::ThreadId;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::thread::SentAttachment;

const HREF_PREFIX: &str = "t3-context://v1/";
const MARKER: &str = "](t3-context://v1/";
/// The longest label a link may have, in characters.
const MAX_LINK_LABEL: usize = 512;
/// The longest href after its prefix, in characters.
const MAX_HREF: usize = 200;
/// The longest label shown, in characters.
const MAX_LABEL: usize = 200;
/// How many characters of an attachment's name a chip shows.
const MAX_CHIP_NAME: usize = 36;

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
    if !text.contains(MARKER) {
        return found;
    }
    let fences = fenced_code(text);
    let mut from = 0;
    while let Some(at) = text[from..].find(MARKER) {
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
        let href_start = marker + 2;
        let rest = &text[href_start + HREF_PREFIX.len()..];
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
        let end = href_start + HREF_PREFIX.len() + close + 1;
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

/// One part of a user message as it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part<'a> {
    Text(String),
    Chip(Chip<'a>),
    /// A Markdown link that opens a thread via the workspace.
    ThreadLink {
        href: String,
        label: String,
    },
}

/// A chip in a user message's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chip<'a> {
    /// An image the message carries: a click opens it in the image viewer.
    Image {
        attachment: &'a str,
        name: String,
        size_bytes: u64,
    },
    /// A file the message carries: a click opens it.
    File {
        attachment: &'a str,
        /// Its name as the message holds it, whole, which it opens under.
        file_name: &'a str,
        name: String,
        size_bytes: u64,
    },
    /// A thread the agent reads as reference: a click opens it.
    Thread {
        thread: &'a ThreadId,
        title: &'a str,
    },
}

impl Chip<'_> {
    /// The attachment it stands for, if it stands for one.
    pub fn attachment(&self) -> Option<&str> {
        match self {
            Self::Image { attachment, .. } | Self::File { attachment, .. } => Some(attachment),
            Self::Thread { .. } => None,
        }
    }
}

/// `text` split into its words and the chips its context links stand for.
/// A link becomes a chip only when the message's `records` name it with its
/// own kind and, for an image or a file, the message carries the attachment
/// its record names, as upstream's handlers check. Any other link shows as
/// its label. Markdown thread links pass through as links. Words next to
/// each other form one part.
pub fn parts<'a>(
    text: &'a str,
    records: &'a [ContextRecord],
    attachments: &[SentAttachment<'a>],
) -> Vec<Part<'a>> {
    let mut parts = Vec::new();
    let mut words = String::new();
    let mut last = 0;
    let mut thread_links = crate::markdown::thread_links(text).into_iter().peekable();
    let references = references(text);
    for reference in references.iter().map(Some).chain([None]) {
        let until = reference.map_or(text.len(), |r| r.range.start);
        while let Some(link) = thread_links.next_if(|link| link.range.start <= until) {
            if link.range.start < last {
                continue;
            }
            words.push_str(&text[last..link.range.start]);
            if !words.is_empty() {
                parts.push(Part::Text(std::mem::take(&mut words)));
            }
            last = link.range.end;
            parts.push(Part::ThreadLink {
                href: link.href,
                label: link.label,
            });
        }
        let Some(reference) = reference.filter(|r| r.range.start >= last) else {
            continue;
        };
        words.push_str(&text[last..reference.range.start]);
        last = reference.range.end;
        match chip(reference, records, attachments) {
            Some(chip) => {
                if !words.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut words)));
                }
                parts.push(Part::Chip(chip));
            }
            None => words.push_str(&reference.label),
        }
    }
    words.push_str(&text[last..]);
    if !words.is_empty() {
        parts.push(Part::Text(words));
    }
    parts
}

/// The chip `reference` stands for, if it shows as one.
fn chip<'a>(
    reference: &Reference<'_>,
    records: &'a [ContextRecord],
    attachments: &[SentAttachment<'a>],
) -> Option<Chip<'a>> {
    let record = records
        .iter()
        .find(|record| context_id(record) == reference.context_id)?;
    let carried = |id: &str, image: bool| {
        attachments
            .iter()
            .find(|sent| sent.id == id && sent.image == image)
            .map(|sent| sent.id)
    };
    match (reference.kind, record) {
        (
            "image",
            ContextRecord::Image {
                attachment_id,
                name,
                size_bytes,
                ..
            },
        ) => Some(Chip::Image {
            attachment: carried(attachment_id, true)?,
            name: middle_truncate(&composed(name), MAX_CHIP_NAME),
            size_bytes: *size_bytes,
        }),
        (
            "file",
            ContextRecord::File {
                attachment_id,
                name,
                size_bytes,
                ..
            },
        ) => Some(Chip::File {
            attachment: carried(attachment_id, false)?,
            file_name: name,
            name: middle_truncate(&composed(name), MAX_CHIP_NAME),
            size_bytes: *size_bytes,
        }),
        (
            "thread",
            ContextRecord::Thread {
                thread_id, title, ..
            },
        ) => Some(Chip::Thread {
            thread: thread_id,
            title,
        }),
        _ => None,
    }
}

fn context_id(record: &ContextRecord) -> &str {
    match record {
        ContextRecord::Thread { context_id, .. }
        | ContextRecord::Image { context_id, .. }
        | ContextRecord::File { context_id, .. } => context_id,
    }
}

/// Whether the message has any inline elements.
pub fn has_inline_elements(parts: &[Part<'_>]) -> bool {
    parts.iter().any(|part| !matches!(part, Part::Text(_)))
}

/// Serializes a validated thread href as an angle-bracket Markdown
/// destination, retaining the href the link menu copies.
pub fn thread_markdown(href: &str, label: &str) -> String {
    let href = href
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\\', "&#92;")
        .replace('\r', "&#13;")
        .replace('\n', "&#10;");
    let label = label.replace(['\r', '\n'], " ");
    format!("[{}](<{href}>)", escape(&label, false))
}

/// `text` as Markdown that shows it as typed: its ASCII punctuation
/// escaped, its line breaks hard ones, and the spaces that start a line
/// kept, as no-break spaces. `line_start` says whether `text` starts a line
/// rather than following a chip. Markdown has no break to give a line break
/// at the end of the message, so the caller leaves those out.
pub fn escape(text: &str, line_start: bool) -> String {
    let mut escaped = String::with_capacity(text.len() + text.len() / 4);
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            escaped.push_str("\\\n");
        }
        let line = line.strip_suffix('\r').unwrap_or(line);
        let body = if index > 0 || line_start {
            let body = line.trim_start_matches([' ', '\t']);
            for c in line[..line.len() - body.len()].chars() {
                let count = if c == '\t' { 4 } else { 1 };
                escaped.extend(std::iter::repeat_n('\u{a0}', count));
            }
            body
        } else {
            line
        };
        for c in body.chars() {
            if c.is_ascii_punctuation() {
                escaped.push('\\');
            }
            escaped.push(c);
        }
    }
    escaped
}

/// `name` cut to `max` characters in its middle, keeping its end, which
/// names its type, as upstream's `middleTruncateAttachmentName`. Characters
/// are counted as people see them, so a cut never falls inside one.
fn middle_truncate(name: &str, max: usize) -> String {
    let chars: Vec<&str> = name.graphemes(true).collect();
    if chars.len() <= max {
        return name.to_owned();
    }
    let available = max - 1;
    let suffix = (available - 1).min(if available >= 18 {
        14
    } else {
        available.div_ceil(2)
    });
    let prefix = available - suffix;
    let mut cut = chars[..prefix].concat();
    cut.push('…');
    cut.push_str(&chars[chars.len() - suffix..].concat());
    cut
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::thread_links::{self, ThreadLink};

    #[test]
    fn a_copied_thread_link_keeps_its_literal_title_and_original_href() {
        let href = "tern-thread://v2/lab/mcp:thread%20name";
        let title = r"Build [UI] \ *plan* _v2_ &amp; `diff` <x>";
        let link = thread_links::parse(href).unwrap();
        let text = format!("Open {} after **planning**.", link.markdown(title));
        assert_eq!(
            parts(&text, &[], &[]),
            [
                Part::Text("Open ".into()),
                Part::ThreadLink {
                    href: href.into(),
                    label: title.into()
                },
                Part::Text(" after **planning**.".into()),
            ]
        );
        let legacy = "t3-thread://v1/mcp:thread?key=1&flag=on";
        let text = thread_markdown(legacy, title);
        assert_eq!(
            parts(&text, &[], &[]),
            [Part::ThreadLink {
                href: legacy.into(),
                label: title.into()
            }]
        );
        assert_eq!(
            thread_links::parse(legacy),
            Some(ThreadLink {
                environment: None,
                thread: ThreadId("mcp:thread".into())
            })
        );
    }

    #[test]
    fn only_link_markup_outside_code_becomes_a_thread_link() {
        let text = "`[code](tern-thread://v1/mcp:thread)` [web](https://example.test) \
                    ![image](tern-thread://v1/mcp:thread) [bad](t3-thread://v3/mcp:thread)";
        assert_eq!(parts(text, &[], &[]), [Part::Text(text.into())]);
    }

    fn image(context_id: &str, attachment: &str, name: &str) -> ContextRecord {
        ContextRecord::Image {
            version: 1,
            context_id: context_id.into(),
            label: name.into(),
            attachment_id: attachment.into(),
            name: name.into(),
            mime_type: "image/png".into(),
            size_bytes: 2048,
        }
    }

    fn file(context_id: &str, attachment: &str, name: &str) -> ContextRecord {
        ContextRecord::File {
            version: 1,
            context_id: context_id.into(),
            label: name.into(),
            attachment_id: attachment.into(),
            name: name.into(),
            mime_type: "text/markdown".into(),
            size_bytes: 300,
        }
    }

    fn sent(id: &str, image: bool) -> SentAttachment<'_> {
        SentAttachment {
            id,
            name: id,
            image,
        }
    }

    #[test]
    fn a_message_splits_into_its_words_and_the_chips_of_what_it_carries() {
        let text = "Look at ![shot.png](t3-context://v1/image/image_1) and \
                    [notes.md](t3-context://v1/file/file_2).";
        let records = [
            image("image_1", "a1", "shot.png"),
            file("file_2", "a2", "notes.md"),
        ];
        let attachments = [sent("a1", true), sent("a2", false)];
        assert_eq!(
            parts(text, &records, &attachments),
            [
                Part::Text("Look at ".into()),
                Part::Chip(Chip::Image {
                    attachment: "a1",
                    name: "shot.png".into(),
                    size_bytes: 2048,
                }),
                Part::Text(" and ".into()),
                Part::Chip(Chip::File {
                    attachment: "a2",
                    file_name: "notes.md",
                    name: "notes.md".into(),
                    size_bytes: 300,
                }),
                Part::Text(".".into()),
            ]
        );
    }

    #[test]
    fn a_link_without_its_record_or_attachment_shows_as_its_label() {
        let text = "see ![shot.png](t3-context://v1/image/image_1), \
                    [notes.md](t3-context://v1/file/file_2) and \
                    [term 1-4](t3-context://v1/terminal/terminal_3)";
        // No record for the image, the file's attachment is missing, and
        // tern draws no terminal chip.
        let records = [file("file_2", "gone", "notes.md")];
        let attachments = [sent("a1", true)];
        let shown = parts(text, &records, &attachments);
        assert_eq!(
            shown,
            [Part::Text("see shot.png, notes.md and term 1-4".into())]
        );
        assert!(!has_inline_elements(&shown));
    }

    #[test]
    fn a_record_of_another_kind_or_an_attachment_of_another_type_makes_no_chip() {
        let text = "![a.png](t3-context://v1/image/ctx_1)";
        // The link says image, the record says file.
        let records = [file("ctx_1", "a1", "a.png")];
        assert_eq!(
            parts(text, &records, &[sent("a1", false)]),
            [Part::Text("a.png".into())]
        );
        // The record is an image, the attachment a file.
        let records = [image("ctx_1", "a1", "a.png")];
        assert_eq!(
            parts(text, &records, &[sent("a1", false)]),
            [Part::Text("a.png".into())]
        );
    }

    #[test]
    fn a_thread_link_with_its_record_is_a_chip() {
        let thread = ThreadId("t1".into());
        let records = [ContextRecord::Thread {
            version: 1,
            context_id: "thread_t1".into(),
            label: "Fix build".into(),
            environment_id: "env".into(),
            thread_id: thread.clone(),
            title: "Fix the build".into(),
        }];
        assert_eq!(
            parts(
                "Continue [Fix build](t3-context://v1/thread/thread_t1) here",
                &records,
                &[]
            ),
            [
                Part::Text("Continue ".into()),
                Part::Chip(Chip::Thread {
                    thread: &thread,
                    title: "Fix the build",
                }),
                Part::Text(" here".into()),
            ]
        );
    }

    #[test]
    fn what_is_not_a_link_stays_as_written() {
        let records = [image("image_1", "a1", "a.png")];
        let attachments = [sent("a1", true)];
        for text in [
            // In a closed fence.
            "```\n![a.png](t3-context://v1/image/image_1)\n```",
            // A space in the href, a bad id, or no closing parenthesis.
            "![a.png](t3-context://v1/image/image 1)",
            "![a.png](t3-context://v1/image/bad.id)",
            "![a.png](t3-context://v1/image/image_1",
            // A line break in the label.
            "![a\npng](t3-context://v1/image/image_1)",
        ] {
            assert_eq!(
                parts(text, &records, &attachments),
                [Part::Text(text.into())],
                "{text:?}"
            );
        }
        // A fence left open does not hide the chip.
        let text = "```\n![a.png](t3-context://v1/image/image_1)";
        assert!(has_inline_elements(&parts(text, &records, &attachments)));
    }

    #[test]
    fn words_go_to_markdown_as_typed() {
        assert_eq!(escape("a *b* [c](d)", true), "a \\*b\\* \\[c\\]\\(d\\)");
        // Each line break is a hard one, a blank line included, and the
        // spaces that start a line stay.
        assert_eq!(
            escape("one\r\n\n    # two", true),
            "one\\\n\\\n\u{a0}\u{a0}\u{a0}\u{a0}\\# two"
        );
        // After a chip, a space is only a space.
        assert_eq!(escape(" and\n  more", false), " and\\\n\u{a0}\u{a0}more");
    }

    #[test]
    fn a_label_is_cleaned_and_a_long_name_cut_in_its_middle() {
        let text = "[ my\\  notes ](t3-context://v1/terminal/t_1)";
        assert_eq!(parts(text, &[], &[]), [Part::Text("my notes".into())]);
        assert_eq!(
            parts("[](t3-context://v1/terminal/t_1)", &[], &[]),
            [Part::Text("terminal".into())]
        );
        let name = "a-very-long-screenshot-name-from-the-simulator.png";
        let records = [image("image_1", "a1", name)];
        let Part::Chip(Chip::Image { name, .. }) = &parts(
            "![x](t3-context://v1/image/image_1)",
            &records,
            &[sent("a1", true)],
        )[0] else {
            panic!("no chip");
        };
        assert_eq!(name, "a-very-long-screensho…-simulator.png");
        assert_eq!(name.chars().count(), MAX_CHIP_NAME);
    }

    /// 한글 and 첨부, decomposed as macOS can name a file.
    const HANGUL: &str = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}";
    const ATTACHED: &str = "\u{110e}\u{1165}\u{11b7}\u{1107}\u{116e}";

    fn file_chip(name: &str) -> (String, String) {
        let records = [file("file_1", "a1", name)];
        match parts(
            "[x](t3-context://v1/file/file_1)",
            &records,
            &[sent("a1", false)],
        )
        .as_slice()
        {
            [
                Part::Chip(Chip::File {
                    name, file_name, ..
                }),
            ] => (name.clone(), (*file_name).to_owned()),
            other => panic!("no chip: {other:?}"),
        }
    }

    #[test]
    fn a_korean_name_shows_composed_and_opens_as_it_was_given() {
        let decomposed = format!("{HANGUL} {ATTACHED}.pdf");
        assert_eq!(
            file_chip(&decomposed),
            ("한글 첨부.pdf".into(), decomposed.clone())
        );
        assert_eq!(
            file_chip("한글 첨부.pdf"),
            ("한글 첨부.pdf".into(), "한글 첨부.pdf".into())
        );
        // The label of a link that makes no chip, too.
        let text = format!("see [{decomposed}](t3-context://v1/file/gone)");
        assert_eq!(
            parts(&text, &[], &[]),
            [Part::Text("see 한글 첨부.pdf".into())]
        );
    }

    #[test]
    fn a_long_korean_name_is_cut_between_syllables() {
        let decomposed = format!("{}.pdf", HANGUL.repeat(30));
        let composed = format!("{}.pdf", "한글".repeat(30));
        let cut = "한글한글한글한글한글한글한글한글한글한글한…한글한글한글한글한글.pdf";
        assert_eq!(cut.chars().count(), MAX_CHIP_NAME);
        assert_eq!(file_chip(&decomposed), (cut.into(), decomposed.clone()));
        assert_eq!(file_chip(&composed), (cut.into(), composed.clone()));
        // Short enough once composed, so it is not cut.
        let short = format!("{}.pdf", HANGUL.repeat(16));
        assert_eq!(file_chip(&short).0, format!("{}.pdf", "한글".repeat(16)));
        // What has no composed form is still one character to cut around.
        let family = "👨‍👩‍👧".repeat(40);
        let (shown, _) = file_chip(&family);
        assert_eq!(shown, format!("{}…{}", "👨‍👩‍👧".repeat(21), "👨‍👩‍👧".repeat(14)));
    }
}
