//! The start of an answer as it reads, for a card that shows a few lines of it.

use std::borrow::Cow;
use std::ops::Range;

use markdown::mdast::Node;
use markdown::{ParseOptions, to_mdast};

use super::inline;

/// What `source` says, in a line and without its Markdown marks: its links as
/// their text, and its code as it is. `cut` says that a longer text went on
/// after it. What was left open there, such as bold text or a link, then shows
/// no marks either.
pub fn excerpt(source: &str, cut: bool) -> String {
    let mut source = Cow::Borrowed(source);
    let mut root = parse(&source);
    if cut {
        // Code first, as a mark in it is none.
        for close in [close_code, close_marks] {
            if let Some(closed) = root.as_ref().and_then(|root| close(&source, root)) {
                root = parse(&closed);
                source = Cow::Owned(closed);
            }
        }
    }
    let Some(root) = root else {
        return source.into_owned();
    };
    let mut words = String::new();
    read(&root, &mut words);
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `None` for the few texts the parser panics on (wooorm/markdown-rs#299),
/// which the kit's text view shows as they are too.
fn parse(source: &str) -> Option<Node> {
    let parse = || to_mdast(source, &ParseOptions::gfm());
    std::panic::catch_unwind(parse).ok()?.ok()
}

/// Adds the text of `node` to `words`, a space after each block.
fn read(node: &Node, words: &mut String) {
    let children = node.children().map_or(&[][..], Vec::as_slice);
    match node {
        Node::Paragraph(_) | Node::Heading(_) | Node::TableCell(_) => inline(children, words),
        Node::Code(code) => words.push_str(&code.value),
        Node::Html(html) => words.push_str(&html.value),
        Node::List(list) => {
            let first = list.start.unwrap_or(1);
            for (number, item) in (first..).zip(children) {
                if list.ordered {
                    words.push_str(&format!("{number}. "));
                }
                read(item, words);
            }
        }
        _ => children.iter().for_each(|child| read(child, words)),
    }
    words.push(' ');
}

/// The paragraph, heading or cell `root` ends with, the only one a cut can
/// leave a mark open in. Code that ends it goes on to the end by itself.
fn last_block(root: &Node) -> Option<&Node> {
    match root {
        Node::Paragraph(_) | Node::Heading(_) | Node::TableCell(_) => Some(root),
        node => last_block(node.children()?.last()?),
    }
}

/// Where `node` has text that marks nothing, less that of whole links.
fn plain(node: &Node, ranges: &mut Vec<Range<usize>>) {
    match node {
        Node::Text(text) => {
            if let Some(at) = &text.position {
                ranges.push(at.start.offset..at.end.offset);
            }
        }
        Node::Link(_) => {}
        node => {
            for child in node.children().map_or(&[][..], Vec::as_slice) {
                plain(child, ranges);
            }
        }
    }
}

/// `source` with the code it ends in closed, if it ends in code.
fn close_code(source: &str, root: &Node) -> Option<String> {
    let mut ranges = Vec::new();
    plain(last_block(root)?, &mut ranges);
    let open = ranges.into_iter().find_map(|range| {
        let mut chars = source[range.clone()].char_indices();
        while let Some((at, c)) = chars.next() {
            match c {
                '\\' => drop(chars.next()),
                '`' => return Some(range.start + at),
                _ => {}
            }
        }
        None
    })?;
    let code = source[open..].trim_start_matches('`');
    let fence = &source[open..source.len() - code.len()];
    // The cut can fall inside the backticks that close it too.
    let code = code.trim_end_matches(|c: char| c == '`' || c.is_whitespace());
    if code.is_empty() {
        return Some(source[..open].to_owned());
    }
    let end = open + fence.len() + code.len();
    Some(format!("{}{fence}", &source[..end]))
}

/// `source` without the marks that open something in its last block and that
/// nothing closes, if it has any.
fn close_marks(source: &str, root: &Node) -> Option<String> {
    let block = last_block(root)?;
    let mut ranges = Vec::new();
    plain(block, &mut ranges);
    let start = block.position()?.start.offset;
    // The start of a table reads as a paragraph until the row under its
    // header is whole.
    let header = source[start..].lines().next().unwrap_or_default();
    let under = &source[start + header.len()..];
    let table = matches!(block, Node::Paragraph(_))
        && header.starts_with('|')
        && under.chars().all(|c| "|-: \r\n".contains(c));
    let mut end = if table {
        start + header.len()
    } else {
        source.len()
    };
    let mut open = Vec::new();
    for range in ranges {
        let mut at = range.start;
        while at < range.end.min(end) {
            let rest = &source[at..range.end];
            let Some(mark) = rest.chars().next() else {
                break;
            };
            let run = rest.len() - rest.trim_start_matches(mark).len();
            let len = match mark {
                // It takes what the next one means away.
                '\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
                '[' | '|' => 1,
                _ => run,
            };
            match mark {
                '*' | '_' | '~' if opens(source, at, mark, run) => open.push(at..at + run),
                '|' if table => open.push(at..at + 1),
                '[' => {
                    let label = closing(&source[at..], '[', ']').map(|label| at + label);
                    let cut = label.is_none_or(|label| in_address(&source[label + 1..]));
                    if cut {
                        // An image's starts with `!`.
                        let image = usize::from(source[..at].ends_with('!'));
                        open.push(at - image..at + 1);
                        end = label.unwrap_or(end);
                    }
                }
                _ => {}
            }
            at += len;
        }
    }
    if open.is_empty() && !table {
        return None;
    }
    let mut closed = String::with_capacity(source.len());
    let mut kept = 0;
    for mark in open {
        closed.push_str(&source[kept..mark.start]);
        // The cells of a header stay apart.
        if table {
            closed.push(' ');
        }
        kept = mark.end;
    }
    closed.push_str(&source[kept..end]);
    Some(closed)
}

/// Whether the `run` of marks at `at` could open bold, italic or struck text.
fn opens(source: &str, at: usize, mark: char, run: usize) -> bool {
    let Some(next) = source[at + run..].chars().next() else {
        return true;
    };
    // One before these is a product or a path, such as `*.rs`.
    if next.is_whitespace() || matches!(next, '.' | '/') {
        return false;
    }
    let in_word = source[..at]
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric);
    match mark {
        '~' => run == 2,
        '*' if run > 1 => true,
        _ => !in_word,
    }
}

/// Whether `rest`, what follows a link's label, is the start of its address.
fn in_address(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with('(') && closing(rest, '(', ')').is_none()
}

/// Where the bracket `text` starts with closes.
fn closing(text: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(at);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::excerpt;

    /// `source` cut after each of its characters from the first of `open` on.
    fn cuts<'a>(source: &'a str, open: &str) -> impl Iterator<Item = &'a str> {
        let from = source.find(open).unwrap();
        let ends = source.char_indices().map(|(at, _)| at);
        ends.filter(move |at| *at > from).map(|end| &source[..end])
    }

    #[test]
    fn an_excerpt_reads_as_the_answer_without_its_marks() {
        for (source, reads) in [
            (
                "**네, 다시 켜면 이어져요.** 닫혀 있는 동안에는",
                "네, 다시 켜면 이어져요. 닫혀 있는 동안에는",
            ),
            (
                "## 결과\n\n*모두* ~~실패~~ 통과했어요.",
                "결과 모두 실패 통과했어요.",
            ),
            ("- one\n- two\n  - nested\n\n[x] y", "one two nested [x] y"),
            ("- [x] done\n- [ ] next", "done next"),
            ("3. three\n4. four", "3. three 4. four"),
            ("Run `cargo test -- **/x`.", "Run cargo test -- **/x."),
            (
                "```sh\ncargo test\n```\nRuns *all*.",
                "cargo test Runs all.",
            ),
            (
                "[The docs](https://example.com/a_(b)) say so.",
                "The docs say so.",
            ),
            ("![A shot](a.png)\n\nLooks right.", "A shot Looks right."),
            ("| a | b |\n| - | - |\n| 1 | **2** |", "a b 1 2"),
            ("> Quoted\n\n---\n\nText", "Quoted Text"),
        ] {
            assert_eq!(excerpt(source, false), reads);
        }
        // What a whole text shows as it is stays.
        for source in ["2 * 3 and *.rs", "[TODO] a **b", "snake_case ~100"] {
            assert_eq!(excerpt(source, false), source);
        }
        // And one the parser cannot read.
        let source = "1. ```\n- one";
        assert_eq!(excerpt(source, false), source);
    }

    #[test]
    fn a_cut_shows_none_of_what_it_left_open() {
        let marks = ['*', '_', '~', '`', '[', ']', '(', '!', '|'];
        for (source, open) in [
            ("It is **a bold claim** here", "**"),
            ("이것은**「강조」**예요", "**"),
            ("It is ***both of them*** here", "***"),
            ("It is **bold and `code` in it** here", "**"),
            ("It is *leaning* and _so is this_ here", "*"),
            ("It is ~~gone now~~ here", "~~"),
            ("Run `cargo test` first", "`"),
            ("Run ``cargo test`` first", "``"),
            ("See [the docs](https://example.com/a) first", "["),
            ("See [**the** `docs`](https://example.com/a) first", "["),
            ("See ![the shot](https://example.com/a.png) first", "["),
            ("- one\n- **two** and\n- `three` too", "**"),
            ("## A **bold** title", "**"),
            ("Look:\n\n| **a** | b |\n| :-- | --- |\n| 1 | **2** |", "|"),
        ] {
            for cut in cuts(source, open) {
                let reads = excerpt(cut, true);
                assert!(!reads.contains(marks), "{cut:?} reads {reads:?}");
                let whole = excerpt(source, false);
                assert!(whole.starts_with(&reads), "{cut:?} reads {reads:?}");
            }
        }
    }

    #[test]
    fn a_cut_leaves_what_is_no_mark() {
        for (source, reads) in [
            ("Find `crates/**/*.rs and", "Find crates/**/*.rs and"),
            ("```rust\nlet a = b * c; // **x", "let a = b * c; // **x"),
            (
                "2 * 3 = 6 for *.rs, snake_case, ~100 and [TODO] in",
                "2 * 3 = 6 for *.rs, snake_case, ~100 and [TODO] in",
            ),
            (
                "An escaped \\*star\\* and \\[bracket",
                "An escaped *star* and [bracket",
            ),
            (
                "**a** whole one, [a link](b) and `code` in",
                "a whole one, a link and code in",
            ),
            // Only the last block can be cut.
            (
                "Stars ** here** and\n\n**there",
                "Stars ** here** and there",
            ),
            (
                "|x| is absolute\nand goes on",
                "|x| is absolute and goes on",
            ),
        ] {
            assert_eq!(excerpt(source, true), reads);
        }
    }
}
