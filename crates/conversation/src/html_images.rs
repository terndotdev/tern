//! The HTML images of a Markdown file, as GitHub shows a README's: a
//! `<picture>` is the `<img>` its theme picks, and an image linked with
//! `<a href>` in a line of text keeps its link. The text view reads the
//! rest of the HTML itself.

use std::borrow::Cow;
use std::ops::Range;

use base64::Engine as _;
use markdown::ParseOptions;
use markdown::mdast::Node;

use crate::markdown::parse;

/// `source` with each `<picture>` in its HTML replaced by the `<img>` the
/// theme, dark or not, picks from it, and each `<a href>` around images
/// in a line of text made a Markdown link, which the text view keeps on
/// the images. Markdown parses an inline tag alone, so the link of
/// `<a href="…"><img …></a>` in a paragraph or a table cell would be lost.
/// HTML in code is left as written, and so is anything else.
pub fn prepare(source: &str, dark: bool) -> Cow<'_, str> {
    if !contains_tag(source, "<picture") && !contains_tag(source, "<img") {
        return Cow::Borrowed(source);
    }
    let mut options = ParseOptions::gfm();
    // As the text view parses it.
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    let Some(root) = parse(source, &options) else {
        return Cow::Borrowed(source);
    };
    let mut html = Vec::new();
    let mut edits = Vec::new();
    walk(&root, &mut html, &mut edits);
    edits.extend(pictures(source, &html, dark));
    if edits.is_empty() {
        return Cow::Borrowed(source);
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(source.len());
    let mut last = 0;
    for (range, text) in edits {
        // Edits never overlap: a link's tags and a picture are separate
        // nodes. One that would is skipped rather than garbling the text.
        if range.start < last {
            continue;
        }
        out.push_str(&source[last..range.start]);
        out.push_str(&text);
        last = range.end;
    }
    out.push_str(&source[last..]);
    Cow::Owned(out)
}

/// Whether `source` holds `tag`, ignoring case.
fn contains_tag(source: &str, tag: &str) -> bool {
    source
        .as_bytes()
        .windows(tag.len())
        .any(|window| window.eq_ignore_ascii_case(tag.as_bytes()))
}

/// Collects where the HTML under `node` is, and the edits that make each
/// `<a href>` around images among its children a Markdown link.
fn walk(node: &Node, html: &mut Vec<Range<usize>>, edits: &mut Vec<(Range<usize>, String)>) {
    if let Node::Html(_) = node
        && let Some(at) = node.position()
    {
        html.push(at.start.offset..at.end.offset);
    }
    let Some(children) = node.children() else {
        return;
    };
    linked_images(children, edits);
    for child in children {
        walk(child, html, edits);
    }
}

/// The edits that turn `<a href="x">` … `</a>` among `children`, with only
/// tags and white space between and an image among them, into `[` …
/// `](<x>)`, whose label the text view reads as the same HTML.
fn linked_images(children: &[Node], edits: &mut Vec<(Range<usize>, String)>) {
    let mut at = 0;
    while at < children.len() {
        let Some(href) = html_value(&children[at]).and_then(link_open) else {
            at += 1;
            continue;
        };
        let mut image = false;
        let mut close = None;
        for (offset, child) in children[at + 1..].iter().enumerate() {
            match child {
                Node::Html(tag) if is_link_close(&tag.value) => {
                    close = Some(at + 1 + offset);
                    break;
                }
                Node::Html(tag) if link_open(&tag.value).is_some() => break,
                Node::Html(tag) => image |= contains_tag(&tag.value, "<img"),
                Node::Text(text) if text.value.trim().is_empty() => {}
                Node::Break(_) => {}
                _ => break,
            }
        }
        let (Some(close), true) = (close, image) else {
            at += 1;
            continue;
        };
        let (Some(open), Some(end)) = (children[at].position(), children[close].position()) else {
            at = close + 1;
            continue;
        };
        edits.push((open.start.offset..open.end.offset, "[".to_owned()));
        edits.push((
            end.start.offset..end.end.offset,
            format!("](<{}>)", destination(&href)),
        ));
        at = close + 1;
    }
}

