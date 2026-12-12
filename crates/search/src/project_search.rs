//! Searching the text of the files in the folder of the thread on screen.
//!
//! Ported from `useProjectContentSearch` in
//! `upstream/apps/web/src/state/queries.ts` and
//! `upstream/apps/web/src/components/search/ProjectContentSearchDialog.tsx`
//! with `HighlightedSearchLine.tsx`. The server searches, so this works the
//! same for a server on another machine. This keeps what the user typed, says
//! which answer is current, groups the lines by file and marks the matches.

use std::collections::HashSet;
use std::ops::Range;

use serde_json::Value;
use tern_protocol::project::{
    ContentMatch, MatchRange, SEARCH_CONTENTS_MAX_LIMIT, SEARCH_CONTENTS_QUERY_MAX_LENGTH,
    SEARCH_INDEX_SCAN_TIMED_OUT, SearchContentsInput, SearchContentsResult,
};

use tern_core::RpcError;

/// How long typing must pause before the query goes to the server.
pub const DEBOUNCE_MS: u64 = 120;

/// The lines to ask the server for, which is also the most listed.
pub const RESULT_LIMIT: u32 = SEARCH_CONTENTS_MAX_LIMIT;

/// How long to wait before asking again while the server is still reading
/// the project's files for the first time.
pub const SCAN_RETRY_MS: u64 = 30_000;

/// The characters before the first match past which a row starts later in
/// the line. A row in the panel has room for about this many before a match.
pub const LEAD_CHARS: usize = 64;

/// The characters a row then shows before the first match.
pub const CONTEXT_CHARS: usize = 32;

/// The characters of a line a row shows, at most. A minified file has lines
/// far longer than any row.
pub const PREVIEW_MAX_CHARS: usize = 240;

/// How the query matches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

/// What the user asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// As typed: spaces count in a search of the text.
    pub text: String,
    pub options: Options,
}

impl Query {
    /// Nothing to search but spaces.
    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// Longer than the server takes, counted as JavaScript counts.
    pub fn is_too_long(&self) -> bool {
        self.text.encode_utf16().count() > SEARCH_CONTENTS_QUERY_MAX_LENGTH
    }

    fn input(&self, cwd: &str) -> SearchContentsInput {
        SearchContentsInput {
            cwd: cwd.to_owned(),
            query: self.text.clone(),
            limit: RESULT_LIMIT,
            case_sensitive: self.options.case_sensitive,
            whole_word: self.options.whole_word,
            use_regex: self.options.regex,
        }
    }
}

/// Names one request, so an answer to an older one is told apart. The
/// backend carries it as its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket(pub u64);

/// Why a search found nothing to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The server is still reading the project's files for the first time.
    Indexing,
    /// Anything else, in the server's words.
    Other(String),
}

impl Failure {
    pub fn from_rpc(error: &RpcError) -> Self {
        match error {
            RpcError::Failed(value)
                if value.get("failure").and_then(Value::as_str)
                    == Some(SEARCH_INDEX_SCAN_TIMED_OUT) =>
            {
                Self::Indexing
            }
            other => Self::Other(other.to_string()),
        }
    }
}

/// What the app does after the query or folder changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Nothing to search: drop any request still out.
    Cancel,
    /// Wait [`DEBOUNCE_MS`], then call [`Search::due`] with the ticket.
    Wait(Ticket),
}

/// What the app does with an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    /// It answered a request since replaced, and was dropped.
    Stale,
    /// It shows now.
    Shown,
    /// The server is still reading the files: wait [`SCAN_RETRY_MS`], then
    /// call [`Search::due`] with the ticket again.
    Retry(Ticket),
}

/// Where a search stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Status {
    /// Nothing typed, or no folder to search.
    #[default]
    Idle,
    /// Longer than the server takes.
    TooLong,
    /// Typed or sent, with no answer yet.
    Searching,
    Done,
    Failed(Failure),
}

