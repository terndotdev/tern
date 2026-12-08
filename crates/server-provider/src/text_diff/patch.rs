//! `structuredPatch` and `formatPatch(patch, FILE_HEADERS_ONLY)` from jsdiff's `patch/create.js`.

use super::line_diff::{Change, diff_lines};

/// A hunk of a [`StructuredPatch`]: its ranges and its lines, each led by ` `, `+` or `-`, with
/// `\ No newline at end of file` after a line that has no line break.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: usize,
    pub old_lines: usize,
    pub new_start: usize,
    pub new_lines: usize,
    pub lines: Vec<String>,
}

/// What jsdiff's `structuredPatch` returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructuredPatch {
    pub old_file_name: String,
    pub new_file_name: String,
    pub old_header: Option<String>,
    pub new_header: Option<String>,
    pub hunks: Vec<Hunk>,
}

/// The note a hunk line gets when its line has no line break.
const NO_NEWLINE: &str = "\\ No newline at end of file";

/// `structuredPatch(old_file_name, new_file_name, old_str, new_str, undefined, undefined,
/// { context, maxEditLength })`. `None` when the diff needs more than `max_edit_length` edits,
/// where jsdiff returns `undefined`; `max_edit_length: None` is `Infinity`.
pub fn structured_patch(
    old_file_name: &str,
    new_file_name: &str,
    old_str: &str,
    new_str: &str,
    context: usize,
    max_edit_length: Option<usize>,
) -> Option<StructuredPatch> {
    let mut diff = diff_lines(old_str, new_str, max_edit_length)?;
    // An empty kept run at the end closes the last hunk.
    diff.push(Change {
        added: false,
        removed: false,
        lines: Vec::new(),
    });
    let context_lines =
        |lines: &[&str]| -> Vec<String> { lines.iter().map(|line| format!(" {line}")).collect() };

    // Step 1: hunks whose lines still carry their line breaks. A range start of 0 means no hunk is
    // open, as in jsdiff; an open hunk always starts at line 1 or later.
    let mut hunks = Vec::new();
    let mut old_range_start = 0;
    let mut new_range_start = 0;
    let mut cur_range: Vec<String> = Vec::new();
    let mut old_line = 1;
    let mut new_line = 1;
    for (i, current) in diff.iter().enumerate() {
        let lines = &current.lines;
        if current.added || current.removed {
            if old_range_start == 0 {
                old_range_start = old_line;
                new_range_start = new_line;
                if let Some(prev) = i.checked_sub(1).map(|index| &diff[index]) {
                    cur_range = if context > 0 {
                        let from = prev.lines.len().saturating_sub(context);
                        context_lines(&prev.lines[from..])
                    } else {
                        Vec::new()
                    };
                    old_range_start -= cur_range.len();
                    new_range_start -= cur_range.len();
                }
            }
            let sign = if current.added { '+' } else { '-' };
            cur_range.extend(lines.iter().map(|line| format!("{sign}{line}")));
            if current.added {
                new_line += lines.len();
            } else {
                old_line += lines.len();
            }
        } else {
            if old_range_start != 0 {
                if lines.len() <= context * 2 && i + 2 < diff.len() {
                    // Close enough to the next change to join its hunk.
                    cur_range.extend(context_lines(lines));
                } else {
                    let context_size = lines.len().min(context);
                    cur_range.extend(context_lines(&lines[..context_size]));
                    hunks.push(Hunk {
                        old_start: old_range_start,
                        old_lines: old_line - old_range_start + context_size,
                        new_start: new_range_start,
                        new_lines: new_line - new_range_start + context_size,
                        lines: std::mem::take(&mut cur_range),
                    });
                    old_range_start = 0;
                    new_range_start = 0;
                }
            }
            old_line += lines.len();
            new_line += lines.len();
        }
    }

    // Step 2: drop each line's `\n`, and mark the lines that have none.
    for hunk in &mut hunks {
        let mut lines = Vec::with_capacity(hunk.lines.len());
        for mut line in hunk.lines.drain(..) {
            if line.ends_with('\n') {
                line.pop();
                lines.push(line);
            } else {
                lines.push(line);
                lines.push(NO_NEWLINE.to_owned());
            }
        }
        hunk.lines = lines;
    }

    Some(StructuredPatch {
        old_file_name: old_file_name.to_owned(),
        new_file_name: new_file_name.to_owned(),
        old_header: None,
        new_header: None,
        hunks,
    })
}

/// `formatPatch(patch, FILE_HEADERS_ONLY)`: the `---` and `+++` lines, then each hunk. jsdiff
/// lowers an empty side's start in the hunk itself; this leaves `patch` as it is.
pub fn format_patch_file_headers_only(patch: &StructuredPatch) -> String {
    let header = |name: &str, header: &Option<String>| match header {
        Some(header) => format!("{name}\t{header}"),
        None => name.to_owned(),
    };
    let mut ret = vec![
        format!("--- {}", header(&patch.old_file_name, &patch.old_header)),
        format!("+++ {}", header(&patch.new_file_name, &patch.new_header)),
    ];
    for hunk in &patch.hunks {
        ret.push(format!(
            "@@ -{},{} +{},{} @@",
            range_start(hunk.old_start, hunk.old_lines),
            hunk.old_lines,
            range_start(hunk.new_start, hunk.new_lines),
            hunk.new_lines,
        ));
        ret.extend(hunk.lines.iter().cloned());
    }
    ret.join("\n") + "\n"
}

/// A unified diff quirk jsdiff keeps: a side with no lines starts one line earlier.
fn range_start(start: usize, lines: usize) -> String {
    match (start, lines) {
        (0, 0) => "-1".to_owned(),
        (start, 0) => (start - 1).to_string(),
        (start, _) => start.to_string(),
    }
}
