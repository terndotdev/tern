//! Finding text in the open thread's conversation, as upstream's `chat.find`:
//! every occurrence of the query in the messages and plans the conversation
//! shows, in order, with one of them selected.
//!
//! Ported from `findThreadSearchOccurrences` and its folding in
//! `upstream/packages/shared/src/threadSearch.ts`, the text each row is
//! searched by in `threadFindText.ts` and `threadFindBlockTags.ts`,
//! `stepThreadFindIndex` and `formatThreadFindCount` in
//! `upstream/apps/web/src/components/chat/threadFind.ts`, `selectMatch` in
//! `upstream/apps/server/src/orchestration-v2/ThreadFind.ts`, and
//! `findForMessageMatch` in `threadFindStore.ts`.
//!
//! Upstream's server counts a thread's matches; tern counts the rows it has
//! loaded, which the view keeps loading while a query is typed.

use std::ops::Range;

use markdown::mdast::Node;
use markdown::{ParseOptions, to_mdast};
use tern_protocol::ids::TurnItemId;

use crate::timeline::Entry;

/// The longest query the find bar takes, in characters, as upstream's.
pub const QUERY_MAX_LENGTH: usize = 200;

/// One character as find compares it, as upstream's `foldThreadSearchCase`:
/// lowercased where that gives one character, `ς` as `σ`, and a curly
/// apostrophe as a straight one, which a keyboard types.
fn fold_char(c: char) -> char {
    let mut lower = c.to_lowercase();
    let folded = match (lower.next(), lower.next(), lower.next()) {
        (Some(lower), None, _) => lower,
        // Lowercasing `İ` adds a combining dot, which is dropped.
        (Some('i'), Some('\u{307}'), None) => 'i',
        _ => c,
    };
    match folded {
        'ς' => 'σ',
        '‘' | '’' => '\'',
        other => other,
    }
}

/// `text` folded, and where each of its bytes came from in `text`, with one
/// more entry for its end.
fn fold(text: &str) -> (String, Vec<usize>) {
    let mut folded = String::with_capacity(text.len());
    let mut from = Vec::with_capacity(text.len() + 1);
    for (at, c) in text.char_indices() {
        let c = fold_char(c);
        folded.push(c);
        from.resize(folded.len(), at);
    }
    from.push(text.len());
    (folded, from)
}

/// Where `query` occurs in `text`, as byte ranges of `text`, without
/// overlapping, ignoring case as upstream's `findThreadSearchOccurrences`.
pub fn occurrences(text: &str, query: &str) -> Vec<Range<usize>> {
    if text.is_empty() || query.is_empty() {
        return Vec::new();
    }
    let (folded, from) = fold(text);
    let (query, _) = fold(query);
    let mut found = Vec::new();
    let mut cursor = 0;
    while let Some(at) = folded[cursor..].find(&query) {
        let start = cursor + at;
        let end = start + query.len();
        found.push(from[start]..from[end]);
        cursor = end;
    }
    found
}

/// Where an occurrence is drawn: in the row's own text, or in a code block
/// of it drawn on its own, named by where the block starts in the row's
/// source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    Text,
    Code(usize),
}

/// One occurrence of the query in a row: where it is drawn, and its byte
/// range in the text the row draws from, the Markdown for a row drawn as
/// Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub place: Place,
    pub range: Range<usize>,
}

/// A run of text a match cannot cross, as a block of upstream's
/// `THREAD_FIND_BLOCK_TAGS`: a paragraph, a heading, a table cell, a code
/// block, a line of plain text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    text: String,
    place: Place,
    pieces: Vec<Piece>,
}

/// A part of a segment's text and the source it was read from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Piece {
    at: usize,
    len: usize,
    source: Range<usize>,
    /// Whether each byte of the text is the byte of the source at the same
    /// distance, or the text only comes from somewhere in `source`, as an
    /// escaped character does.
    exact: bool,
}

impl Segment {
    fn new(place: Place) -> Self {
        Self {
            text: String::new(),
            place,
            pieces: Vec::new(),
        }
    }