/// The search of one folder: the query, the request that answers it, and the
/// lines found for the current folder, query and options.
#[derive(Debug, Default)]
pub struct Search {
    cwd: Option<String>,
    query: Query,
    /// The ticket of the latest change. Only it may be sent and answered.
    current: u64,
    status: Status,
    /// Whether the server said it is still reading the files for the first
    /// time, so the current search waits to ask again.
    indexing: bool,
    results: Option<Results>,
}

impl Search {
    pub fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }

    pub fn query(&self) -> &Query {
        &self.query
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Whether the search waits for the server to finish reading the
    /// project's files.
    pub fn is_indexing(&self) -> bool {
        self.indexing
    }

    /// The last answer for the current search, including an empty answer.
    pub fn results(&self) -> Option<&Results> {
        self.results.as_ref()
    }

    pub fn shows_skeleton(&self) -> bool {
        self.status == Status::Searching && self.results.is_none()
    }

    /// Searches another folder, or none. Lines found in the old one go.
    pub fn set_folder(&mut self, cwd: Option<String>) -> Step {
        if self.cwd == cwd {
            return self.idle_step();
        }
        self.cwd = cwd;
        self.results = None;
        self.restart()
    }

    /// Takes a new query or options.
    pub fn set_query(&mut self, query: Query) -> Step {
        if self.query != query {
            self.query = query;
            self.results = None;
        } else if matches!(self.status, Status::Searching | Status::Done) {
            return self.idle_step();
        }
        self.restart()
    }

    /// The step for a change that changed nothing: keep waiting on the
    /// current request.
    fn idle_step(&self) -> Step {
        match self.status {
            Status::Searching => Step::Wait(Ticket(self.current)),
            _ => Step::Cancel,
        }
    }

    fn restart(&mut self) -> Step {
        self.current += 1;
        self.indexing = false;
        if self.cwd.is_none() || self.query.is_blank() {
            self.status = Status::Idle;
            self.results = None;
            return Step::Cancel;
        }
        if self.query.is_too_long() {
            self.status = Status::TooLong;
            return Step::Cancel;
        }
        self.status = Status::Searching;
        Step::Wait(Ticket(self.current))
    }

    /// What to send once the wait for `ticket` is over, or `None` when the
    /// query changed since.
    pub fn due(&self, ticket: Ticket) -> Option<(Ticket, SearchContentsInput)> {
        let cwd = self.cwd.as_deref()?;
        (ticket.0 == self.current && self.status == Status::Searching)
            .then(|| (ticket, self.query.input(cwd)))
    }

    /// Takes the server's answer to `ticket`.
    pub fn receive(
        &mut self,
        ticket: Ticket,
        answer: Result<SearchContentsResult, Failure>,
    ) -> Received {
        if ticket.0 != self.current || self.status != Status::Searching {
            return Received::Stale;
        }
        match answer {
            Ok(result) => {
                self.indexing = false;
                self.status = Status::Done;
                self.results = Some(Results::new(result, &self.query));
                Received::Shown
            }
            Err(Failure::Indexing) => {
                // Still searching, as far as the user is concerned.
                self.indexing = true;
                Received::Retry(ticket)
            }
            Err(failure) => {
                self.indexing = false;
                self.status = Status::Failed(failure);
                self.results = None;
                Received::Shown
            }
        }
    }
}

/// The lines one answer found, grouped by file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Results {
    pub groups: Vec<FileGroup>,
    /// Matching lines, over every file.
    pub line_count: usize,
    /// Whether more lines matched than the server sent.
    pub truncated: bool,
    /// Why the regular expression was not valid, when the server searched
    /// for it as plain text instead.
    pub invalid_regex: Option<String>,
}

impl Results {
    fn new(result: SearchContentsResult, query: &Query) -> Self {
        let line_count = result.matches.len();
        Self {
            groups: group(result.matches),
            line_count,
            truncated: result.truncated,
            invalid_regex: result.regex_fallback_error.filter(|_| query.options.regex),
        }
    }

    pub fn file_count(&self) -> usize {
        self.groups.len()
    }

