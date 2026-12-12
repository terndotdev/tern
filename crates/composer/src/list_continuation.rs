//! Markdown list edits for a newline at the end of a composer line.

use std::ops::Range;

#[derive(Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub replacement: String,
}

/// Continue the item at a collapsed UTF-8 caret. A missing edit leaves the
/// textarea's normal newline behavior in charge.
pub fn at_newline(draft: &str, selection: Range<usize>) -> Option<Edit> {
    if !selection.is_empty() {
        return None;
    }
    let caret = selection.start;
    let after = draft.get(caret..)?;
    if !after.is_empty() && !after.starts_with('\n') {
        return None;
    }
    let before = &draft[..caret];
    let line = before.rsplit('\n').next()?;
    let item = trim_indent(line);
    let indent = &line[..line.len() - item.len()];
    let digits = item.bytes().take_while(u8::is_ascii_digit).count();
    let marker_end = match (digits, item.as_bytes().get(digits)) {
        (0, Some(b'-' | b'*' | b'+')) => 1,
        (1.., Some(b'.' | b')')) => digits + 1,
        _ => return None,
    };
    let content = after_marker(&item[marker_end..])?;
    let task_body = ["[ ]", "[x]", "[X]"]
        .into_iter()
        .find_map(|box_marker| content.strip_prefix(box_marker).and_then(after_marker));
    if task_body.unwrap_or(content).trim().is_empty() {
        return Some(Edit {
            range: caret - line.len()..caret,
            replacement: String::new(),
        });
    }

    let marker = &item[..marker_end];
    let next = if digits == 0 {
        marker.to_owned()
    } else {
        let number = item[..digits].parse::<u64>().ok()?.checked_add(1)?;
        format!("{number:0digits$}{}", &marker[digits..])
    };
    let checkbox = if task_body.is_some() { "[ ] " } else { "" };
    Some(Edit {
        range: caret..caret,
        replacement: format!("\n{indent}{next} {checkbox}"),
    })
}

fn trim_indent(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
}

/// A marker is followed by horizontal whitespace or ends an empty item.
fn after_marker(text: &str) -> Option<&str> {
    let content = trim_indent(text);
    (text.is_empty() || text.len() != content.len()).then_some(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continues_each_number_bullet_and_task_marker() {
        for (draft, next) in [
            ("1. first", "2. "),
            ("9) ninth", "10) "),
            ("007. padded", "008. "),
            ("- one", "- "),
            ("* one", "* "),
            ("+ one", "+ "),
            ("- [ ] open", "- [ ] "),
            ("* [x] done", "* [ ] "),
            ("+ [X] done", "+ [ ] "),
            ("  3) [X] done", "  4) [ ] "),
            ("- Parent\n\t  - [x] 한글", "\t  - [ ] "),
            ("- [x]literal", "- "),
        ] {
            let caret = draft.len();
            assert_eq!(
                at_newline(draft, caret..caret),
                Some(Edit {
                    range: caret..caret,
                    replacement: format!("\n{next}"),
                }),
                "{draft:?}"
            );
        }
    }

    #[test]
    fn removes_only_the_empty_item_even_when_nested() {
        let previous = "한글 parent\n";
        for item in [
            "1.",
            "2)  ",
            "-",
            "\t  * \t",
            "+ ",
            "  - [ ]",
            "\t2) [X] \t",
        ] {
            let draft = format!("{previous}{item}\nNext line");
            let caret = previous.len() + item.len();
            assert_eq!(
                at_newline(&draft, caret..caret),
                Some(Edit {
                    range: previous.len()..caret,
                    replacement: String::new(),
                }),
                "{item:?}"
            );
        }
    }

    #[test]
    fn leaves_non_list_text_and_unusable_offsets_to_the_editor() {
        for draft in [
            "",
            "\t ",
            "See item 1. on the next page",
            "1.5 kg",
            "-5 degrees",
            "prefix - item",
            "18446744073709551615. item",
        ] {
            assert_eq!(at_newline(draft, draft.len()..draft.len()), None);
        }
        let draft = "1. 한글\n3. later";
        assert_eq!(at_newline(draft, 3..9), None);
        assert_eq!(at_newline(draft, 6..6), None);
        assert_eq!(at_newline(draft, 1..1), None);
        assert_eq!(at_newline(draft, 4..4), None);
        assert_eq!(at_newline(draft, 90..90), None);
        assert_eq!(
            at_newline(draft, 9..9),
            Some(Edit {
                range: 9..9,
                replacement: "\n2. ".into(),
            }),
        );
    }
}
