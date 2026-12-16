//! A grep tool's text as one result per matched line, ported from
//! `packages/shared/src/grepOutput.ts`.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::js::{DOT, js_trim, js_trim_end, non_space, space, utf16_len, utf16_prefix};

/// `GrepOutputResult`: a matched line, or with no `line` a note about the search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrepOutputResult {
    pub file_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// Search results ride the timeline wire, so matched text shares one budget; later matches keep
/// their file and line without the text.
const PREVIEW_BUDGET_CHARS: usize = 8_000;
const NOTE_MAX_CHARS: usize = 500;

fn regex(pattern: &str) -> Regex {
    #[expect(
        clippy::expect_used,
        reason = "the fixed grep expressions substitute complete whitespace and line-terminator classes at standalone placeholders"
    )]
    let compiled = Regex::new(
        &pattern
            .replace("{s}", &space())
            .replace("{S}", &non_space())
            .replace("{dot}", DOT),
    )
    .expect("the pattern compiles");
    compiled
}

static SUMMARY_LINE: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^(?i-u:Found [0-9]+ (?:match|file)|No (?:files|matches) found)"));
static NOTE_LINE: LazyLock<Regex> = LazyLock::new(|| regex(r"^\({dot}*\)$"));
static FILE_HEADING: LazyLock<Regex> = LazyLock::new(|| regex(r"^File: ({dot}+)$"));
// OpenCode and Gemini put a space after the colon; ripgrep's `--heading` lines start right after
// it.
static NUMBERED_LINE: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^{s}*(?:(?:Line |L)([0-9]+): ?|([0-9]+):)({dot}*)$"));
static CONTEXT_LINE: LazyLock<Regex> = LazyLock::new(|| regex(r"^{s}*[0-9]+-"));
static PATH_LINE_TEXT: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^({S}{dot}*?):([0-9]+):({dot}*)$"));
static COLON_HEADING: LazyLock<Regex> = LazyLock::new(|| regex(r"^({S}{dot}*):$"));
static OPENCODE_NUMBERED_LINE: LazyLock<Regex> = LazyLock::new(|| regex(r"^{s}+Line [0-9]+:"));
static RIPGREP_NUMBERED_LINE: LazyLock<Regex> = LazyLock::new(|| regex(r"^[0-9]+:"));
static HAS_SPACE: LazyLock<Regex> = LazyLock::new(|| regex(r"{s}"));

#[derive(Clone, Copy, PartialEq, Eq)]
enum RipgrepFormat {
    Heading,
    Inline,
}

struct Match {
    file_name: String,
    line: f64,
    text: String,
}

/// `Number(digits)`.
fn number(digits: &str) -> f64 {
    digits.parse().unwrap_or(f64::NAN)
}

