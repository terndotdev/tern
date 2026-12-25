//! Fenced code in the draft. The field paints the same spans that keep
//! Markdown list edits out of code, including a block still being typed.

use std::ops::Range;

use crate::list_continuation;

/// A single replacement and the caret after it, in UTF-8 bytes.
#[derive(Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub replacement: String,
    pub caret: usize,
}

/// Only an unpaired three-backtick opener gets a closing line. With a
/// closer already below, the textarea's own newline makes the blank line.
pub fn at_newline(draft: &str, selection: Range<usize>, lists: bool) -> Option<Edit> {
    let caret = selection.start;
    let after = draft.get(caret..)?;
    if !selection.is_empty() || !(after.is_empty() || after.starts_with('\n')) {
        return None;
    }
    if let Some(block) =
        blocks(draft).find(|block| block.range.start <= caret && caret <= block.range.end)
    {
        return (block.auto_close && block.opening_end == caret).then(|| Edit {
            range: selection,
            replacement: "\n\n```".into(),
            caret: caret + 1,
        });
    }
    if !lists {
        return None;
    }
    let line = draft[..caret].rsplit('\n').next()?;
    list_continuation::for_line(line, caret)
}

/// Includes the fences and language, but not the following newline.
pub fn code_ranges(draft: &str) -> impl Iterator<Item = Range<usize>> {
    blocks(draft).map(|block| block.range)
}

/// UTF-8 source positions. Only a matched pair of backtick fences can
/// be hidden. Indentation, the language and trailing spaces stay separate.
pub struct Block {
    pub range: Range<usize>,
    pub opening_end: usize,
    pub backticks: Option<Backticks>,
    auto_close: bool,
}

/// The marker bytes and the zero-based lines strictly between them.
/// The end of `body_rows` is the closing line, even for an empty block.
pub struct Backticks {
    pub open: Range<usize>,
    pub close: Range<usize>,
    pub body_rows: Range<usize>,
    closing_line: Range<usize>,
}

impl Backticks {
    /// Show the entire closing line while editing it, including its
    /// indentation and trailing spaces. Its newline belongs to the source.
    pub fn editing_close(&self, selection: &Range<usize>) -> bool {
        selection.start <= self.closing_line.end && self.closing_line.start <= selection.end
    }
}

pub fn blocks(draft: &str) -> impl Iterator<Item = Block> + '_ {
    let mut offset = 0;
    let mut lines = draft
        .split_inclusive('\n')
        .enumerate()
        .map(move |(row, line)| {
            let start = offset;
            offset += line.len();
            (row, start, line.trim_end_matches(['\r', '\n']))
        });
    std::iter::from_fn(move || {
        while let Some((row, start, line)) = lines.next() {
            let body = line.trim_start_matches(' ');
            let Some(marker @ ('`' | '~')) = body.chars().next() else {
                continue;
            };
            let info = body.trim_start_matches(marker);
            let width = body.len() - info.len();
            if line.len() - body.len() > 3 || width < 3 || (marker == '`' && info.contains('`')) {
                continue;
            }
            // A shorter fence or one followed by a language is literal code.
            let closing = lines.find(|(_, _, line)| {
                let body = line.trim_start_matches(' ');
                let rest = body.trim_start_matches(marker);
                line.len() - body.len() <= 3
                    && body.len() - rest.len() >= width
                    && rest.trim().is_empty()
            });
            let backticks = closing
                .filter(|_| marker == '`')
                .map(|(last_row, at, close)| {
                    let first = start + line.len() - body.len();
                    let last = at + close.len() - close.trim_start_matches(' ').len();
                    Backticks {
                        open: first..first + width,
                        close: last..at + close.trim_end().len(),
                        body_rows: row + 1..last_row,
                        closing_line: at..at + close.len(),
                    }
                });
            return Some(Block {
                backticks,
                range: start..closing.map_or(draft.len(), |(_, at, line)| at + line.len()),
                opening_end: start + line.len(),
                auto_close: closing.is_none() && marker == '`' && width == 3,
            });
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closes_only_an_opening_line_at_the_caret() {
        for opener in ["```", "```rust", "  ```c++  ", "```한글"] {
            let draft = format!("🐦\n{opener}\nnext");
            let end = "🐦\n".len() + opener.len();
            assert_eq!(
                at_newline(&draft, end..end, false),
                Some(Edit {
                    range: end..end,
                    replacement: "\n\n```".into(),
                    caret: end + 1
                })
            );
            assert_eq!(at_newline(&draft, end - 1..end, true), None);
            assert_eq!(at_newline(&draft, end - 1..end - 1, true), None);
        }
        for text in [
            "see ```rust",
            "```a```",
            "````",
            "    ```",
            "```\n```",
            "```\n```rust",
        ] {
            assert_eq!(at_newline(text, text.len()..text.len(), true), None);
        }
    }

    #[test]
    fn recognizes_the_matching_closer_and_resumes_lists_after_it() {
        let draft = "한글\n```rust\n- item\n  ````  \n1. outside";
        let end = "한글\n```rust".len();
        assert_eq!(at_newline(draft, end..end, true), None);
        for item in ["- item", "1. x", "- [ ]", "*", "+ "] {
            let text = format!("```\n{item}");
            assert_eq!(at_newline(&text, text.len()..text.len(), true), None);
        }
        let end = draft.len();
        assert_eq!(
            at_newline(draft, end..end, true).unwrap().replacement,
            "\n2. "
        );
        assert_eq!(at_newline(draft, end..end, false), None);
    }

    #[test]
    fn only_the_closing_line_collapses_even_next_to_empty_lines() {
        let text = "🐦\n  ````md\r\n```\n\n  `````  \r\n```\n```\n```\n\n```\nend";
        let pairs: Vec<_> = blocks(text).filter_map(|block| block.backticks).collect();
        assert_eq!(
            pairs
                .iter()
                .map(|pair| pair.body_rows.clone())
                .collect::<Vec<_>>(),
            [2..4, 6..6, 8..9]
        );
        let first = &pairs[0];
        assert_eq!(&text[first.open.clone()], "````");
        assert_eq!(&text[first.close.clone()], "`````");
        let line = &first.closing_line;
        assert_eq!(&text[line.clone()], "  `````  ");
        for caret in line.start..=line.end {
            assert!(first.editing_close(&(caret..caret)));
        }
        assert!(first.editing_close(&(0..text.len())));
        assert!(!first.editing_close(&(0..line.start - 1)));
        assert!(!first.editing_close(&(line.end + 2..text.len())));
    }

    #[test]
    fn ranges_follow_pasted_and_unfinished_blocks() {
        let draft = "before\n````md\n```\n````\ntext\n~~~\n- x\n~~~\n```rust\n한글";
        assert_eq!(
            code_ranges(draft)
                .map(|range| &draft[range])
                .collect::<Vec<_>>(),
            ["````md\n```\n````", "~~~\n- x\n~~~", "```rust\n한글"]
        );
    }
}