fn html_value(node: &Node) -> Option<&str> {
    match node {
        Node::Html(html) => Some(&html.value),
        _ => None,
    }
}

/// The `href` of an opening `<a>` tag, when it is one with a link that fits
/// on a line.
fn link_open(tag: &str) -> Option<String> {
    let tag = parse_tag(tag.trim())?;
    if tag.name != "a" || tag.closing {
        return None;
    }
    let href = tag.attribute("href")?;
    (!href.trim().is_empty() && !href.contains(['\n', '\r'])).then(|| href.trim().to_owned())
}

fn is_link_close(tag: &str) -> bool {
    parse_tag(tag.trim()).is_some_and(|tag| tag.closing && tag.name == "a")
}

/// `href` as a Markdown link destination in angle brackets, where only a
/// backslash and the brackets themselves need escaping. Entities stay, as
/// Markdown reads them as HTML does.
fn destination(href: &str) -> String {
    let mut out = String::with_capacity(href.len());
    for ch in href.chars() {
        if matches!(ch, '\\' | '<' | '>') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// The edits that replace each `<picture>` in the HTML at `html` with the
/// `<img>` it shows in the theme. A picture whose closing tag is not HTML
/// too, such as one cut by a code span, is left alone.
fn pictures(source: &str, html: &[Range<usize>], dark: bool) -> Vec<(Range<usize>, String)> {
    let lower = source.to_ascii_lowercase();
    let in_html = |at: usize| html.iter().any(|range| range.contains(&at));
    let mut edits = Vec::new();
    let mut from = 0;
    while let Some(found) = lower[from..].find("<picture") {
        let start = from + found;
        from = start + "<picture".len();
        let opens = lower[from..]
            .chars()
            .next()
            .is_some_and(|ch| ch == '>' || ch == '/' || ch.is_ascii_whitespace());
        if !opens || !in_html(start) {
            continue;
        }
        let Some(close) = lower[from..].find("</picture") else {
            break;
        };
        let close = from + close;
        let Some(end) = lower[close..].find('>').map(|end| close + end + 1) else {
            break;
        };
        if !in_html(close) || lower[from..close].contains("<picture") {
            continue;
        }
        if let Some(img) = chosen(&source[start..end], dark) {
            edits.push((start..end, img));
        }
        from = end;
    }
    edits
}

/// The `<img>` tag `picture` shows in the theme: the first `<source>`
/// whose media and type apply, sized by it or else by the picture's
/// `<img>`, with that `<img>`'s text. `None` when nothing applies and the
/// picture has no `<img>` of its own.
fn chosen(picture: &str, dark: bool) -> Option<String> {
    let tags = tags(picture);
    let img = tags.iter().find(|tag| tag.name == "img");
    let source = tags
        .iter()
        .filter(|tag| tag.name == "source")
        .find(|tag| applies(tag, dark))
        .and_then(|tag| Some((tag, first_candidate(tag.attribute("srcset")?)?)));
    let (src, sized) = match (source, img) {
        (Some((tag, src)), _) => (src, tag),
        (None, Some(img)) => (img.attribute("src")?.to_owned(), img),
        (None, None) => return None,
    };
    let mut out = format!("<img src={}", quoted(&src));
    let alt = img.and_then(|img| img.attribute("alt"));
    let title = img.and_then(|img| img.attribute("title"));
    for (name, value) in [("alt", alt), ("title", title)] {
        if let Some(value) = value {
            out.push_str(&format!(" {name}={}", quoted(value)));
        }
    }
    for name in ["width", "height"] {
        let value = sized
            .attribute(name)
            .or_else(|| img.and_then(|img| img.attribute(name)));
        if let Some(value) = value {
            out.push_str(&format!(" {name}={}", quoted(value)));
        }
    }
    out.push('>');
    Some(out)
}

/// Whether a `<source>` applies in the theme: its `media`, when it has
/// one, asks for this color scheme, and its `type`, when it has one, is a
/// format tern draws. Other media queries cannot be told here, so a source
/// that has only those is passed over.
fn applies(source: &Tag<'_>, dark: bool) -> bool {
    let media_applies = match source.attribute("media") {
        None => true,
        Some(media) => {
            let media: String = media
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .collect::<String>()
                .to_ascii_lowercase();
            if media.contains("prefers-color-scheme:dark") {
                dark
            } else if media.contains("prefers-color-scheme:light") {
                !dark
            } else {
                media.is_empty() || media == "all"
            }
        }
    };
    let type_applies = source.attribute("type").is_none_or(|kind| {
        matches!(
            kind.trim().to_ascii_lowercase().as_str(),
            "image/png"
                | "image/jpeg"
                | "image/jpg"
                | "image/gif"
                | "image/webp"
                | "image/svg+xml"
                | "image/bmp"
                | "image/tiff"
        )
    });
    media_applies && type_applies
}

/// The first image address of a `srcset`, without its size or density.
fn first_candidate(srcset: &str) -> Option<String> {
    let first = srcset.trim_start_matches(|ch: char| ch.is_whitespace() || ch == ',');
    let url = first
        .split(char::is_whitespace)
        .next()?
        .trim_end_matches(',');
    (!url.is_empty()).then(|| url.to_owned())
}

/// `value` in the quotes it can stand in.
fn quoted(value: &str) -> String {
    if value.contains('"') {
        format!("'{value}'")
    } else {
        format!("\"{value}\"")
    }
}

/// An HTML tag as written: its name in lower case and its attributes with
/// their values as they stand, entities and all.
#[derive(Debug)]
struct Tag<'a> {
    name: String,
    closing: bool,
    attributes: Vec<(String, &'a str)>,
}

impl<'a> Tag<'a> {
    fn attribute(&self, name: &str) -> Option<&'a str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| *value)
    }
}

/// The tags in `html`, in order, without comments.
fn tags(html: &str) -> Vec<Tag<'_>> {
    let mut found = Vec::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        rest = &rest[open..];
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |end| &after[end + 3..]);
            continue;
        }
        let Some(end) = tag_end(rest) else {
            break;
        };
        if let Some(tag) = parse_tag(&rest[..end]) {
            found.push(tag);
        }
        rest = &rest[end..];
    }
    found
}