    /// The rows to list: each file, then its lines unless it is collapsed.
    pub fn rows(&self, collapsed: &HashSet<String>) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.groups.len() + self.line_count);
        for (file, group) in self.groups.iter().enumerate() {
            rows.push(Row::File(file));
            if !collapsed.contains(&group.path) {
                rows.extend((0..group.lines.len()).map(|line| Row::Line(file, line)));
            }
        }
        rows
    }
}

/// One row of the list, by its place in [`Results::groups`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    File(usize),
    /// A file's line, by the file's place and the line's place in it.
    Line(usize, usize),
}

/// A file and its matching lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileGroup {
    /// Relative to the folder searched.
    pub path: String,
    pub name: String,
    /// The folder it is in, or empty at the top.
    pub folder: String,
    pub lines: Vec<Line>,
}

/// A matching line, as a row shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Counted from one.
    pub number: u32,
    /// The part of the line a row shows.
    pub text: String,
    /// Where the matches are in `text`, as byte ranges, in order and apart.
    pub highlights: Vec<Range<usize>>,
}

/// Groups the server's lines by file. Files keep the order of their first
/// line, and lines their order within a file, as upstream lists them.
pub fn group(matches: Vec<ContentMatch>) -> Vec<FileGroup> {
    let mut groups: Vec<FileGroup> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = Default::default();
    for found in matches {
        let ranges = highlight_ranges(&found.line_content, &found.match_ranges);
        let (text, highlights) = preview(&found.line_content, &ranges);
        let line = Line {
            number: found.line_number,
            text,
            highlights,
        };
        match index.get(&found.path) {
            Some(&at) => groups[at].lines.push(line),
            None => {
                index.insert(found.path.clone(), groups.len());
                let (folder, name) = match found.path.rsplit_once('/') {
                    Some((folder, name)) => (folder.to_owned(), name.to_owned()),
                    None => (String::new(), found.path.clone()),
                };
                groups.push(FileGroup {
                    path: found.path,
                    name,
                    folder,
                    lines: vec![line],
                });
            }
        }
    }
    groups
}

/// The server's match ranges, which count UTF-16 code units as JavaScript
/// does, as byte ranges of `line`: kept inside it, on character boundaries,
/// sorted, with empty ones dropped and overlapping ones merged.
pub fn highlight_ranges(line: &str, ranges: &[MatchRange]) -> Vec<Range<usize>> {
    let units: Vec<Range<usize>> = ranges.iter().map(|range| range.start..range.end).collect();
    // Merged first, the ends only grow, so one walk of the line finds them all.
    let mut walk = Utf16Walk::new(line);
    let bytes: Vec<Range<usize>> = merge(units)
        .into_iter()
        .map(|range| walk.byte(range.start, false)..walk.byte(range.end, true))
        .collect();
    // Rounding out to whole characters can make neighbours touch.
    merge(bytes)
}

/// `ranges` without empty ones, sorted, with those that overlap or touch
/// made one.
fn merge(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.retain(|range| range.end > range.start);
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// Finds the byte offsets of UTF-16 offsets that never go back.
struct Utf16Walk<'a> {
    line: &'a str,
    chars: std::iter::Peekable<std::str::CharIndices<'a>>,
    /// UTF-16 units before the next character.
    units: usize,
}

impl<'a> Utf16Walk<'a> {
    fn new(line: &'a str) -> Self {
        Self {
            line,
            chars: line.char_indices().peekable(),
            units: 0,
        }
    }

    /// The byte offset of `utf16`, past the end at the end. An offset inside
    /// a character of two units moves to its start, or to its end when
    /// `round_up`.
    fn byte(&mut self, utf16: usize, round_up: bool) -> usize {
        while let Some(&(byte, c)) = self.chars.peek() {
            if self.units >= utf16 {
                return byte;
            }
            let after = self.units + c.len_utf16();
            if after > utf16 {
                return if round_up { byte + c.len_utf8() } else { byte };
            }
            self.units = after;
            self.chars.next();
        }
        self.line.len()
    }
}

