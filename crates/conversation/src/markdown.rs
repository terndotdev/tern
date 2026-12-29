//! An answer's Markdown as the text it reads as, for copying without the
//! markup, and the images it shows.

use std::borrow::Cow;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};

use markdown::mdast::{Node, ReferenceKind};
use markdown::{ParseOptions, to_mdast};
use tern_core::label_text::composed;
use tern_protocol::thread_links;

mod excerpt;

pub use excerpt::excerpt;

/// `source` read as Markdown. `None` where it does not parse, and for the few
/// texts the parser panics on, such as the one of wooorm/markdown-rs#301. tern
/// shows those as they are written, as the kit's text view does. The server's
/// crates use none of the app's, so `composer_context` in
/// `tern-server-projection-model` has a `parse` of its own that does the same.
pub(crate) fn parse(source: &str, options: &ParseOptions) -> Option<Node> {
    // Nothing outlives the call that a panic could leave half done.
    catch_unwind(AssertUnwindSafe(|| to_mdast(source, options)))
        .ok()?
        .ok()
}

/// Inline thread links in a user message. The rest of that message stays
/// literal text, including URLs in code and links to other schemes.
pub(crate) fn thread_links(source: &str) -> Vec<ThreadReference> {
    if !source.as_bytes().iter().enumerate().any(|(at, byte)| {
        byte.eq_ignore_ascii_case(&b't')
            && thread_links::scheme_len(&source.as_bytes()[at..]).is_some()
    }) {
        return Vec::new();
    }
    let Some(root) = parse(source, &ParseOptions::gfm()) else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    collect_thread_links(&root, &mut ranges);
    ranges
}

pub(crate) struct ThreadReference {
    pub range: Range<usize>,
    pub href: String,
    pub label: String,
}

fn collect_thread_links(node: &Node, links: &mut Vec<ThreadReference>) {
    if let Node::Link(link) = node {
        if thread_links::parse(&link.url).is_some()
            && let Some(position) = &link.position
        {
            let mut label = String::new();
            inline(&link.children, &mut label);
            links.push(ThreadReference {
                range: position.start.offset..position.end.offset,
                href: link.url.clone(),
                label,
            });
        }
        return;
    }
    if let Some(children) = node.children() {
        for child in children {
            collect_thread_links(child, links);
        }
    }
}

/// `source` with the labels of its links composed (NFC), so a file's Korean
/// name reads as syllables wherever it is cut, and everything else, each
/// link's target included, as it was written.
pub fn composed_link_labels(source: &str) -> Cow<'_, str> {
    if matches!(composed(source), Cow::Borrowed(_)) {
        return Cow::Borrowed(source);
    }
    let mut options = ParseOptions::gfm();
    // As the text view parses it, so what looks like a link in math is not
    // taken for one.
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    let Some(root) = parse(source, &options) else {
        return Cow::Borrowed(source);
    };
    let mut labels = Vec::new();
    collect_link_labels(source, &root, false, &mut labels);
    let mut shown = String::with_capacity(source.len());
    let mut last = 0;
    for label in labels {
        shown.push_str(&source[last..label.start]);
        shown.push_str(&composed(&source[label.clone()]));
        last = label.end;
    }
    shown.push_str(&source[last..]);
    Cow::Owned(shown)
}

/// Where the text of the link labels under `node` is in `source`, in order.
fn collect_link_labels(source: &str, node: &Node, in_label: bool, labels: &mut Vec<Range<usize>>) {
    let in_label = match node {
        Node::Text(_) | Node::InlineCode(_) if in_label => {
            if let Some(at) = node.position() {
                labels.push(at.start.offset..at.end.offset);
            }
            return;
        }
        // A bare address is its own target, so it stays as written.
        Node::Link(link) => link
            .position
            .as_ref()
            .is_some_and(|at| source[at.start.offset..].starts_with('[')),
        // `[label][id]`. The other kinds find their target by their label.
        Node::LinkReference(link) => link.reference_kind == ReferenceKind::Full,
        _ => in_label,
    };
    for child in node.children().map_or(&[][..], Vec::as_slice) {
        collect_link_labels(source, child, in_label, labels);
    }
}