/// Where the tag at the start of `html` ends, past its `>`, skipping any
/// `>` in a quoted value.
fn tag_end(html: &str) -> Option<usize> {
    let mut quote = None;
    for (at, ch) in html.char_indices().skip(1) {
        match (quote, ch) {
            (Some(open), ch) if ch == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(ch),
            (None, '>') => return Some(at + 1),
            (None, '<') => return None,
            _ => {}
        }
    }
    None
}

/// `tag`, one whole tag from `<` to `>`.
fn parse_tag(tag: &str) -> Option<Tag<'_>> {
    let inner = tag.strip_prefix('<')?.strip_suffix('>')?;
    let inner = inner.strip_suffix('/').unwrap_or(inner);
    let (closing, inner) = match inner.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, inner),
    };
    let name_len = inner
        .find(|ch: char| !ch.is_ascii_alphanumeric())
        .unwrap_or(inner.len());
    if name_len == 0 {
        return None;
    }
    let name = inner[..name_len].to_ascii_lowercase();
    let mut attributes = Vec::new();
    let mut rest = &inner[name_len..];
    loop {
        rest = rest.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '/');
        if rest.is_empty() {
            break;
        }
        let key_len = rest
            .find(|ch: char| ch.is_whitespace() || ch == '=' || ch == '/')
            .unwrap_or(rest.len());
        if key_len == 0 {
            // A stray `=`: drop it and read on.
            rest = &rest[1..];
            continue;
        }
        let key = rest[..key_len].to_ascii_lowercase();
        rest = rest[key_len..].trim_start();
        let value = match rest.strip_prefix('=') {
            Some(after) => {
                let after = after.trim_start();
                match after.chars().next() {
                    Some(quote @ ('"' | '\'')) => {
                        let body = &after[1..];
                        let end = body.find(quote).unwrap_or(body.len());
                        rest = body.get(end + 1..).unwrap_or("");
                        &body[..end]
                    }
                    _ => {
                        let end = after.find(char::is_whitespace).unwrap_or(after.len());
                        rest = &after[end..];
                        &after[..end]
                    }
                }
            }
            None => "",
        };
        attributes.push((key, value));
    }
    Some(Tag {
        name,
        closing,
        attributes,
    })
}