/// The part of `line` a row shows, with `highlights` moved to match: without
/// the indent and line end, starting a little before the first match when it
/// is far in, and cut short when long. A cut shows as `…`, and a tab as
/// [`TAB_WIDTH`] spaces, since a row draws a tab as nothing.
pub fn preview(line: &str, highlights: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
    let line = line.trim_end_matches(['\r', '\n']);
    let mut start = line.len() - line.trim_start().len();
    let mut lead = "";
    if let Some(first) = highlights.first() {
        let first = first.start.max(start);
        if line[start..first].chars().count() > LEAD_CHARS {
            // Back from the match by a few characters, on a boundary.
            start = line[..first]
                .char_indices()
                .rev()
                .nth(CONTEXT_CHARS - 1)
                .map_or(start, |(byte, _)| byte);
            lead = "…";
        }
    }
    let end = line[start..]
        .char_indices()
        .nth(PREVIEW_MAX_CHARS)
        .map_or(line.len(), |(byte, _)| start + byte);
    let tail = if end < line.len() { "…" } else { "" };
    let text = format!("{lead}{}{tail}", &line[start..end]);
    let shift = lead.len();
    let highlights: Vec<Range<usize>> = highlights
        .iter()
        .filter_map(|range| {
            let from = range.start.max(start);
            let to = range.end.min(end);
            (to > from).then(|| from - start + shift..to - start + shift)
        })
        .collect();
    expand_tabs(text, highlights)
}

/// The spaces a tab in a row takes.
pub const TAB_WIDTH: usize = 4;

/// `text` with each tab as [`TAB_WIDTH`] spaces, and `highlights` moved to
/// match.
fn expand_tabs(text: String, highlights: Vec<Range<usize>>) -> (String, Vec<Range<usize>>) {
    if !text.contains('\t') {
        return (text, highlights);
    }
    let tabs: Vec<usize> = text.match_indices('\t').map(|(byte, _)| byte).collect();
    // Each tab before an offset moves it by the spaces added in its place.
    let moved =
        |offset: usize| offset + tabs.partition_point(|&tab| tab < offset) * (TAB_WIDTH - 1);
    let highlights = highlights
        .into_iter()
        .map(|range| moved(range.start)..moved(range.end))
        .collect();
    (text.replace('\t', &" ".repeat(TAB_WIDTH)), highlights)
}