    /// The text searched.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Where the bytes `range` of the text come from in the source. A range
    /// in text read from escapes covers the whole of what it was read from.
    fn source_of(&self, range: Range<usize>) -> Range<usize> {
        let start = self
            .pieces
            .iter()
            .find(|piece| range.start < piece.at + piece.len)
            .map(|piece| {
                if piece.exact {
                    piece.source.start + range.start.saturating_sub(piece.at)
                } else {
                    piece.source.start
                }
            })
            .unwrap_or_default();
        let end = self
            .pieces
            .iter()
            .rev()
            .find(|piece| range.end > piece.at)
            .map(|piece| {
                if piece.exact {
                    piece.source.start + (range.end - piece.at).min(piece.len)
                } else {
                    piece.source.end
                }
            })
            .unwrap_or(start);
        start..end.max(start)
    }
}

/// The row id and source text of an entry find searches: messages and plans,
/// not steps of work, notices or approvals.
pub fn entry_source<'a>(entry: &Entry<'a>) -> Option<(&'a TurnItemId, &'a str)> {
    match entry {
        Entry::Message(message) => Some((message.id, message.text)),
        Entry::Plan { id, markdown } => Some((id, markdown)),
        Entry::Work(_) => None,
    }
}

/// The occurrences of `query` in `segments`, in order.
pub fn find_in(segments: &[Segment], query: &str) -> Vec<Occurrence> {
    segments
        .iter()
        .flat_map(|segment| {
            occurrences(&segment.text, query)
                .into_iter()
                .map(|range| Occurrence {
                    place: segment.place,
                    range: segment.source_of(range),
                })
        })
        .collect()
}

/// Text drawn as it is, such as a message of the user's: each line a
/// segment.
pub fn plain_segments(text: &str) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut at = 0;
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !line.trim().is_empty() {
            segments.push(Segment {
                text: line.to_owned(),
                place: Place::Text,
                pieces: vec![Piece {
                    at: 0,
                    len: line.len(),
                    source: at..at + line.len(),
                    exact: true,
                }],
            });
        }
        at += line.len() + 1;
    }
    segments
}

/// The text a Markdown row shows, as upstream's `markdownThreadFindText`:
/// blocks apart, inline formatting not splitting a phrase, a link as its
/// label, an image and a message's chips as nothing. `code_blocks` is
/// whether its code blocks are drawn on their own, so their occurrences are
/// placed in them.
pub fn markdown_segments(source: &str, code_blocks: bool) -> Vec<Segment> {
    let mut options = ParseOptions::gfm();
    // As the text view parses it, so the positions agree.
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    let Ok(root) = to_mdast(source, &options) else {
        return plain_segments(source);
    };
    let mut walk = Walk {
        source,
        code_blocks,
        segments: Vec::new(),
        current: Segment::new(Place::Text),
    };
    walk.visit(&root);
    walk.flush();
    walk.segments
}

struct Walk<'a> {
    source: &'a str,
    code_blocks: bool,
    segments: Vec<Segment>,
    current: Segment,
}