/// `source` without its Markdown markup: blocks a blank line apart, list
/// items one a line under their marker, a table's cells a tab apart, and
/// links as their text. Source that does not parse is given back as it is.
pub fn plain_text(source: &str) -> String {
    match parse(source, &ParseOptions::gfm()) {
        Some(root) => {
            let mut out = String::new();
            blocks(root.children().map_or(&[][..], Vec::as_slice), "", &mut out);
            out
        }
        None => source.to_owned(),
    }
}

/// Writes `nodes`, flow content, a blank line apart, each line after the
/// first of a block starting with `indent`.
fn blocks(nodes: &[Node], indent: &str, out: &mut String) {
    let mut first = true;
    for node in nodes {
        let mut text = String::new();
        block(node, indent, &mut text);
        if text.is_empty() {
            continue;
        }
        if !first {
            out.push_str("\n\n");
            out.push_str(indent);
        }
        first = false;
        out.push_str(&text);
    }
}

fn block(node: &Node, indent: &str, out: &mut String) {
    match node {
        Node::Paragraph(paragraph) => inline(&paragraph.children, out),
        Node::Heading(heading) => inline(&heading.children, out),
        Node::Code(code) => push_lines(&code.value, indent, out),
        Node::Math(math) => push_lines(&math.value, indent, out),
        Node::Html(html) => push_lines(&html.value, indent, out),
        Node::Blockquote(quote) => blocks(&quote.children, indent, out),
        Node::List(list) => {
            let mut number = list.start.unwrap_or(1);
            for (index, item) in list.children.iter().enumerate() {
                let Node::ListItem(item) = item else { continue };
                if index > 0 {
                    out.push('\n');
                    out.push_str(indent);
                }
                let marker = if list.ordered {
                    let marker = format!("{number}. ");
                    number += 1;
                    marker
                } else {
                    "- ".to_owned()
                };
                out.push_str(&marker);
                match item.checked {
                    Some(true) => out.push_str("[x] "),
                    Some(false) => out.push_str("[ ] "),
                    None => {}
                }
                let inner = format!("{indent}{}", " ".repeat(marker.len()));
                list_item(&item.children, &inner, out);
            }
        }
        Node::Table(table) => {
            for (index, row) in table.children.iter().enumerate() {
                let Node::TableRow(row) = row else { continue };
                if index > 0 {
                    out.push('\n');
                    out.push_str(indent);
                }
                let cells: Vec<String> = row
                    .children
                    .iter()
                    .map(|cell| {
                        let mut text = String::new();
                        if let Some(children) = cell.children() {
                            inline(children, &mut text);
                        }
                        text
                    })
                    .collect();
                out.push_str(&cells.join("\t"));
            }
        }
        // A rule, a definition or front matter reads as nothing.
        _ => {}
    }
}

/// A list item's blocks, one line apart rather than a blank one, so a
/// tight list stays tight.
fn list_item(nodes: &[Node], indent: &str, out: &mut String) {
    for (index, node) in nodes.iter().enumerate() {
        if index > 0 {
            out.push('\n');
            out.push_str(indent);
        }
        block(node, indent, out);
    }
}

fn inline(nodes: &[Node], out: &mut String) {
    for node in nodes {
        match node {
            Node::Text(text) => out.push_str(&text.value),
            Node::InlineCode(code) => out.push_str(&code.value),
            Node::InlineMath(math) => out.push_str(&math.value),
            Node::Html(html) => out.push_str(&html.value),
            Node::Break(_) => out.push('\n'),
            Node::Image(image) => out.push_str(&image.alt),
            Node::ImageReference(image) => out.push_str(&image.alt),
            other => {
                if let Some(children) = other.children() {
                    inline(children, out);
                }
            }
        }
    }
}