/// `parseGrepOutput`: grep tool text as one result per matched line, from ripgrep's
/// `path:line:text` and `--heading` forms, OpenCode's `path:` / `Line N: text`, and Gemini's
/// `File: path` / `LN: text`. `None` unless every line fits, so listings, errors and prose stay
/// as the provider wrote them. Parenthesized notes such as truncation warnings stay, as one
/// line-less result on `root`.
///
/// A line number past `u64::MAX`, which JavaScript would print in its rounded form, saturates.
pub fn parse_grep_output(output: &str, root: &str) -> Option<Vec<GrepOutputResult>> {
    let mut matches: Vec<Match> = Vec::new();
    let mut notes: Vec<&str> = Vec::new();
    let mut file: Option<String> = None;
    let mut ripgrep_format: Option<RipgrepFormat> = None;
    // `output.split(/\r?\n/)`.
    let lines: Vec<&str> = output
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    for (index, &line) in lines.iter().enumerate() {
        let trimmed = js_trim(line);
        if trimmed.is_empty() {
            // ripgrep separates file groups with a blank line. OpenCode also uses blanks within
            // a group.
            if ripgrep_format == Some(RipgrepFormat::Heading) {
                file = None;
            }
            continue;
        }
        if trimmed == "--" || trimmed == "---" || SUMMARY_LINE.is_match(trimmed) {
            continue;
        }
        if let Some(heading) = FILE_HEADING.captures(trimmed) {
            file = Some(heading[1].to_owned());
            ripgrep_format = None;
            continue;
        }
        if let Some(file) = &file
            && let Some(numbered) = NUMBERED_LINE.captures(line)
        {
            let digits = numbered
                .get(1)
                .or_else(|| numbered.get(2))
                .map_or("", |m| m.as_str());
            matches.push(Match {
                file_name: file.clone(),
                line: number(digits),
                text: numbered.get(3).map_or("", |m| m.as_str()).to_owned(),
            });
            continue;
        }
        // ripgrep context lines (`N-text`) can't be told apart from a file named like one.
        if file.is_some() && CONTEXT_LINE.is_match(line) {
            return None;
        }
        let next_line = lines.get(index + 1).copied().unwrap_or("");
        // `dir/a:12:b.txt:` is both an inline match and an OpenCode heading; an indented
        // `Line N:` next decides.
        let colon_heading = COLON_HEADING.captures(js_trim_end(line));
        let inline = if colon_heading.is_some() && OPENCODE_NUMBERED_LINE.is_match(next_line) {
            None
        } else {
            PATH_LINE_TEXT.captures(line)
        };
        if ripgrep_format != Some(RipgrepFormat::Inline)
            && RIPGREP_NUMBERED_LINE.is_match(next_line)
        {
            // Two inline rows can also look like a bare heading and its numbered match.
            if ripgrep_format.is_none()
                && PATH_LINE_TEXT.is_match(next_line)
                && PATH_LINE_TEXT.is_match(trimmed)
            {
                return None;
            }
            file = Some(line.to_owned());
            ripgrep_format = Some(RipgrepFormat::Heading);
            continue;
        }
        if let Some(inline) = inline {
            ripgrep_format = Some(RipgrepFormat::Inline);
            matches.push(Match {
                file_name: inline[1].to_owned(),
                line: number(&inline[2]),
                text: inline[3].to_owned(),
            });
            continue;
        }
        if let Some(colon_heading) = colon_heading {
            file = Some(colon_heading[1].to_owned());
            ripgrep_format = None;
            continue;
        }
        if NOTE_LINE.is_match(trimmed) {
            notes.push(trimmed);
            continue;
        }
        // With no numbered match after it, only a space-free bare path can be a heading.
        if !HAS_SPACE.is_match(js_trim_end(line)) {
            file = Some(line.to_owned());
            ripgrep_format = None;
            continue;
        }
        return None;
    }
    if matches.is_empty()
        || matches
            .iter()
            .any(|m| m.line < 1.0 || js_trim(&m.file_name).is_empty())
    {
        return None;
    }
    let joined_notes = notes.join("\n");
    // `slice(0, 500)`, one unit shorter where that would split a surrogate pair.
    let note = utf16_prefix(&joined_notes, NOTE_MAX_CHARS);
    let mut budget = PREVIEW_BUDGET_CHARS as i64 - utf16_len(note) as i64;
    let mut results: Vec<GrepOutputResult> = matches
        .into_iter()
        .map(|m| {
            let length = utf16_len(&m.text) as i64;
            let fits = length <= budget;
            if fits {
                budget -= length;
            }
            GrepOutputResult {
                file_name: m.file_name,
                line: Some(m.line as u64),
                preview: fits.then_some(m.text),
            }
        })
        .collect();
    if !note.is_empty() {
        results.push(GrepOutputResult {
            file_name: root.to_owned(),
            line: None,
            preview: Some(note.to_owned()),
        });
    }
    Some(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(file_name: &str, line: u64, preview: &str) -> GrepOutputResult {
        GrepOutputResult {
            file_name: file_name.to_owned(),
            line: Some(line),
            preview: Some(preview.to_owned()),
        }
    }

    fn note(file_name: &str, preview: &str) -> GrepOutputResult {
        GrepOutputResult {
            file_name: file_name.to_owned(),
            line: None,
            preview: Some(preview.to_owned()),
        }
    }

    #[test]
    fn reads_opencodes_grep_output() {
        let output = [
            "Found 3 matches",
            "/repo/src/one.ts:",
            "  Line 1: export const heading = \"intro\";",
            "",
            "  Line 3: export const footer = \"outro\";",
            "",
            "",
            "/repo/src/two.ts:",
            "  Line 1: export const second = 2;",
            "",
            "(Results are truncated. Consider using a more specific path or pattern.)",
        ]
        .join("\n");
        assert_eq!(
            parse_grep_output(&output, "/repo/src"),
            Some(vec![
                hit("/repo/src/one.ts", 1, "export const heading = \"intro\";"),
                hit("/repo/src/one.ts", 3, "export const footer = \"outro\";"),
                hit("/repo/src/two.ts", 1, "export const second = 2;"),
                note(
                    "/repo/src",
                    "(Results are truncated. Consider using a more specific path or pattern.)"
                ),
            ])
        );
        assert_eq!(
            parse_grep_output(
                "Found 1 matches\n/tmp/a:12:b.txt:\n  Line 2: needle second\n",
                "/tmp"
            ),
            Some(vec![hit("/tmp/a:12:b.txt", 2, "needle second")])
        );
    }

    #[test]
    fn reads_ripgreps_inline_and_heading_forms() {
        let cases: Vec<(&str, Vec<GrepOutputResult>)> = vec![
            (
                "src/a.ts:4:const a = 1;\nC:\\w\\b.ts:9:b: 2",
                vec![
                    hit("src/a.ts", 4, "const a = 1;"),
                    hit("C:\\w\\b.ts", 9, "b: 2"),
                ],
            ),
            ("/tmp/a:12:b.txt:", vec![hit("/tmp/a", 12, "b.txt:")]),
            (
                "a.ts:1:needle:\nLine 2:3:needle",
                vec![hit("a.ts", 1, "needle:"), hit("Line 2", 3, "needle")],
            ),
            (
                "src/a.ts\n4:  const a = 1;\n7:a();",
                vec![
                    hit("src/a.ts", 4, "  const a = 1;"),
                    hit("src/a.ts", 7, "a();"),
                ],
            ),
            (
                "docs/Release notes.md \n2:match\n\ndocs/Release notes.md\n6:another match",
                vec![
                    hit("docs/Release notes.md ", 2, "match"),
                    hit("docs/Release notes.md", 6, "another match"),
                ],
            ),
            (
                "README.md\n1:needle first\n\ndocs/Release notes:12:draft.md\n2:needle second\n",
                vec![
                    hit("README.md", 1, "needle first"),
                    hit("docs/Release notes:12:draft.md", 2, "needle second"),
                ],
            ),
            (
                "README.md\n1:needle first\n\n2026:12:draft.md\n2:at 10:30:00 needle",
                vec![
                    hit("README.md", 1, "needle first"),
                    hit("2026:12:draft.md", 2, "at 10:30:00 needle"),
                ],
            ),
            (
                "(notes:12:draft.md)\n2:needle",
                vec![hit("(notes:12:draft.md)", 2, "needle")],
            ),
            (" notes.md\n2:needle", vec![hit(" notes.md", 2, "needle")]),
            (
                "a.ts:1:first\na.ts:2:second\n2026:notes.md:3:third",
                vec![
                    hit("a.ts", 1, "first"),
                    hit("a.ts", 2, "second"),
                    hit("2026:notes.md", 3, "third"),
                ],
            ),
        ];
        for (output, expected) in cases {
            assert_eq!(parse_grep_output(output, "."), Some(expected), "{output}");
        }
    }

    #[test]
    fn reads_geminis_file_and_l_numbered_form() {
        let output = [
            "Found 2 matches for pattern \"needle\" in path \"src\":",
            "---",
            "File: one.ts",
            "L2: const needle = 1;",
            "---",
            "File: two.ts",
            "L7: needle();",
            "---",
        ]
        .join("\n");
        assert_eq!(
            parse_grep_output(&output, "src"),
            Some(vec![
                hit("one.ts", 2, "const needle = 1;"),
                hit("two.ts", 7, "needle();"),
            ])
        );
    }

    #[test]
    fn leaves_listings_errors_and_ambiguous_text_raw() {
        for output in [
            "Contents of /repo:\n  [DIR] .git\n  [FILE] README.md",
            "ripgrep failed: invalid regex",
            "Text output\n  Line 2: not a grep match",
            "/repo/a.ts\n/repo/b.ts",
            "No files found",
            "a.ts\n1-before\n2:needle",
            "a.ts:0:needle",
            "docs/notes:12:draft.md\n2:10:needle",
            "docs/notes:12:draft.md\n2:at 10:30:00 needle",
            "a.ts:1:first\n2026:3:second",
            "a.ts:1:first\n2026:notes.md:3:second",
            " notes.md:1:first\n2026:3:second",
        ] {
            assert_eq!(parse_grep_output(output, "/repo"), None, "{output}");
        }
    }

    #[test]
    fn keeps_file_and_line_once_the_matched_text_exceeds_its_budget() {
        let long = "x".repeat(5_000);
        assert_eq!(
            parse_grep_output(&format!("a.ts:1:{long}\na.ts:2:{long}\na.ts:3:short"), "."),
            Some(vec![
                hit("a.ts", 1, &long),
                GrepOutputResult {
                    file_name: "a.ts".to_owned(),
                    line: Some(2),
                    preview: None,
                },
                hit("a.ts", 3, "short"),
            ])
        );
    }

    #[test]
    fn counts_notes_against_the_budget() {
        let results =
            parse_grep_output(&format!("a.ts:1:x\n({})", "n".repeat(9_000)), ".").unwrap();
        assert_eq!(results[0], hit("a.ts", 1, "x"));
        assert_eq!(results[1].preview.as_ref().map(|p| utf16_len(p)), Some(500));
    }

    #[test]
    fn keeps_whole_characters_when_truncating_a_note() {
        for (padding, preview) in [
            (498, format!("({}", "x".repeat(498))),
            (497, format!("({}\u{1F680}", "x".repeat(497))),
        ] {
            assert_eq!(
                parse_grep_output(
                    &format!("a.ts:1:hit\n({}\u{1F680})", "x".repeat(padding)),
                    "."
                ),
                Some(vec![hit("a.ts", 1, "hit"), note(".", &preview)])
            );
        }
    }
}
