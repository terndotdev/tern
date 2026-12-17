//! Where an Antigravity edit lands, ported from `AntigravityEditLocation.ts`. Antigravity reports a
//! replacement as bare old and new snippets; the preview places each at its one match in the file
//! before the edit.

use serde_json::{Map, Value};
use tern_server_acp_core::model::js::utf16_len;
use tern_server_provider::text_diff::{
    Hunk, StructuredPatch, format_patch_file_headers_only, structured_patch,
};

/// Files larger than this stay unread, and their edits unplaced.
const PRE_EDIT_FILE_LIMIT: u64 = 1024 * 1024;
// The live preview runs synchronously. One budget covers every chunk in a call: the generic ACP
// formatter's edit-distance limit, plus a size limit that skips diffing entirely.
const EDIT_DIFF_BUDGET: usize = 1_000;
const EDIT_TEXT_BUDGET: usize = 256 * 1024;
/// jsdiff's default context, which `structuredPatch` uses when it is not given.
const PATCH_CONTEXT: usize = 4;
const SNIPPET_LABEL: &str = " snippet, line unknown";

/// A preview [`antigravity_edit_patch`] makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AntigravityEditPatch {
    /// The unified diff.
    Patch(String),
    /// `ANTIGRAVITY_EDIT_DIFF_OMITTED`: the edit is too large, or too uncertain, to preview
    /// cheaply; the turn's checkpoint diff still shows it.
    Omitted,
}

/// What reads the file an edit changes, before the edit runs.
pub type PreEditFileReader<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The segments between JavaScript's line terminators, as a multiline regex's `^` and `$` see
/// lines: start and end byte offsets.
fn js_line_segments(text: &str) -> Vec<(usize, usize)> {
    let mut segments = Vec::new();
    let mut start = 0;
    for (index, c) in text.char_indices() {
        if matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
            segments.push((start, index));
            start = index + c.len_utf8();
        }
    }
    segments.push((start, text.len()));
    segments
}

/// `isAntigravitySnippetPatch`: true when no chunk could be placed; a patch never mixes placed
/// and unplaced chunks. Upstream reads the first line matching `/^@@ .* @@.*$/m`.
pub fn is_antigravity_snippet_patch(patch: &str) -> bool {
    js_line_segments(patch)
        .into_iter()
        .map(|(start, end)| &patch[start..end])
        .find(|line| line.starts_with("@@ ") && line[3..].contains(" @@"))
        .is_some_and(|line| line.ends_with(SNIPPET_LABEL))
}

/// Upstream's `.replace(/^@@ .* @@$/gm, "$&" + SNIPPET_LABEL)`.
fn label_snippet_headers(section: &str) -> String {
    let mut out = String::with_capacity(section.len());
    let mut copied = 0;
    for (start, end) in js_line_segments(section) {
        let line = &section[start..end];
        if line.len() >= 6 && line.starts_with("@@ ") && line.ends_with(" @@") {
            out.push_str(&section[copied..end]);
            out.push_str(SNIPPET_LABEL);
            copied = end;
        }
    }
    out.push_str(&section[copied..]);
    out
}

/// `PositiveInt` decoding: the runtime reads a missing, 0 or invalid line as unspecified.
fn line_of(value: Option<&Value>) -> Option<usize> {
    let number = value?.as_f64()?;
    let safe = number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0;
    (safe && number >= 1.0).then_some(number as usize)
}

/// The runtime accepts edit arguments in either casing (`PASCAL_KEYS`).
fn pascal_key(key: &str) -> Option<&'static str> {
    match key {
        "replacement_chunks" => Some("ReplacementChunks"),
        "target_content" => Some("TargetContent"),
        "replacement_content" => Some("ReplacementContent"),
        "start_line" => Some("StartLine"),
        "end_line" => Some("EndLine"),
        _ => None,
    }
}

/// `pascalKeys`: every snake_case edit key as its PascalCase name. Like the runtime, a present
/// PascalCase value wins over its snake_case alias.
fn pascal_keys(value: &Value) -> Value {
    match value {
        Value::Array(entries) => Value::Array(entries.iter().map(pascal_keys).collect()),
        Value::Object(fields) => {
            let mut result = Map::new();
            for (key, entry) in fields {
                match pascal_key(key) {
                    None => {
                        if result.get(key).is_none_or(Value::is_null) {
                            result.insert(key.clone(), pascal_keys(entry));
                        }
                    }
                    Some(pascal) => {
                        if fields.get(pascal).is_none_or(Value::is_null) {
                            result.insert(pascal.to_owned(), pascal_keys(entry));
                        }
                    }
                }
            }
            Value::Object(result)
        }
        other => other.clone(),
    }
}