fn push_lines(text: &str, indent: &str, out: &mut String) {
    for (index, line) in text.lines().enumerate() {
        if index > 0 {
            out.push('\n');
            out.push_str(indent);
        }
        out.push_str(line);
    }
}

/// An image an answer shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownImage {
    pub src: String,
    pub alt: String,
    /// Where it starts in the source, which names it among the others.
    pub offset: usize,
}

/// Whether a paragraph of `children` holds only images, which the
/// conversation draws as media rather than as text.
pub fn only_images(children: &[Node]) -> bool {
    children.iter().any(|node| matches!(node, Node::Image(_)))
        && children.iter().all(|node| match node {
            Node::Image(_) | Node::Break(_) => true,
            Node::Text(text) => text.value.trim().is_empty(),
            _ => false,
        })
}

/// Whether the conversation draws an image at `src` in a paragraph with text
/// or a table's cell itself, as it draws one of a paragraph of images alone.
/// A `data:` URL is left to the text view, which draws its bytes, and a
/// context link to the chip it shows as.
pub fn drawn_inline(src: &str) -> bool {
    let src = src.trim_start();
    let starts = |prefix: &str| {
        src.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    };
    !(starts("data:") || starts("tern-context:") || starts("t3-context:"))
}

/// The images of `source` the conversation shows, on lines of their own, in
/// lines of text and in a table's cells, in order, which the viewer steps
/// through together, as upstream's gallery of a message. An image in a link
/// opens the link, so it is left out.
pub fn answer_images(source: &str) -> Vec<MarkdownImage> {
    let mut options = ParseOptions::gfm();
    // As the text view parses it, so an image in math is not taken for one.
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    let mut images = Vec::new();
    if let Some(root) = parse(source, &options) {
        collect_images(&root, &mut images);
    }
    images
}

fn collect_images(node: &Node, images: &mut Vec<MarkdownImage>) {
    match node {
        Node::Image(image) => images.push(MarkdownImage {
            src: image.url.clone(),
            alt: image.alt.clone(),
            offset: image.position.as_ref().map_or(0, |at| at.start.offset),
        }),
        Node::Link(_) | Node::LinkReference(_) => {}
        node => {
            for child in node.children().map_or(&[][..], Vec::as_slice) {
                collect_images(child, images);
            }
        }
    }
}

