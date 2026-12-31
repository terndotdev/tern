//! Content search: fff's grep once its content index is ready, `git grep`
//! until then, both shaped as upstream shapes them.

use std::time::{Duration, Instant};

use fff_search::{GrepMode, GrepSearchOptions, parse_grep_query};
use serde_json::{Map, Value, json};

use super::finder::{Index, IndexError, is_ignored_path};
use super::text::{Utf16Line, cut_utf16, utf16_len_of_prefix, utf16_offset};
use crate::git;

const MAX_MATCHES_PER_FILE: usize = 100;
const GIT_GREP_MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
/// fff's `lineContent` cap; matches past it are reported without ranges.
const LINE_MAX_LENGTH: usize = 512;
const FFF_MAX_FILE_SIZE: u64 = 10 * 1024 * 1024;

pub struct Query<'a> {
    pub query: &'a str,
    pub limit: usize,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Range {
    start: usize,
    end: usize,
}

struct Match {
    path: String,
    line_number: u64,
    line_content: String,
    ranges: Vec<Range>,
}

fn is_ascii_word(query: &str) -> bool {
    !query.is_empty()
        && query
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// The query fff is given, and whether it is a regex.
fn content_search_query(input: &Query<'_>, use_regex: bool) -> (String, bool) {
    if input.case_sensitive {
        (input.query.to_owned(), use_regex)
    } else if use_regex {
        (format!("(?i){}", input.query), true)
    } else {
        (input.query.to_lowercase(), false)
    }
}

/// A whole-word search for an ASCII word asks fff for the word itself, so
/// substring hits are dropped natively. `-u` keeps `\b` and `i` to ASCII.
fn whole_word_pattern(query: &str, case_sensitive: bool) -> String {
    format!(
        "(?{}-u)\\b{query}\\b",
        if case_sensitive { "" } else { "i" }
    )
}

/// The word's hits in the line, ASCII case folded unless case sensitive, as
/// a JavaScript regex without the `u` flag folds.
fn word_ranges(line: &str, word: &str, case_sensitive: bool) -> Vec<Range> {
    let haystack = line.as_bytes();
    let needle = word.as_bytes();
    let mut ranges = Vec::new();
    let mut start = 0;
    while start + needle.len() <= haystack.len() {
        let candidate = &haystack[start..start + needle.len()];
        let hit = if case_sensitive {
            candidate == needle
        } else {
            candidate.eq_ignore_ascii_case(needle)
        };
        if hit {
            ranges.push(Range {
                start: utf16_offset(line, start),
                end: utf16_offset(line, start + needle.len()),
            });
            start += needle.len();
        } else {
            start += 1;
        }
    }
    ranges
}

/// fff's byte ranges as string offsets.
fn byte_ranges_to_utf16(line: &str, ranges: &[(u32, u32)]) -> Vec<Range> {
    ranges
        .iter()
        .map(|(start, end)| Range {
            start: utf16_len_of_prefix(line.as_bytes(), *start as usize),
            end: utf16_len_of_prefix(line.as_bytes(), *end as usize),
        })
        .collect()
}

/// Upstream's `searchContents` on one index. What is not found within `budget` is left out, and
/// the answer says so.
pub fn search(index: &Index, input: &Query<'_>, budget: Duration) -> Result<Value, IndexError> {
    if !index.is_content_index_ready()? {
        if let Some(result) = search_with_git(index, input) {
            return Ok(result);
        }
        match index.wait_for_index_ready() {
            Ok(true) => {}
            Ok(false) => return Err(IndexError::ScanTimedOut),
            Err(reason) => return Err(IndexError::SearchFailed { reason }),
        }
        index.mark_content_index_ready();
    }
    let ignored = index.ignored_paths()?;
    // fff reads glob and path syntax out of a query even in regex mode, so
    // only a bare word qualifies.
    let prefilter = input.whole_word && !input.use_regex && is_ascii_word(input.query);
    let (mut search_query, mut regex_mode) = if prefilter {
        (whole_word_pattern(input.query, input.case_sensitive), true)
    } else {
        content_search_query(input, input.use_regex)
    };
    let deadline = Instant::now() + budget;
    // Cursors advance per file; whole-word filtering needs enough raw
    // candidates before advancing.
    let raw_page_size = if input.whole_word {
        input.limit.max(MAX_MATCHES_PER_FILE)
    } else {
        input.limit
    };
    let mut matches: Vec<Match> = Vec::new();
    let mut cursor: Option<usize> = None;
    let mut regex_fallback_error: Option<String> = None;
    loop {
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_secs_f64()
            * 1000.0;
        let page_budget = (remaining.ceil() as u64).max(1);
        let page = grep(
            index,
            &search_query,
            regex_mode,
            !input.case_sensitive && !regex_mode,
            raw_page_size,
            cursor,
            page_budget,
        )
        .map_err(|reason| IndexError::SearchFailed { reason })?;
        // fff searches an invalid pattern as a literal, which would keep the
        // `(?i)` prefix.
        let retry_literally =
            regex_mode && !input.case_sensitive && page.regex_fallback_error.is_some();
        if retry_literally {
            regex_fallback_error = page.regex_fallback_error;
            (search_query, regex_mode) = content_search_query(input, false);
            continue;
        }
        for hit in page.matches {
            if is_ignored_path(&ignored, &hit.path) {
                continue;
            }
            let line = Utf16Line::new(&hit.line_content);
            let ranges: Vec<Range> = if prefilter {
                word_ranges(&hit.line_content, input.query, input.case_sensitive)
            } else {
                byte_ranges_to_utf16(&hit.line_content, &hit.byte_ranges)
            }
            .into_iter()
            .filter(|range| !input.whole_word || line.is_whole_word(range.start, range.end))
            .collect();
            // fff reports hits past its line cap with no ranges, so whole
            // words cannot be verified there.
            if input.whole_word && ranges.is_empty() {
                continue;
            }
            matches.push(Match {
                path: hit.path,
                line_number: hit.line_number,
                line_content: hit.line_content,
                ranges,
            });
        }
        cursor = page.next_cursor;
        if regex_fallback_error.is_none() {
            regex_fallback_error = page.regex_fallback_error;
        }
        if !(matches.len() < input.limit && cursor.is_some() && Instant::now() < deadline) {
            break;
        }
    }
    let truncated = matches.len() > input.limit || cursor.is_some();
    matches.truncate(input.limit);
    Ok(result_value(matches, truncated, regex_fallback_error))
}

fn result_value(
    matches: Vec<Match>,
    truncated: bool,
    regex_fallback_error: Option<String>,
) -> Value {
    let matches: Vec<Value> = matches
        .into_iter()
        .map(|hit| {
            json!({
                "path": hit.path,
                "lineNumber": hit.line_number,
                "lineContent": hit.line_content,
                "matchRanges": hit
                    .ranges
                    .iter()
                    .map(|range| json!({ "start": range.start, "end": range.end }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    let mut value = Map::new();
    value.insert("matches".to_owned(), Value::from(matches));
    value.insert("truncated".to_owned(), Value::from(truncated));
    if let Some(error) = regex_fallback_error {
        value.insert("regexFallbackError".to_owned(), Value::from(error));
    }
    Value::Object(value)
}

struct GrepHit {
    path: String,
    line_number: u64,
    line_content: String,
    byte_ranges: Vec<(u32, u32)>,
}

struct GrepPage {
    matches: Vec<GrepHit>,
    next_cursor: Option<usize>,
    regex_fallback_error: Option<String>,
}

/// One page of fff's grep, as `fff_live_grep` runs it for fff-node.
#[allow(clippy::too_many_arguments)]
fn grep(
    index: &Index,
    query: &str,
    regex_mode: bool,
    smart_case: bool,
    page_size: usize,
    cursor: Option<usize>,
    time_budget_ms: u64,
) -> Result<GrepPage, String> {
    let guard = index.picker().read().map_err(|error| {
        format!("Failed to acquire file picker lock: {error}. Restart the server.")
    })?;
    let picker = guard
        .as_ref()
        .ok_or_else(|| "File picker not initialized. Call fff_create_instance first.".to_owned())?;
    let parsed = parse_grep_query(query);
    let options = GrepSearchOptions {
        max_file_size: FFF_MAX_FILE_SIZE,
        max_matches_per_file: MAX_MATCHES_PER_FILE.min(page_size),
        smart_case,
        casing: None,
        file_offset: cursor.unwrap_or(0),
        page_limit: if page_size == 0 { 50 } else { page_size },
        mode: if regex_mode {
            GrepMode::Regex
        } else {
            GrepMode::PlainText
        },
        time_budget_ms,
        enforce_time_budget: false,
        before_context: 0,
        after_context: 0,
        classify_definitions: false,
        trim_whitespace: false,
        abort_signal: None,
    };
    let result = picker.grep(&parsed, &options);
    Ok(GrepPage {
        matches: result
            .matches
            .iter()
            .map(|hit| GrepHit {
                path: result.files[hit.file_index].relative_path(picker),
                line_number: hit.line_number,
                line_content: hit.line_content.clone(),
                byte_ranges: hit.match_byte_offsets.iter().copied().collect(),
            })
            .collect(),
        next_cursor: (result.next_file_offset > 0).then_some(result.next_file_offset),
        regex_fallback_error: result.regex_fallback_error.clone(),
    })
}

// --- Git -----------------------------------------------------------------

struct GitGrep<'a> {
    pattern: &'a str,
    regex_mode: bool,
    ignore_case: bool,
    only_matching: bool,
    whole_word: bool,
}

fn run_git_grep(cwd: &str, options: &GitGrep<'_>) -> Option<git::Output> {
    let max_count = MAX_MATCHES_PER_FILE.to_string();
    let mut args = vec![
        "-c",
        "core.quotePath=false",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "grep.column=false",
        "-c",
        "grep.fullName=false",
        "-c",
        "submodule.recurse=false",
        "grep",
        "--untracked",
        "--no-color",
        "-I",
        "-n",
        "-z",
        "-m",
        &max_count,
    ];
    if options.only_matching {
        args.extend(["-o", "--column"]);
    }
    if options.ignore_case {
        args.push("-i");
    }
    if options.whole_word {
        args.push("-w");
    }
    args.push(if options.regex_mode { "-P" } else { "-F" });
    args.extend(["-e", options.pattern]);
    git::run(git::Run {
        args: &args,
        cwd,
        stdin: None,
        // Antivirus scanning fff's warmup reads slows Git too; a late answer
        // beats a failure.
        timeout: Duration::from_secs(30),
        max_output_bytes: GIT_GREP_MAX_OUTPUT_BYTES,
        allow_non_zero_exit: true,
        env: &[],
    })
}

/// `git grep -z` records: NUL-terminated metadata fields (file names may
/// hold LF), then LF-terminated text.
fn parse_git_grep_records(stdout: &str, field_count: usize, truncated: bool) -> Vec<Vec<&str>> {
    let mut records = Vec::new();
    let mut offset = 0;
    while offset < stdout.len() {
        let mut fields = Vec::with_capacity(field_count);
        let mut complete = true;
        for _ in 0..field_count - 1 {
            match stdout[offset..].find('\0') {
                Some(end) => {
                    fields.push(&stdout[offset..offset + end]);
                    offset += end + 1;
                }
                None => {
                    complete = false;
                    break;
                }
            }
        }
        if !complete {
            break;
        }
        match stdout[offset..].find('\n') {
            Some(end) => {
                fields.push(&stdout[offset..offset + end]);
                records.push(fields);
                offset += end + 1;
            }
            None => {
                if !truncated {
                    fields.push(&stdout[offset..]);
                    records.push(fields);
                }
                break;
            }
        }
    }
    records
}

/// Git before 2.55 reports wrong `--column` values after a line's first
/// match, so later matches are found by their text from the end of the
/// previous one.
fn locate_regex_matches(line: &str, matches: Option<&(usize, Vec<String>)>) -> Vec<Range> {
    let Some((column, texts)) = matches else {
        return Vec::new();
    };
    let units: Vec<u16> = line.encode_utf16().collect();
    let to_index = |byte: usize| utf16_len_of_prefix(line.as_bytes(), byte);
    // The column counts the file's bytes; invalid UTF-8 decodes to U+FFFD,
    // never fewer bytes, so it can only land early.
    let first_start = to_index(column.saturating_sub(1));
    let mut ranges: Vec<Range> = Vec::new();
    for text in texts {
        let needle: Vec<u16> = text.encode_utf16().collect();
        let from = ranges.last().map_or(first_start, |range| range.end);
        match find_units(&units, &needle, from) {
            Some(start) => ranges.push(Range {
                start,
                end: start + needle.len(),
            }),
            None if ranges.is_empty() => {
                // Outside a UTF-8 locale Git can match part of a character.
                let end_byte = column.saturating_sub(1) + text.len();
                ranges.push(Range {
                    start: first_start,
                    end: to_index(end_byte),
                });
            }
            None => break,
        }
    }
    ranges
}

/// `String.prototype.indexOf` over UTF-16 units.
fn find_units(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    let from = from.min(haystack.len());
    if needle.is_empty() {
        return Some(from);
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|position| from + position)
}

/// Content search through `git grep`, while fff's content index builds.
/// `None` when Git cannot search here: not a repository, Git missing, or no
/// PCRE for a regex.
fn search_with_git(index: &Index, input: &Query<'_>) -> Option<Value> {
    let cwd = &index.cwd;
    // As with fff, Git drops substring hits itself; its word bytes are
    // ASCII, so a hit the word check accepts always passes `-w`.
    let whole_word = input.whole_word && !input.use_regex && is_ascii_word(input.query);
    let mut options = GitGrep {
        pattern: input.query,
        regex_mode: input.use_regex,
        ignore_case: !input.case_sensitive,
        only_matching: false,
        whole_word,
    };
    let mut regex_fallback_error = None;
    let mut result = run_git_grep(cwd, &options);
    if options.regex_mode
        && result
            .as_ref()
            .is_some_and(|output| output.exit_code == 128)
    {
        let stderr = &result.as_ref()?.stderr;
        let lower = stderr.to_lowercase();
        if lower.contains("use_libpcre") || lower.contains("perl-compatible") {
            return None;
        }
        // fff searches an invalid pattern as a literal and reports why.
        let first_line = stderr.trim().split('\n').next().unwrap_or_default();
        regex_fallback_error = Some(if first_line.is_empty() {
            "Invalid regex".to_owned()
        } else {
            first_line.to_owned()
        });
        options.regex_mode = false;
        result = run_git_grep(cwd, &options);
    }
    let result = result.filter(|output| output.exit_code <= 1)?;

    // Per line: the first match's byte column and every match's text.
    let mut regex_matches: std::collections::HashMap<(String, String), (usize, Vec<String>)> =
        std::collections::HashMap::new();
    let mut ranges_truncated = false;
    if options.regex_mode {
        // Ranges come from Git too: running the pattern here could differ
        // from PCRE.
        let ranges = run_git_grep(
            cwd,
            &GitGrep {
                only_matching: true,
                ..options
            },
        )
        .filter(|output| output.exit_code <= 1)?;
        ranges_truncated = ranges.stdout_truncated;
        if ranges.exit_code == 0 {
            for record in parse_git_grep_records(&ranges.stdout, 4, ranges.stdout_truncated) {
                let (path, line, column, text) = (record[0], record[1], record[2], record[3]);
                let key = (path.to_owned(), line.to_owned());
                match regex_matches.get_mut(&key) {
                    Some((_, texts)) => texts.push(text.to_owned()),
                    None => {
                        regex_matches
                            .insert(key, (column.parse().unwrap_or(0), vec![text.to_owned()]));
                    }
                }
            }
        }
    }
    let literal = (!options.regex_mode).then(|| {
        regex::RegexBuilder::new(&regex::escape(input.query))
            .case_insensitive(!input.case_sensitive)
            .build()
            .ok()
    });

    let mut decider = index.ignore_decider();
    let mut matches: Vec<Match> = Vec::new();
    let mut ranges_cut_off = false;
    for record in parse_git_grep_records(&result.stdout, 3, result.stdout_truncated) {
        let (path, line_number, raw_line) = (record[0], record[1], record[2]);
        if decider.excludes(path) {
            continue;
        }
        let key = (path.to_owned(), line_number.to_owned());
        // Lines past the cut-off of a truncated ranges run have no ranges.
        if ranges_truncated && !regex_matches.contains_key(&key) {
            ranges_cut_off = true;
            break;
        }
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let line_content = cut_utf16(line, LINE_MAX_LENGTH);
        let line_units = Utf16Line::new(line);
        let ranges: Vec<Range> = match &literal {
            Some(literal) => {
                let target = if input.whole_word { line } else { line_content };
                literal
                    .iter()
                    .flat_map(|regex| regex.find_iter(target))
                    .map(|found| Range {
                        start: utf16_offset(target, found.start()),
                        end: utf16_offset(target, found.end()),
                    })
                    .collect()
            }
            // A match can take in the `\r` of a CRLF line, which `line`
            // leaves out.
            None => {
                let length = line_units.len();
                locate_regex_matches(raw_line, regex_matches.get(&key))
                    .into_iter()
                    .filter(|range| range.start < length)
                    .map(|range| Range {
                        start: range.start,
                        end: range.end.min(length),
                    })
                    .collect()
            }
        };
        let ranges: Vec<Range> = ranges
            .into_iter()
            .filter(|range| !input.whole_word || line_units.is_whole_word(range.start, range.end))
            .collect();
        if input.whole_word && ranges.is_empty() {
            continue;
        }
        let content_length = crate::node::utf16_len(line_content);
        matches.push(Match {
            path: path.to_owned(),
            line_number: line_number.parse().unwrap_or(0),
            line_content: line_content.to_owned(),
            // Like fff, a match that does not fit in the shown line keeps
            // the line without its range.
            ranges: ranges
                .into_iter()
                .filter(|range| range.end <= content_length)
                .collect(),
        });
        if matches.len() > input.limit {
            break;
        }
    }
    let truncated = matches.len() > input.limit || result.stdout_truncated || ranges_cut_off;
    matches.truncate(input.limit);
    Some(result_value(matches, truncated, regex_fallback_error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_grep_records_split_on_nul_then_newline() {
        let stdout = "a.txt\x001\x00hello\nb\nc.txt\x002\x00bye\n";
        assert_eq!(
            parse_git_grep_records(stdout, 3, false),
            vec![vec!["a.txt", "1", "hello"], vec!["b\nc.txt", "2", "bye"]]
        );
        assert_eq!(
            parse_git_grep_records("a\x001\x00part", 3, true),
            Vec::<Vec<&str>>::new()
        );
        assert_eq!(
            parse_git_grep_records("a\x001\x00last", 3, false),
            vec![vec!["a", "1", "last"]]
        );
    }

    #[test]
    fn regex_matches_are_found_after_the_first_column() {
        let found = locate_regex_matches(
            "héllo hello",
            Some(&(1, vec!["héllo".to_owned(), "hello".to_owned()])),
        );
        assert_eq!(
            found,
            vec![Range { start: 0, end: 5 }, Range { start: 6, end: 11 }]
        );
    }

    #[test]
    fn whole_words_fold_only_ascii_case() {
        assert_eq!(
            word_ranges("Hello HELLO héllo", "hello", false),
            vec![Range { start: 0, end: 5 }, Range { start: 6, end: 11 }]
        );
        assert_eq!(
            word_ranges("Hello hello", "hello", true),
            vec![Range { start: 6, end: 11 }]
        );
        assert_eq!(whole_word_pattern("x", false), "(?i-u)\\bx\\b");
    }
}