/// A replacement chunk, its lines decoded.
struct Chunk {
    target: String,
    replacement: String,
    start_line: Option<usize>,
    end_line: Option<usize>,
}

/// A decoded `ReplacementChunk`: the two texts, and the lines as they were sent.
type RawChunk<'a> = (String, String, Option<&'a Value>, Option<&'a Value>);

/// `ReplacementChunk`'s decoding.
fn decode_chunk(value: &Value) -> Option<RawChunk<'_>> {
    let chunk = value.as_object()?;
    Some((
        chunk.get("TargetContent")?.as_str()?.to_owned(),
        chunk.get("ReplacementContent")?.as_str()?.to_owned(),
        chunk.get("StartLine"),
        chunk.get("EndLine"),
    ))
}

/// `decodeEditInput`: `multi_replace_file_content` sends a list of chunks; `replace_file_content`
/// sends one at the top level.
fn decode_edit_input(input: &Value) -> Option<Vec<RawChunk<'_>>> {
    let listed = input
        .get("ReplacementChunks")
        .and_then(Value::as_array)
        .filter(|chunks| !chunks.is_empty())
        .and_then(|chunks| chunks.iter().map(decode_chunk).collect::<Option<Vec<_>>>());
    listed.or_else(|| decode_chunk(input).map(|chunk| vec![chunk]))
}

/// The line the agent's first location announces, when every location decodes.
fn announced_line(locations: Option<&Value>) -> Option<usize> {
    let locations = locations?.as_array()?;
    if !locations.iter().all(Value::is_object) {
        return None;
    }
    line_of(locations.first()?.get("line"))
}