/// Texts the parser panics on, the first only where it reads tables.
#[cfg(test)]
pub(crate) const UNREADABLE: [&str; 2] = [
    "- | a |\n  | --- |\n- <",
    "[docs]: https://x.dev\n===\nNotes\n---",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_the_parser_panics_on_stays_as_it_is_written() {
        // 한글, decomposed.
        let name = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.pdf";
        for text in UNREADABLE {
            assert!(answer_images(&format!("![one](a.png)\n\n{text}")).is_empty());
            let linked = format!("[{name}](/w/{name})\n\n{text}");
            assert_eq!(composed_link_labels(&linked), linked);
            assert_eq!(plain_text(text), text);
            let linked = format!("[one](tern-thread://v1/one)\n\n{text}");
            assert!(thread_links(&linked).is_empty());
        }
    }

    // Such an answer showed whole with its marks, not as Markdown, while the
    // parser panicked on it (wooorm/markdown-rs#267).
    #[test]
    fn a_list_after_an_item_whose_code_never_closes_is_its_own() {
        for (source, reads) in [
            (
                "1. Run:\n   ```sh\n   cargo test\n- next",
                "1. Run:\n   cargo test\n\n- next",
            ),
            ("- ~~~\n  one\n1. two", "- one\n\n1. two"),
        ] {
            assert_eq!(plain_text(source), reads);
        }
    }

    #[test]
    fn inline_markup_is_dropped() {
        assert_eq!(
            plain_text("Run **`cargo test`** and see [the docs](https://example.com)."),
            "Run cargo test and see the docs."
        );
    }

    #[test]
    fn blocks_are_a_blank_line_apart() {
        assert_eq!(
            plain_text("# Title\n\nSome *text*.\n\n```rust\nfn main() {}\n```"),
            "Title\n\nSome text.\n\nfn main() {}"
        );
    }

    #[test]
    fn lists_keep_their_markers_one_item_a_line() {
        assert_eq!(
            plain_text("- one\n- two\n  - nested\n\n3. three\n4. four\n\n- [x] done"),
            "- one\n- two\n  - nested\n\n3. three\n4. four\n\n- [x] done"
        );
    }

    #[test]
    fn a_table_s_cells_are_a_tab_apart() {
        assert_eq!(
            plain_text("| a | b |\n| - | - |\n| 1 | **2** |"),
            "a\tb\n1\t2"
        );
    }

    #[test]
    fn the_viewer_steps_through_every_image_shown_in_order() {
        let source = "Before ![inline](a.png) after.\n\n![one](b.png)\n![two](https://x.dev/c.png)\n\n- ![listed](d.png)\n\n| | Light | Dark |\n| --- | --- | --- |\n| First | ![](</w/light (1).png>) | ![dark](e.png) |\n\n[![badge](f.svg)](https://x.dev) `![code](g.png)` $![math](h.png)$ ![last](i.png)";
        let images = answer_images(source);
        let srcs: Vec<&str> = images.iter().map(|image| image.src.as_str()).collect();
        assert_eq!(
            srcs,
            [
                "a.png",
                "b.png",
                "https://x.dev/c.png",
                "d.png",
                "/w/light (1).png",
                "e.png",
                "i.png"
            ]
        );
        assert_eq!(images[1].alt, "one");
        assert_eq!(images[4].alt, "");
        for image in &images {
            assert_eq!(&source[image.offset..image.offset + 2], "![");
        }
    }

    #[test]
    fn data_urls_and_context_links_are_not_drawn_inline() {
        for src in [
            "a.png",
            "/w/a b.png",
            "https://x.dev/a.png",
            "file:///w/a.png",
        ] {
            assert!(drawn_inline(src), "{src}");
        }
        for src in [
            "data:image/png;base64,AAAA",
            " DATA:image/png;base64,AAAA",
            "tern-context://v1/image/i_1",
            "t3-context://v1/image/i_1",
        ] {
            assert!(!drawn_inline(src), "{src}");
        }
    }

    #[test]
    fn link_labels_are_composed_and_their_targets_kept() {
        // 한글, decomposed.
        let d = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}";
        for (source, shown) in [
            (
                format!("{d}: [{d}.pdf](/w/{d}.pdf \"{d}\")"),
                format!("{d}: [한글.pdf](/w/{d}.pdf \"{d}\")"),
            ),
            (
                format!("- [**{d}** `{d}.pdf`](<file:///w/{d} 1.pdf>) and [b {d}](b)"),
                format!("- [**한글** `한글.pdf`](<file:///w/{d} 1.pdf>) and [b 한글](b)"),
            ),
            (
                format!("[{d}][{d}] and [{d}]\n\n[{d}]: /w/{d}.pdf"),
                format!("[한글][{d}] and [{d}]\n\n[{d}]: /w/{d}.pdf"),
            ),
        ] {
            assert_eq!(composed_link_labels(&source), shown);
        }
        for source in [
            format!("https://x.dev/{d} <https://x.dev/{d}>"),
            format!("`[{d}](/w/{d})` ![{d}]({d}.png) $[{d}](a)$"),
            "[한글.pdf](/w/한글.pdf)".to_owned(),
        ] {
            assert_eq!(composed_link_labels(&source), source);
        }
    }
}

/// Emphasis and strikethrough next to CJK text close as upstream's chat
/// renders them, with the CJK-friendly rules tern's `markdown` fork carries
/// (`TERN.md` on branch `tern/1.0.0` of terndotdev/markdown-rs). Each
/// expectation is upstream's output
/// for the same source.
#[cfg(test)]
mod cjk_emphasis {
    use markdown::{Options, to_html_with_options};