impl Walk<'_> {
    fn flush(&mut self) {
        let segment = std::mem::replace(&mut self.current, Segment::new(Place::Text));
        if !segment.text.trim().is_empty() {
            self.segments.push(segment);
        }
    }

    fn visit(&mut self, node: &Node) {
        match node {
            Node::Text(text) => self.push(&text.value, node),
            Node::InlineCode(code) => self.push(&code.value, node),
            Node::InlineMath(math) => self.push(&math.value, node),
            Node::Code(code) => {
                self.flush();
                let start = node.position().map_or(0, |at| at.start.offset);
                self.current.place = if self.code_blocks {
                    Place::Code(start)
                } else {
                    Place::Text
                };
                // A code block keeps its lines, as upstream's `pre`.
                self.push_raw(&code.value, node);
                self.flush();
            }
            // What is not shown as text, and what the view draws as a chip,
            // ends the text before it.
            Node::Break(_) | Node::ThematicBreak(_) | Node::Html(_) | Node::Math(_) => self.flush(),
            Node::Link(link) if link.url.starts_with("tern-chip:") => self.flush(),
            Node::Image(_)
            | Node::ImageReference(_)
            | Node::Definition(_)
            | Node::FootnoteReference(_)
            | Node::Toml(_)
            | Node::Yaml(_) => {}
            Node::Root(_)
            | Node::Paragraph(_)
            | Node::Heading(_)
            | Node::Blockquote(_)
            | Node::List(_)
            | Node::ListItem(_)
            | Node::Table(_)
            | Node::TableRow(_)
            | Node::TableCell(_)
            | Node::FootnoteDefinition(_) => {
                self.flush();
                self.children(node);
                self.flush();
            }
            _ => self.children(node),
        }
    }

    fn children(&mut self, node: &Node) {
        for child in node.children().map_or(&[][..], Vec::as_slice) {
            self.visit(child);
        }
    }

    /// Adds `value`, read from `node`, with its line breaks as spaces, as
    /// HTML shows text outside `pre`.
    fn push(&mut self, value: &str, node: &Node) {
        let at = self.current.text.len();
        self.current.text.extend(
            value
                .chars()
                .map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c }),
        );
        self.piece(at, value, node);
    }

    fn push_raw(&mut self, value: &str, node: &Node) {
        let at = self.current.text.len();
        self.current.text.push_str(value);
        self.piece(at, value, node);
    }

    /// Notes where `value`, at `at` in the segment, came from in `node`'s
    /// source.
    fn piece(&mut self, at: usize, value: &str, node: &Node) {
        let Some(position) = node.position() else {
            return;
        };
        let (start, end) = (position.start.offset, position.end.offset);
        let Some(written) = self.source.get(start..end) else {
            return;
        };
        let (source, exact) = match written.find(value) {
            Some(offset) => (start + offset..start + offset + value.len(), true),
            None => (start..end, false),
        };
        self.current.pieces.push(Piece {
            at,
            len: value.len(),
            source,
            exact,
        });
    }
}

/// The selected match: the row it is in and which of the row's
/// occurrences it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub row: String,
    pub occurrence: usize,
}

/// The matches of one query across the rows, as counts by row, and the one
/// selected.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Finder {
    rows: Vec<(String, usize)>,
    total: usize,
    index: usize,
    hit: Option<Hit>,
}

impl Finder {
    /// Counts `rows`, each a row's id and how many occurrences it holds in
    /// order, and selects the first match from `start`, as upstream's
    /// `selectMatch`: its row's matches before its occurrence are skipped,
    /// and from past the last match it starts over at the first.
    pub fn search(&mut self, rows: Vec<(String, usize)>, start: Option<&Hit>) {
        self.total = rows.iter().map(|(_, count)| count).sum();
        self.rows = rows;
        let mut index = 0;
        if let Some(start) = start
            && let Some(at) = self.rows.iter().position(|(id, _)| *id == start.row)
        {
            index = self.rows[..at]
                .iter()
                .map(|(_, count)| count)
                .sum::<usize>()
                + start.occurrence.min(self.rows[at].1);
            if index >= self.total {
                index = 0;
            }
        }
        self.select(index);
    }

    /// Counts `rows` again, keeping the selected match, or selecting from
    /// `start` when there was none.
    pub fn refresh(&mut self, rows: Vec<(String, usize)>, start: Option<&Hit>) {
        let kept = self.hit.clone();
        self.search(rows, kept.as_ref().or(start));
    }

    /// Selects the match `delta` after the selected one, going round at
    /// either end. Returns whether there was one to move to.
    pub fn step(&mut self, delta: isize) -> bool {
        if self.total == 0 {
            return false;
        }
        let total = self.total as isize;
        let index = (self.index.min(self.total - 1) as isize + delta).rem_euclid(total);
        self.select(index as usize);
        true
    }