/// `readAntigravityPreEditFile`: reads a small file for snippet matching; edits to large or
/// unreadable files stay unlocated.
pub fn read_antigravity_pre_edit_file(path: &str) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > PRE_EDIT_FILE_LIMIT {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// `uniqueStartLine`: the line of the snippet's only match starting within `from..=to`, if it
/// spans whole lines.
fn unique_start_line(
    text: Option<&str>,
    snippet: &str,
    from: Option<usize>,
    to: Option<usize>,
) -> Option<usize> {
    let text = text?;
    if snippet.is_empty() {
        return None;
    }
    let from = from.unwrap_or(1);
    let step = snippet.chars().next().map_or(1, char::len_utf8);
    let mut found: Option<(usize, bool)> = None;
    let mut line = 1;
    let mut line_start = 0;
    let mut next_break = text.find('\n');
    let mut search = text.find(snippet);
    while let Some(index) = search {
        search = text[index + step..]
            .find(snippet)
            .map(|offset| index + step + offset);
        while let Some(at) = next_break.filter(|at| *at < index) {
            line += 1;
            line_start = at + 1;
            next_break = text[line_start..]
                .find('\n')
                .map(|offset| line_start + offset);
        }
        if to.is_some_and(|to| line > to) {
            break;
        }
        if line < from {
            continue;
        }
        if found.is_some() {
            return None;
        }
        let end = index + snippet.len();
        // A hunk replaces whole lines.
        let whole = index == line_start
            && (end == text.len() || snippet.ends_with('\n') || text[end..].starts_with('\n'));
        found = Some((line, whole));
    }
    found.and_then(|(line, whole)| whole.then_some(line))
}

/// `snippetHunks`: the hunks between the two snippets, numbered from line 1.
fn snippet_hunks(old_text: &str, new_text: &str, max_edit_length: usize) -> Option<Vec<Hunk>> {
    let before = old_text.replace("\r\n", "\n");
    let after = new_text.replace("\r\n", "\n");
    // A target without its newline keeps the line's own newline, on both sides.
    let eol = if before.ends_with('\n') { "" } else { "\n" };
    structured_patch(
        "",
        "",
        &format!("{before}{eol}"),
        &format!("{after}{eol}"),
        PATCH_CONTEXT,
        Some(max_edit_length),
    )
    .map(|patch| patch.hunks)
}

fn changed_lines(hunks: &[Hunk]) -> usize {
    hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .filter(|line| line.starts_with('+') || line.starts_with('-'))
        .count()
}

/// `antigravityEditPatch`. `StartLine` only starts the runtime's search range, so a chunk is placed
/// at its unique match in the pre-edit file within that range. All-unplaced chunks get hunks
/// labeled as snippets; a mix is omitted. Pass `read_pre_edit_file` only while the edit is
/// pending, when the file still holds the old text. `None` leaves whole-file writes and unknown
/// inputs to the generic diff.
pub fn antigravity_edit_patch(
    path: &str,
    raw_input: Option<&Value>,
    locations: Option<&Value>,
    read_pre_edit_file: Option<PreEditFileReader<'_>>,
) -> Option<AntigravityEditPatch> {
    let input = pascal_keys(raw_input?);
    let listed = decode_edit_input(&input)?;
    let announced = announced_line(locations);
    let single = listed.len() == 1;
    let chunks: Vec<Chunk> = listed
        .into_iter()
        .map(|(target, replacement, start, end)| Chunk {
            start_line: line_of(start).or(if single { announced } else { None }),
            end_line: line_of(end),
            target,
            replacement,
        })
        .collect();
    let text_size: usize = chunks
        .iter()
        .map(|chunk| utf16_len(&chunk.target) + utf16_len(&chunk.replacement))
        .sum();
    if text_size > EDIT_TEXT_BUDGET {
        return Some(AntigravityEditPatch::Omitted);
    }
    let mut file: Option<String> = None;
    let mut file_read = false;
    let mut budget = EDIT_DIFF_BUDGET;
    let mut placed: Vec<(usize, Vec<Hunk>)> = Vec::new();
    let mut snippets: Vec<Hunk> = Vec::new();
    for chunk in &chunks {
        // Whether a changed final line break, or a cleared line, splits, joins or removes lines
        // depends on what follows the match. Only a whole-line delete is certain.
        let target_ends_line = chunk.target.ends_with('\n');
        let uncertain = if chunk.replacement.is_empty() {
            !target_ends_line
        } else {
            target_ends_line != chunk.replacement.ends_with('\n')
        };
        if uncertain {
            return Some(AntigravityEditPatch::Omitted);
        }
        let hunks = snippet_hunks(&chunk.target, &chunk.replacement, budget);
        // A change to the line ending alone leaves no LF hunk to show.
        let Some(hunks) =
            hunks.filter(|hunks| !hunks.is_empty() || chunk.target == chunk.replacement)
        else {
            return Some(AntigravityEditPatch::Omitted);
        };
        let Some(left) = budget.checked_sub(changed_lines(&hunks)) else {
            return Some(AntigravityEditPatch::Omitted);
        };
        budget = left;
        let mut start = None;
        if let Some(read) = read_pre_edit_file {
            // Line numbers do not depend on CRLF, so search with LF on both sides.
            if !file_read {
                file = read(path).map(|text| text.replace("\r\n", "\n"));
            }
            file_read = true;
            start = unique_start_line(
                file.as_deref(),
                &chunk.target.replace("\r\n", "\n"),
                chunk.start_line,
                chunk.end_line,
            );
        }
        match start {
            None => snippets.extend(hunks),
            Some(start) => placed.push((start, hunks)),
        }
    }
    // A placed hunk beside an unplaced one would still number the unplaced one from line 1.
    if !placed.is_empty() && !snippets.is_empty() {
        return Some(AntigravityEditPatch::Omitted);
    }
    placed.sort_by_key(|(start, _)| *start);
    // Upstream's numbers are JavaScript numbers; a start below 0, which only overlapping chunks
    // could make, reads as 0 here.
    let mut shift: i64 = 0;
    let mut placed_hunks = Vec::new();
    for (start, hunks) in placed {
        let offset = start as i64 - 1;
        for hunk in &hunks {
            placed_hunks.push(Hunk {
                old_start: usize::try_from(hunk.old_start as i64 + offset).unwrap_or(0),
                new_start: usize::try_from(hunk.new_start as i64 + offset + shift).unwrap_or(0),
                ..hunk.clone()
            });
        }
        for hunk in &hunks {
            shift += hunk.new_lines as i64 - hunk.old_lines as i64;
        }
    }
    let section = |hunks: Vec<Hunk>| {
        if hunks.is_empty() {
            return String::new();
        }
        format_patch_file_headers_only(&StructuredPatch {
            old_file_name: path.to_owned(),
            new_file_name: path.to_owned(),
            old_header: None,
            new_header: None,
            hunks,
        })
    };
    let patch = [
        section(placed_hunks),
        label_snippet_headers(&section(snippets)),
    ]
    .into_iter()
    .filter(|section| !section.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    (!patch.is_empty()).then_some(AntigravityEditPatch::Patch(patch))
}