    fn html(source: &str) -> String {
        let html = to_html_with_options(source, &Options::gfm()).unwrap();
        html.strip_prefix("<p>")
            .and_then(|html| html.strip_suffix("</p>"))
            .unwrap_or(&html)
            .to_owned()
    }

    #[test]
    fn bold_closes_after_code_before_hangul() {
        assert_eq!(
            html("**Bazel의 `visibility`**가"),
            "<strong>Bazel의 <code>visibility</code></strong>가"
        );
        assert_eq!(
            super::plain_text("**Bazel의 `visibility`**가"),
            "Bazel의 visibility가"
        );
    }

    #[test]
    fn korean() {
        assert_eq!(
            html("**강조(괄호)**를 봅니다"),
            "<strong>강조(괄호)</strong>를 봅니다"
        );
        assert_eq!(html("*기울임(괄호)*를"), "<em>기울임(괄호)</em>를");
        assert_eq!(html("**「강조」**다"), "<strong>「강조」</strong>다");
    }

    #[test]
    fn japanese() {
        assert_eq!(html("**テスト。**です"), "<strong>テスト。</strong>です");
        assert_eq!(
            html("これは**「強調」**です"),
            "これは<strong>「強調」</strong>です"
        );
        assert_eq!(html("*「強調」*を"), "<em>「強調」</em>を");
    }

    #[test]
    fn chinese() {
        assert_eq!(
            html("**重要。**请阅读。"),
            "<strong>重要。</strong>请阅读。"
        );
        assert_eq!(html("这是**“重要”**的"), "这是<strong>“重要”</strong>的");
    }

    #[test]
    fn variation_selectors_count_as_the_character_they_follow() {
        // An ideographic variation selector after a kanji.
        assert_eq!(
            html("葛\u{E0100}**(骨)**です"),
            "葛\u{E0100}<strong>(骨)</strong>です"
        );
        // VS2 makes a quote the full-width, CJK one.
        assert_eq!(
            html("“\u{FE01}**（強調）**です"),
            "“\u{FE01}<strong>（強調）</strong>です"
        );
    }

    #[test]
    fn strikethrough() {
        assert_eq!(html("~~취소(괄호)~~를"), "<del>취소(괄호)</del>를");
        assert_eq!(html("~~削除。~~です"), "<del>削除。</del>です");
        assert_eq!(html("~취소(괄호)~를"), "<del>취소(괄호)</del>를");
    }

    #[test]
    fn underscores_stay_text_inside_cjk_words() {
        assert_eq!(html("__굵게(괄호)__를"), "__굵게(괄호)__를");
        assert_eq!(html("_강조。_다"), "_강조。_다");
    }

    #[test]
    fn text_without_cjk_is_unchanged() {
        assert_eq!(html("a **b** c"), "a <strong>b</strong> c");
        assert_eq!(html("**bold**text"), "<strong>bold</strong>text");
        assert_eq!(html("**a.**b"), "**a.**b");
        assert_eq!(html("snake_case_name"), "snake_case_name");
        assert_eq!(html("foo__bar__baz"), "foo__bar__baz");
        assert_eq!(
            html("**_bold italic_**"),
            "<strong><em>bold italic</em></strong>"
        );
        assert_eq!(html("~~**x**~~"), "<del><strong>x</strong></del>");
    }

    #[test]
    fn code_spans_keep_their_markers() {
        assert_eq!(html("`**x**`가"), "<code>**x**</code>가");
        assert_eq!(html("**`**`**가"), "<strong><code>**</code></strong>가");
    }

    #[test]
    fn a_marker_run_against_another_marker_inside_a_word_does_not_open() {
        // CommonMark's flanking rule, which upstream keeps and markdown-rs
        // relaxed: a run between a letter and another marker is not
        // left-flanking.
        assert_eq!(html("word**_x_**word"), "word**<em>x</em>**word");
    }
}