/// Whether `src` is a `data:` URL, which carries its bytes itself.
pub fn is_data_url(src: &str) -> bool {
    src.get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
}

/// The bytes a `data:` URL carries, base64 or percent-encoded, when it is
/// one.
pub fn data_url(src: &str) -> Option<Vec<u8>> {
    let rest = src.trim();
    if !is_data_url(rest) {
        return None;
    }
    let (header, payload) = rest[5..].split_once(',')?;
    if header
        .rsplit(';')
        .next()
        .is_some_and(|last| last.trim().eq_ignore_ascii_case("base64"))
    {
        let payload: String = payload.chars().filter(|ch| !ch.is_whitespace()).collect();
        base64::engine::general_purpose::STANDARD
            .decode(payload)
            .ok()
    } else {
        tern_protocol::uri::decode(payload).map(String::into_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::UNREADABLE;

    const PICTURE: &str = "<picture>\n  <source media=\"(prefers-color-scheme: dark)\" srcset=\"./dark.svg\" width=\"60\">\n  <source media=\"(prefers-color-scheme: light)\" srcset=\"./light.svg\" width=\"60\">\n  <img src=\"./fallback.svg\" alt=\"Logo\" height=\"40\">\n</picture>";

    #[test]
    fn a_picture_shows_the_source_for_the_theme() {
        let text = format!("# App\n\n{PICTURE}\n\nAfter.\n");
        assert_eq!(
            prepare(&text, true),
            "# App\n\n<img src=\"./dark.svg\" alt=\"Logo\" width=\"60\" height=\"40\">\n\nAfter.\n"
        );
        assert_eq!(
            prepare(&text, false),
            "# App\n\n<img src=\"./light.svg\" alt=\"Logo\" width=\"60\" height=\"40\">\n\nAfter.\n"
        );
    }

    #[test]
    fn a_file_the_parser_panics_on_stays_as_it_is_written() {
        for unreadable in UNREADABLE {
            let text = format!("{PICTURE}\n\n{unreadable}");
            assert_eq!(prepare(&text, true), text);
        }
    }

    #[test]
    fn a_picture_with_no_source_for_the_theme_shows_its_img() {
        let text = "<picture>\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"d.png\">\n<img src=\"l.png\" width=\"32\">\n</picture>\n";
        assert_eq!(prepare(text, false), "<img src=\"l.png\" width=\"32\">\n");
        // A query tern cannot answer passes over its source, and an
        // unknown format too.
        let text = "<picture><source media=\"(min-width: 600px)\" srcset=\"wide.png\"><source type=\"image/avif\" srcset=\"a.avif\"><source srcset=\"b.png 1x, c.png 2x\"><img src=\"d.png\"></picture>\n";
        assert_eq!(prepare(text, true), "<img src=\"b.png\">\n");
    }

    #[test]
    fn pictures_inside_an_html_table_are_chosen_too() {
        let text = format!(
            "<table>\n<tr>\n<td align=\"center\">\n{PICTURE}\n<br />\ntern\n</td>\n</tr>\n</table>\n"
        );
        let shown = prepare(&text, true);
        assert!(shown.contains("<td align=\"center\">\n<img src=\"./dark.svg\""));
        assert!(!shown.contains("<picture"));
        assert!(shown.contains("<br />\ntern\n</td>"));
    }

    #[test]
    fn a_picture_in_a_line_of_text_is_chosen() {
        let text = "Logo: <picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"d.png\"><img src=\"l.png\"></picture> here\n";
        assert_eq!(prepare(text, true), "Logo: <img src=\"d.png\"> here\n");
    }

    #[test]
    fn html_in_code_stays_as_written() {
        let text = format!(
            "```html\n{PICTURE}\n<a href=\"x\"><img src=\"y\"></a>\n```\n\nUse `<picture><img src=\"a.png\"></picture>` or `<a href=\"x\"><img src=\"y\"></a>`.\n"
        );
        assert_eq!(prepare(&text, true), text);
    }

    #[test]
    fn a_linked_image_in_a_line_keeps_its_link() {
        let text = "<a href=\"https://github.com/terndotdev/tern\"><img src=\"https://img.shields.io/badge/Repo-181717\" width=\"80\" /></a>\n<span><img src=\"./badge.svg\" alt=\"Badge\" /></span>\n";
        assert_eq!(
            prepare(text, true),
            "[<img src=\"https://img.shields.io/badge/Repo-181717\" width=\"80\" />](<https://github.com/terndotdev/tern>)\n<span><img src=\"./badge.svg\" alt=\"Badge\" /></span>\n"
        );
    }

    #[test]
    fn a_linked_image_in_a_table_cell_keeps_its_link() {
        let text = "| Project | Link |\n| --- | --- |\n| tern | <a href=\"https://x.dev/a b\"> <img src=\"b.svg\"> </a> |\n";
        assert_eq!(
            prepare(text, false),
            "| Project | Link |\n| --- | --- |\n| tern | [ <img src=\"b.svg\"> ](<https://x.dev/a b>) |\n"
        );
    }

    #[test]
    fn a_link_without_an_image_or_with_text_stays_html() {
        let text = "<a href=\"x\">Docs</a> and <a href=\"y\"><img src=\"z\"> more</a>\n";
        assert_eq!(prepare(text, true), text);
        // An HTML block keeps its own links; the text view reads them.
        let text = "<p align=\"center\">\n<a href=\"x\"><img src=\"y\"></a>\n</p>\n";
        assert_eq!(prepare(text, true), text);
    }

    #[test]
    fn a_link_s_address_is_escaped_for_markdown() {
        assert_eq!(destination("a\\b<c>"), "a\\\\b\\<c\\>");
    }

    #[test]
    fn markdown_without_html_images_is_left_alone() {
        let text = "# Title\n\n![x](a.png) and <b>bold</b>\n";
        assert!(matches!(prepare(text, true), Cow::Borrowed(_)));
    }

    #[test]
    fn tags_read_quoted_and_bare_values() {
        let tags = tags("<img SRC='a>b.png' width=60 alt=\"x\" hidden/><!-- <img src=c> -->");
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].name, "img");
        assert_eq!(tags[0].attribute("src"), Some("a>b.png"));
        assert_eq!(tags[0].attribute("width"), Some("60"));
        assert_eq!(tags[0].attribute("alt"), Some("x"));
        assert_eq!(tags[0].attribute("hidden"), Some(""));
    }

    #[test]
    fn data_urls_give_their_bytes() {
        assert_eq!(
            data_url("data:image/png;base64,iVBORw0KGgo="),
            Some(b"\x89PNG\r\n\x1a\n".to_vec())
        );
        assert_eq!(
            data_url("data:image/svg+xml,%3Csvg%3E%3C/svg%3E"),
            Some(b"<svg></svg>".to_vec())
        );
        assert_eq!(data_url("https://x.dev/a.png"), None);
        assert_eq!(data_url("data:image/png;base64,not*base64"), None);
    }
}