/// `path` under `folder`, as the server reads it.
pub fn absolute_path(folder: &str, path: &str) -> String {
    format!("{}/{path}", folder.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn found(path: &str, line: u32, content: &str, ranges: &[(usize, usize)]) -> ContentMatch {
        ContentMatch {
            path: path.to_owned(),
            line_number: line,
            line_content: content.to_owned(),
            match_ranges: ranges
                .iter()
                .map(|&(start, end)| MatchRange { start, end })
                .collect(),
        }
    }

    fn marked(line: &Line) -> Vec<&str> {
        line.highlights
            .iter()
            .map(|range| &line.text[range.clone()])
            .collect()
    }

    fn query(text: &str) -> Query {
        Query {
            text: text.to_owned(),
            options: Options::default(),
        }
    }

    fn answer(matches: Vec<ContentMatch>) -> Result<SearchContentsResult, Failure> {
        Ok(SearchContentsResult {
            matches,
            truncated: false,
            regex_fallback_error: None,
        })
    }

    fn ready(search: &mut Search, text: &str) -> Ticket {
        match search.set_query(query(text)) {
            Step::Wait(ticket) => ticket,
            Step::Cancel => panic!("{text:?} should search"),
        }
    }

    #[test]
    fn files_keep_the_order_of_their_first_line() {
        let groups = group(vec![
            found("src/b.rs", 3, "b one", &[(0, 1)]),
            found("a.rs", 9, "a", &[(0, 1)]),
            found("src/b.rs", 1, "b two", &[(0, 1)]),
        ]);
        let order: Vec<(&str, Vec<u32>)> = groups
            .iter()
            .map(|group| {
                (
                    group.path.as_str(),
                    group.lines.iter().map(|line| line.number).collect(),
                )
            })
            .collect();
        assert_eq!(order, [("src/b.rs", vec![3, 1]), ("a.rs", vec![9])]);
        assert_eq!(
            (groups[0].folder.as_str(), groups[0].name.as_str()),
            ("src", "b.rs")
        );
        assert_eq!(
            (groups[1].folder.as_str(), groups[1].name.as_str()),
            ("", "a.rs")
        );
    }

    #[test]
    fn a_collapsed_file_lists_without_its_lines() {
        let results = Results::new(
            answer(vec![
                found("a.rs", 1, "x", &[(0, 1)]),
                found("a.rs", 2, "x", &[(0, 1)]),
                found("b.rs", 1, "x", &[(0, 1)]),
            ])
            .unwrap(),
            &query("x"),
        );
        assert_eq!(
            results.rows(&HashSet::new()),
            [
                Row::File(0),
                Row::Line(0, 0),
                Row::Line(0, 1),
                Row::File(1),
                Row::Line(1, 0)
            ]
        );
        let collapsed = HashSet::from(["a.rs".to_owned()]);
        assert_eq!(
            results.rows(&collapsed),
            [Row::File(0), Row::File(1), Row::Line(1, 0)]
        );
        assert_eq!((results.file_count(), results.line_count), (2, 3));
    }

    #[test]
    fn korean_matches_are_marked_by_character_not_byte() {
        // "검색" starts at the 4th UTF-16 unit, the 10th byte.
        let line = "한글로 검색해요";
        assert_eq!(
            highlight_ranges(line, &[MatchRange { start: 4, end: 6 }]),
            vec![10..16]
        );
        let groups = group(vec![found("k.md", 1, line, &[(4, 6)])]);
        assert_eq!(marked(&groups[0].lines[0]), ["검색"]);
    }

    #[test]
    fn a_character_of_two_units_is_marked_whole() {
        // The emoji is two UTF-16 units and four bytes.
        let line = "a😀b";
        assert_eq!(
            highlight_ranges(line, &[MatchRange { start: 1, end: 3 }]),
            vec![1..5]
        );
        // A range that splits it still marks it whole.
        assert_eq!(
            highlight_ranges(line, &[MatchRange { start: 2, end: 3 }]),
            vec![1..5]
        );
        assert_eq!(
            highlight_ranges(line, &[MatchRange { start: 3, end: 4 }]),
            vec![5..6]
        );
    }

    #[test]
    fn ranges_are_sorted_merged_and_kept_in_the_line() {
        let ranges = [
            MatchRange { start: 6, end: 8 },
            MatchRange { start: 0, end: 2 },
            MatchRange { start: 1, end: 3 },
            MatchRange { start: 4, end: 4 },
            MatchRange { start: 7, end: 50 },
        ];
        assert_eq!(highlight_ranges("abcdefghij", &ranges), [0..3, 6..10]);
    }

    #[test]
    fn a_row_drops_the_indent_and_keeps_the_marks() {
        let groups = group(vec![found(
            "a.rs",
            1,
            "        let 검색 = 1;\r\n",
            &[(12, 14)],
        )]);
        let line = &groups[0].lines[0];
        assert_eq!(line.text, "let 검색 = 1;");
        assert_eq!(marked(line), ["검색"]);
    }

    #[test]
    fn a_tab_takes_spaces_and_the_marks_move_with_it() {
        let groups = group(vec![found("a.go", 1, "\tx :=\t검색", &[(5, 8)])]);
        let line = &groups[0].lines[0];
        assert_eq!(line.text, "x :=    검색");
        assert_eq!(marked(line), ["    검색"]);
    }

    #[test]
    fn a_match_far_in_shows_with_a_little_before_it() {
        let content = format!("{}가나다 needle end", "한".repeat(LEAD_CHARS));
        let start = content
            .encode_utf16()
            .position(|unit| unit == u16::from(b'n'))
            .unwrap();
        let groups = group(vec![found("a.txt", 1, &content, &[(start, start + 6)])]);
        let line = &groups[0].lines[0];
        assert!(line.text.starts_with('…'));
        assert!(line.text.ends_with("가나다 needle end"));
        assert_eq!(
            line.text.chars().count(),
            1 + CONTEXT_CHARS + "needle end".len()
        );
        assert_eq!(marked(line), ["needle"]);
    }

    #[test]
    fn a_match_a_row_has_room_for_keeps_the_line_whole() {
        let content = format!("{}검색", "x".repeat(LEAD_CHARS));
        let groups = group(vec![found(
            "a.txt",
            1,
            &content,
            &[(LEAD_CHARS, LEAD_CHARS + 2)],
        )]);
        assert_eq!(groups[0].lines[0].text, content);
    }

    #[test]
    fn a_long_line_is_cut_and_marks_past_the_cut_go() {
        let content = "x".repeat(PREVIEW_MAX_CHARS + 100);
        let far = PREVIEW_MAX_CHARS + 50;
        let groups = group(vec![found(
            "min.js",
            1,
            &content,
            &[
                (0, 1),
                (PREVIEW_MAX_CHARS - 1, PREVIEW_MAX_CHARS + 1),
                (far, far + 1),
            ],
        )]);
        let line = &groups[0].lines[0];
        assert!(line.text.ends_with('…'));
        assert_eq!(
            line.highlights,
            [0..1, PREVIEW_MAX_CHARS - 1..PREVIEW_MAX_CHARS]
        );
    }

    #[test]
    fn typing_waits_and_only_the_latest_query_is_sent() {
        let mut search = Search::default();
        search.set_folder(Some("/repo".to_owned()));
        let first = ready(&mut search, "fo");
        let second = ready(&mut search, "foo");
        // The wait for the earlier keys ends with nothing to send.
        assert_eq!(search.due(first), None);
        let (ticket, input) = search.due(second).unwrap();
        assert_eq!(ticket, second);
        assert_eq!((input.cwd.as_str(), input.query.as_str()), ("/repo", "foo"));
        assert_eq!(input.limit, RESULT_LIMIT);
    }

    #[test]
    fn an_answer_to_a_replaced_query_is_dropped() {
        let mut search = Search::default();
        search.set_folder(Some("/repo".to_owned()));
        let old = ready(&mut search, "old");
        let new = ready(&mut search, "new");
        let stale = search.receive(old, answer(vec![found("a", 1, "old", &[(0, 3)])]));
        assert_eq!(stale, Received::Stale);
        assert_eq!(search.status(), &Status::Searching);
        assert_eq!(
            search.receive(new, answer(vec![found("b", 1, "new", &[(0, 3)])])),
            Received::Shown
        );
        assert_eq!(search.results().unwrap().groups[0].path, "b");
        // A late copy of the same answer changes nothing.
        assert_eq!(search.receive(new, answer(Vec::new())), Received::Stale);
    }

    #[test]
    fn a_different_query_starts_without_the_previous_lines() {
        let mut search = Search::default();
        assert!(!search.shows_skeleton());
        search.set_folder(Some("/repo".to_owned()));
        let ticket = ready(&mut search, "a");
        assert!(search.shows_skeleton());
        search.receive(ticket, answer(vec![found("a", 1, "a", &[(0, 1)])]));
        assert_eq!(search.set_query(query("a")), Step::Cancel);
        assert!(search.results().is_some());
        assert!(!search.shows_skeleton());

        let next = ready(&mut search, "ab");
        assert!(search.results().is_none());
        assert!(search.shows_skeleton());
        search.receive(next, answer(Vec::new()));
        assert!(search.results().unwrap().groups.is_empty());
        assert!(!search.shows_skeleton());
    }

    #[test]
    fn clearing_the_query_cancels_the_request_out() {
        let mut search = Search::default();
        search.set_folder(Some("/repo".to_owned()));
        let ticket = ready(&mut search, "abc");
        assert_eq!(search.set_query(query("   ")), Step::Cancel);
        assert_eq!(search.status(), &Status::Idle);
        assert!(!search.shows_skeleton());
        assert_eq!(search.due(ticket), None);
        assert_eq!(search.receive(ticket, answer(Vec::new())), Received::Stale);
    }

    #[test]
    fn spaces_are_sent_as_typed() {
        let mut search = Search::default();
        search.set_folder(Some("/repo".to_owned()));
        let ticket = ready(&mut search, " fn main ");
        assert_eq!(search.due(ticket).unwrap().1.query, " fn main ");
    }

    #[test]
    fn a_query_too_long_is_not_sent() {
        let mut search = Search::default();
        search.set_folder(Some("/repo".to_owned()));
        // 129 characters of two UTF-16 units each pass the server's 256.
        let text = "😀".repeat(129);
        assert_eq!(search.set_query(query(&text)), Step::Cancel);
        assert_eq!(search.status(), &Status::TooLong);
        assert!(!search.shows_skeleton());
    }

    #[test]
    fn a_toggle_searches_again() {
        let mut search = Search::default();
        search.set_folder(Some("/repo".to_owned()));
        let first = ready(&mut search, "Foo");
        search.receive(first, answer(Vec::new()));
        let mut cased = query("Foo");
        cased.options.case_sensitive = true;
        let Step::Wait(second) = search.set_query(cased) else {
            panic!("a toggle should search again");
        };
        assert!(search.due(second).unwrap().1.case_sensitive);
        assert!(search.results().is_none());
        assert!(search.shows_skeleton());
        // The same query again does not.
        let mut same = query("Foo");
        same.options.case_sensitive = true;
        search.receive(second, answer(Vec::new()));
        assert_eq!(search.set_query(same), Step::Cancel);
    }

    #[test]
    fn another_folder_drops_the_old_lines_and_searches_again() {
        let mut search = Search::default();
        search.set_folder(Some("/one".to_owned()));
        let ticket = ready(&mut search, "x");
        search.receive(ticket, answer(vec![found("a", 1, "x", &[(0, 1)])]));
        let Step::Wait(next) = search.set_folder(Some("/two".to_owned())) else {
            panic!("another folder should search again");
        };
        assert!(search.results().is_none());
        assert_eq!(search.due(next).unwrap().1.cwd, "/two");
        assert_eq!(search.set_folder(None), Step::Cancel);
        assert_eq!(search.status(), &Status::Idle);
    }

    #[test]
    fn a_server_still_reading_files_is_asked_again() {
        let mut search = Search::default();
        search.set_folder(Some("/repo".to_owned()));
        let ticket = ready(&mut search, "x");
        let error = RpcError::Failed(json!({
            "_tag": "ProjectSearchContentsError",
            "failure": "search_index_scan_timed_out",
            "message": "Timed out",
        }));
        let received = search.receive(ticket, Err(Failure::from_rpc(&error)));
        assert_eq!(received, Received::Retry(ticket));
        assert!(search.is_indexing());
        assert!(search.shows_skeleton());
        assert!(search.due(ticket).is_some());
        // Typing on drops the retry.
        ready(&mut search, "xy");
        assert_eq!(search.due(ticket), None);
        assert!(!search.is_indexing());
    }

    #[test]
    fn a_failure_shows_in_the_servers_words() {
        let mut search = Search::default();
        search.set_folder(Some("/repo".to_owned()));
        let ticket = ready(&mut search, "x");
        let error = RpcError::Failed(json!({ "message": "No such folder" }));
        search.receive(ticket, Err(Failure::from_rpc(&error)));
        assert!(matches!(
            search.status(),
            Status::Failed(Failure::Other(message)) if message.contains("No such folder")
        ));
        assert!(!search.shows_skeleton());
    }

    #[test]
    fn an_invalid_regex_is_reported_only_in_regex_mode() {
        let result = SearchContentsResult {
            matches: Vec::new(),
            truncated: false,
            regex_fallback_error: Some("unmatched (".to_owned()),
        };
        let mut regex = query("a(");
        assert_eq!(Results::new(result.clone(), &regex).invalid_regex, None);
        regex.options.regex = true;
        assert_eq!(
            Results::new(result, &regex).invalid_regex.as_deref(),
            Some("unmatched (")
        );
    }
}