    fn select(&mut self, index: usize) {
        self.index = index.min(self.total.saturating_sub(1));
        let mut left = self.index;
        self.hit = None;
        if self.total == 0 {
            return;
        }
        for (row, count) in &self.rows {
            if left < *count {
                self.hit = Some(Hit {
                    row: row.clone(),
                    occurrence: left,
                });
                return;
            }
            left -= count;
        }
    }

    pub fn total(&self) -> usize {
        self.total
    }

    pub fn hit(&self) -> Option<&Hit> {
        self.hit.as_ref()
    }

    /// Which match is selected and how many there are, as the bar shows it:
    /// "3/12", or "0/0" with none, as upstream's `formatThreadFindCount`.
    pub fn label(&self) -> String {
        if self.total == 0 {
            "0/0".to_owned()
        } else {
            format!("{}/{}", self.index + 1, self.total)
        }
    }
}

/// What to find in a thread opened from a message the sidebar's search
/// listed it for, as upstream's `findForMessageMatch`: the query where the
/// snippet holds it as typed, else its longest word, written as the snippet
/// writes it.
pub fn query_for_snippet(snippet: &str, query: &str) -> String {
    let query = query.trim();
    let unquoted = query
        .strip_prefix(['"', '“'])
        .and_then(|rest| rest.strip_suffix(['"', '”']))
        .unwrap_or(query)
        .trim();
    let written = |what: &str| {
        occurrences(snippet, what)
            .into_iter()
            // A whole word first: "Café", not "Cafe" in "Cafeteria".
            .min_by_key(|range| {
                snippet[range.end..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphanumeric)
            })
            .map(|range| snippet[range].to_owned())
    };
    if let Some(found) = written(unquoted) {
        return found;
    }
    let word = unquoted
        .split_whitespace()
        .map(|word| word.trim_matches(['"', '“', '”']))
        .max_by_key(|word| word.chars().count())
        .filter(|word| !word.is_empty())
        .unwrap_or(unquoted);
    written(word).unwrap_or_else(|| word.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(segments: &[Segment]) -> Vec<&str> {
        segments.iter().map(Segment::text).collect()
    }

    #[test]
    fn folds_case_and_apostrophes_without_moving_offsets() {
        assert_eq!(occurrences("Hello hello HELLO", "hello").len(), 3);
        assert_eq!(occurrences("don’t", "don't"), vec![0..7]);
        assert_eq!(occurrences("ΟΔΟΣ οδος", "οδοσ").len(), 2);
        // `İ` lowercases with a dot, which find drops, and the range still
        // covers the character as written.
        let text = "xİstanbul";
        assert_eq!(occurrences(text, "istanbul"), vec![1..text.len()]);
        // The Kelvin sign lowercases to a shorter `k`.
        let text = "\u{212a}ey key";
        let found = occurrences(text, "key");
        assert_eq!(found.len(), 2);
        assert_eq!(&text[found[0].clone()], "\u{212a}ey");
    }

    #[test]
    fn occurrences_do_not_overlap() {
        assert_eq!(occurrences("aaaa", "aa"), vec![0..2, 2..4]);
        assert!(occurrences("abc", "").is_empty());
    }

    #[test]
    fn plain_text_is_searched_line_by_line() {
        let text = "first line\nsecond line";
        let segments = plain_segments(text);
        assert_eq!(texts(&segments), ["first line", "second line"]);
        // A match cannot run from one line onto the next.
        assert!(find_in(&segments, "line second").is_empty());
        let found = find_in(&segments, "second");
        assert_eq!(&text[found[0].range.clone()], "second");
    }

    #[test]
    fn markdown_reads_as_its_blocks() {
        let source = "Some **bold** text\n\n# A heading\n\n- one item\n- two";
        let segments = markdown_segments(source, true);
        assert_eq!(
            texts(&segments),
            ["Some bold text", "A heading", "one item", "two"]
        );
        // Formatting does not split a phrase, and blocks do.
        assert_eq!(find_in(&segments, "some bold text").len(), 1);
        assert!(find_in(&segments, "text a heading").is_empty());
    }

    #[test]
    fn occurrences_point_at_the_markdown_they_came_from() {
        let source = "Call `run()` and see [the docs](https://example.com).";
        let segments = markdown_segments(source, true);
        let found = find_in(&segments, "run()");
        assert_eq!(&source[found[0].range.clone()], "run()");
        let found = find_in(&segments, "the docs");
        assert_eq!(&source[found[0].range.clone()], "the docs");
        // A link is its label: its address is not searched.
        assert!(find_in(&segments, "example.com").is_empty());
        // A match across formatting covers the source between.
        let source = "a **bold** move";
        let found = find_in(&markdown_segments(source, true), "bold move");
        assert_eq!(&source[found[0].range.clone()], "bold** move");
    }

    #[test]
    fn code_blocks_are_placed_in_their_own_view() {
        let source = "Run it:\n\n```sh\ncargo run\n```\n\nThen run again.";
        let found = find_in(&markdown_segments(source, true), "run");
        let start = source.find("```").unwrap();
        assert_eq!(
            found.iter().map(|found| found.place).collect::<Vec<_>>(),
            [Place::Text, Place::Code(start), Place::Text]
        );
        // Without code blocks of their own, the text view draws them.
        let found = find_in(&markdown_segments(source, false), "run");
        assert!(found.iter().all(|found| found.place == Place::Text));
    }

    #[test]
    fn chips_and_images_are_not_searched() {
        let source = "See [notes.md](tern-chip:0) and ![a cat](cat.png) here";
        let segments = markdown_segments(source, false);
        assert!(find_in(&segments, "notes").is_empty());
        assert!(find_in(&segments, "cat").is_empty());
        // A chip splits the text around it.
        assert!(find_in(&segments, "see and").is_empty());
        assert_eq!(find_in(&segments, "here").len(), 1);
    }

    fn rows(counts: &[(&str, usize)]) -> Vec<(String, usize)> {
        counts
            .iter()
            .map(|(id, count)| ((*id).to_owned(), *count))
            .collect()
    }

    fn hit(row: &str, occurrence: usize) -> Hit {
        Hit {
            row: row.to_owned(),
            occurrence,
        }
    }

    #[test]
    fn selects_the_first_match_from_where_it_starts() {
        let mut finder = Finder::default();
        let counts = rows(&[("a", 2), ("b", 0), ("c", 3)]);
        finder.search(counts.clone(), None);
        assert_eq!(finder.hit(), Some(&hit("a", 0)));
        assert_eq!(finder.label(), "1/5");
        // From a row without matches, the next row's first.
        finder.search(counts.clone(), Some(&hit("b", 0)));
        assert_eq!(finder.hit(), Some(&hit("c", 0)));
        assert_eq!(finder.label(), "3/5");
        // Past the last match, the first.
        finder.search(counts, Some(&hit("c", 3)));
        assert_eq!(finder.hit(), Some(&hit("a", 0)));
    }

    #[test]
    fn steps_go_round_at_either_end() {
        let mut finder = Finder::default();
        finder.search(rows(&[("a", 1), ("b", 2)]), None);
        assert!(finder.step(-1));
        assert_eq!(finder.hit(), Some(&hit("b", 1)));
        assert_eq!(finder.label(), "3/3");
        assert!(finder.step(1));
        assert_eq!(finder.hit(), Some(&hit("a", 0)));
        finder.search(Vec::new(), None);
        assert!(!finder.step(1));
        assert_eq!(finder.label(), "0/0");
        assert_eq!(finder.hit(), None);
    }

    #[test]
    fn keeps_the_selected_match_as_rows_come_and_go() {
        let mut finder = Finder::default();
        finder.search(rows(&[("b", 2), ("c", 1)]), None);
        finder.step(1);
        assert_eq!(finder.hit(), Some(&hit("b", 1)));
        // An older page lands before the loaded rows.
        finder.refresh(rows(&[("a", 4), ("b", 2), ("c", 1)]), None);
        assert_eq!(finder.hit(), Some(&hit("b", 1)));
        assert_eq!(finder.label(), "6/7");
        // Its row lost the match: the next one is selected.
        finder.refresh(rows(&[("a", 4), ("b", 1), ("c", 1)]), None);
        assert_eq!(finder.hit(), Some(&hit("c", 0)));
    }

    #[test]
    fn a_message_match_finds_the_query_as_the_snippet_writes_it() {
        assert_eq!(
            query_for_snippet("…we ran Vp Run Dev before…", "vp run dev"),
            "Vp Run Dev"
        );
        // Words apart: the longest, written as the snippet writes it.
        assert_eq!(
            query_for_snippet("fixed the Sidebar layout", "fix sidebar"),
            "Sidebar"
        );
        // A whole word first: "Run", not "Run" in "Runner".
        assert_eq!(query_for_snippet("a Runner, then Run it", "run"), "Run");
        assert_eq!(
            query_for_snippet("nothing here", "\"missing words\""),
            "missing"
        );
    }

    #[test]
    fn table_cells_do_not_join_a_match() {
        let source = "| alpha | beta |\n| --- | --- |\n| one | two |";
        let segments = markdown_segments(source, true);
        assert_eq!(texts(&segments), ["alpha", "beta", "one", "two"]);
        assert!(find_in(&segments, "alpha beta").is_empty());
        assert_eq!(find_in(&segments, "beta").len(), 1);
    }

    #[test]
    fn only_messages_and_plans_count() {
        use crate::thread::{Author, Message};
        use crate::timeline::{Tone, Work, WorkStatus};
        use crate::work_log::Action;

        let user_id = TurnItemId("u1".into());
        let assistant_id = TurnItemId("a1".into());
        let plan_id = TurnItemId("p1".into());
        let step_id = TurnItemId("w1".into());
        let notice_id = TurnItemId("n1".into());
        let entries = [
            Entry::Message(Message {
                id: &user_id,
                author: Author::User,
                text: "search needle in user",
                attribution: None,
                sender: None,
                scheduled_task: None,
                steer: None,
                streaming: false,
                attachments: Vec::new(),
                context: &[],
                fork: None,
                unfinished: None,
                started_at: None,
                run: None,
                updated_at: None,
            }),
            Entry::Work(vec![
                Work {
                    id: &step_id,
                    label: "needle in step".into(),
                    detail: None,
                    fetch: false,
                    status: WorkStatus::Completed,
                    tone: Tone::Tool,
                    server: None,
                    sign_in: None,
                    action: Action::Command,
                    files: Vec::new(),
                    image: None,
                    failed: false,
                    usage_limit: false,
                    alone: false,
                    notice: false,
                    starts_response: false,
                    run: None,
                    updated_at: None,
                },
                Work {
                    id: &notice_id,
                    label: "needle in notice".into(),
                    detail: None,
                    fetch: false,
                    status: WorkStatus::Completed,
                    tone: Tone::Warning,
                    server: None,
                    sign_in: None,
                    action: Action::Update,
                    files: Vec::new(),
                    image: None,
                    failed: false,
                    usage_limit: false,
                    alone: true,
                    notice: true,
                    starts_response: false,
                    run: None,
                    updated_at: None,
                },
            ]),
            Entry::Plan {
                id: &plan_id,
                markdown: "# Plan\n\nKeep the needle here.",
            },
            Entry::Message(Message {
                id: &assistant_id,
                author: Author::Assistant,
                text: "Found the needle.",
                attribution: None,
                sender: None,
                scheduled_task: None,
                steer: None,
                streaming: false,
                attachments: Vec::new(),
                context: &[],
                fork: None,
                unfinished: None,
                started_at: None,
                run: None,
                updated_at: None,
            }),
        ];
        let searched: Vec<(&str, &str)> = entries
            .iter()
            .filter_map(entry_source)
            .map(|(id, text)| (id.0.as_str(), text))
            .collect();
        assert_eq!(
            searched,
            [
                ("u1", "search needle in user"),
                ("p1", "# Plan\n\nKeep the needle here."),
                ("a1", "Found the needle."),
            ]
        );
    }
}
