//! Reading the markup of a page an agent wrote, as far as `html_preview` needs:
//! the sizes in it that follow the height of what shows it, and the images it
//! names by their path on this machine. Ported from upstream's `HtmlRender.ts`,
//! whose regular expressions look around what they match.

use std::ops::Range;

/// A stretch of a page that is not text between its tags.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Comment,
    Tag,
    /// What an element such as `<script>` holds, which is no markup.
    Raw(String),
}

/// Elements whose content is text up to their end tag.
const RAW: [&str; 10] = [
    "script",
    "style",
    "textarea",
    "title",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "noscript",
    "plaintext",
];

/// The extensions of the images a page may name, with their types.
pub(super) const IMAGES: [(&str, &str); 9] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("avif", "image/avif"),
    ("svg", "image/svg+xml"),
    ("bmp", "image/bmp"),
    ("ico", "image/x-icon"),
];
/// The longest path read as one, so a stray quote does not take a page in.
const MAX_PATH: usize = 2_048;

fn pieces(html: &str) -> Vec<(Piece, Range<usize>)> {
    let bytes = html.as_bytes();
    let mut pieces = Vec::new();
    let mut at = 0;
    while let Some(open) = find(html, "<", at) {
        if html[open..].starts_with("<!--") {
            let end = find(html, "-->", open + 2).map_or(html.len(), |end| end + 3);
            pieces.push((Piece::Comment, open..end));
            at = end;
            continue;
        }
        let first = bytes.get(open + 1);
        if !first.is_some_and(|byte| byte.is_ascii_alphabetic() || matches!(byte, b'/' | b'!')) {
            at = open + 1;
            continue;
        }
        let end = tag_end(bytes, open);
        pieces.push((Piece::Tag, open..end));
        at = end;
        let name = html[open + 1..end]
            .split(|char: char| !char.is_ascii_alphanumeric())
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if RAW.contains(&name.as_str()) {
            let close = raw_end(html, &name, end);
            pieces.push((Piece::Raw(name), end..close));
            at = close;
        }
    }
    pieces
}

/// `needle` in `text` from `at` on.
fn find(text: &str, needle: &str, at: usize) -> Option<usize> {
    Some(at + text.get(at..)?.find(needle)?)
}

/// Where the tag at `open` ends. A quote holds a `>` only as it opens a value.
fn tag_end(bytes: &[u8], open: usize) -> usize {
    let mut at = open + 1;
    let mut value = false;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'>' => return at + 1,
            b'"' | b'\'' if value => {
                let Some(length) = bytes[at + 1..].iter().position(|end| *end == byte) else {
                    return bytes.len();
                };
                at += length + 1;
                value = false;
            }
            b'=' => value = true,
            _ if byte.is_ascii_whitespace() => {}
            _ => value = false,
        }
        at += 1;
    }
    bytes.len()
}

/// Where the end tag of `name` starts, or the page ends.
fn raw_end(html: &str, name: &str, from: usize) -> usize {
    if name == "plaintext" {
        return html.len();
    }
    let mut at = from;
    while let Some(close) = find(html, "</", at) {
        let after = close + 2 + name.len();
        let named = html
            .get(close + 2..after)
            .is_some_and(|found| found.eq_ignore_ascii_case(name));
        let ends = html
            .as_bytes()
            .get(after)
            .is_none_or(|byte| byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>'));
        if named && ends {
            return close;
        }
        at = close + 2;
    }
    html.len()
}

/// The first size in `html` that follows the height of what shows it, such as
/// `100vh`: in a style sheet, a style attribute, or one a script spells out.
pub(super) fn viewport_height(html: &str) -> Option<&str> {
    pieces(html).into_iter().find_map(|(piece, range)| {
        let source = &html[range];
        match piece {
            Piece::Tag => style_attributes(source).into_iter().find_map(height_unit),
            Piece::Raw(name) if name == "style" => css_height_unit(source),
            Piece::Raw(name) if name == "script" => style_elements(source)
                .into_iter()
                .chain(style_attributes(source))
                .find_map(height_unit),
            _ => None,
        }
    })
}

/// The values `style=` is given in `source`, not those inside another
/// attribute's quotes when it is a tag.
fn style_attributes(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let tag = source.starts_with('<');
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'=' {
            at += 1;
            continue;
        }
        let name = source[..at].trim_end_matches(|char: char| char.is_ascii_whitespace());
        let style = name.len() > 5
            && name
                .get(name.len() - 5..)
                .is_some_and(|name| name.eq_ignore_ascii_case("style"))
            && bytes[name.len() - 6].is_ascii_whitespace();
        at += 1;
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let quote = bytes
            .get(at)
            .copied()
            .filter(|byte| matches!(byte, b'"' | b'\''));
        let start = at + usize::from(quote.is_some());
        let end = bytes[start..]
            .iter()
            .position(|byte| match quote {
                Some(quote) => *byte == quote,
                None => byte.is_ascii_whitespace() || *byte == b'>',
            })
            .map_or(bytes.len(), |length| start + length);
        if style {
            found.push(&source[start..end]);
        }
        // A script's `=` says nothing of what is quoted after it.
        if tag || style {
            at = end.max(at);
        }
    }
    found
}

/// What each `<style>` a script writes holds.
fn style_elements(script: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(open) = find(script, "<", at) {
        at = open + 1;
        let named = script
            .get(at..at + 5)
            .is_some_and(|name| name.eq_ignore_ascii_case("style"));
        let ends = script
            .as_bytes()
            .get(at + 5)
            .is_none_or(|byte| byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>'));
        if named && ends {
            let start = tag_end(script.as_bytes(), open);
            let end = raw_end(script, "style", start);
            found.push(&script[start..end]);
            at = end;
        }
    }
    found
}

/// [`height_unit`] in a style sheet, past what is no size in it: comments,
/// strings, escapes and unquoted addresses.
fn css_height_unit(css: &str) -> Option<&str> {
    let mut bytes = css.as_bytes().to_vec();
    let mut at = 0;
    while at < bytes.len() {
        let rest = &bytes[at..];
        // An escaped character is part of the name it is in, unlike the others.
        let (skipped, blank) = match rest[0] {
            b'\\' => (2, b'_'),
            b'/' if rest.starts_with(b"/*") => {
                let end = find(css, "*/", at + 2);
                (end.map_or(rest.len(), |end| end + 2 - at), b' ')
            }
            quote @ (b'"' | b'\'') => (string_length(rest, quote), b' '),
            b'u' | b'U' if rest.len() > 4 && rest[..4].eq_ignore_ascii_case(b"url(") => {
                let inside = rest[4..].iter().find(|byte| !byte.is_ascii_whitespace());
                if matches!(inside, Some(b'"' | b'\'')) {
                    (4, b' ')
                } else {
                    let end = rest.iter().position(|byte| *byte == b')');
                    (end.map_or(rest.len(), |end| end + 1), b' ')
                }
            }
            _ => {
                at += 1;
                continue;
            }
        };
        let end = (at + skipped).min(bytes.len());
        bytes[at..end].fill(blank);
        at = end;
    }
    // The same length as it was, so a place in one is the same in the other.
    css.get(height_range(&bytes)?)
}

/// How long the string at the start of `css` is. One never closed ends with its
/// line, as CSS ends it.
fn string_length(css: &[u8], quote: u8) -> usize {
    let mut at = 1;
    while let Some(&byte) = css.get(at) {
        match byte {
            b'\\' => at += 1,
            b'\n' | b'\r' | 0x0c => return at,
            _ if byte == quote => return at + 1,
            _ => {}
        }
        at += 1;
    }
    css.len()
}

/// The first length in `css` in a unit of the viewport's height. `vmin` is
/// none: the width of what shows a page caps it.
fn height_unit(css: &str) -> Option<&str> {
    css.get(height_range(css.as_bytes())?)
}

fn height_range(bytes: &[u8]) -> Option<Range<usize>> {
    let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    (0..bytes.len()).find_map(|at| {
        if !bytes[at].eq_ignore_ascii_case(&b'v') {
            return None;
        }
        let unit = ["max", "h", "b"].into_iter().find(|unit| {
            bytes
                .get(at + 1..at + 1 + unit.len())
                .is_some_and(|found| found.eq_ignore_ascii_case(unit.as_bytes()))
        })?;
        let end = at + 1 + unit.len();
        if bytes
            .get(end)
            .is_some_and(|byte| word(*byte) || *byte == b'-' || !byte.is_ascii())
        {
            return None;
        }
        // `svh`, `lvh` and `dvh` are its kin.
        let small = at > 0 && matches!(bytes[at - 1].to_ascii_lowercase(), b's' | b'l' | b'd');
        let number = number_start(bytes, if small { at - 1 } else { at })?;
        // A part of a name, a path or text in base64 is no length.
        let apart = number == 0
            || !(word(bytes[number - 1])
                || matches!(bytes[number - 1], b'.' | b'+' | b'/' | b'\\' | b'-'));
        apart.then_some(number..end)
    })
}

/// Where the number that ends at `end` starts, with its sign.
fn number_start(bytes: &[u8], end: usize) -> Option<usize> {
    let digits = |end: usize| {
        let mut start = end;
        while start > 0 && bytes[start - 1].is_ascii_digit() {
            start -= 1;
        }
        start
    };
    let signed = |at: usize| {
        if at > 0 && matches!(bytes[at - 1], b'+' | b'-') {
            at - 1
        } else {
            at
        }
    };
    let decimal = |end: usize| {
        let start = digits(end);
        if start == end {
            return None;
        }
        Some(if start > 0 && bytes[start - 1] == b'.' {
            digits(start - 1)
        } else {
            start
        })
    };
    let start = decimal(end)?;
    let power = signed(start);
    if power > 0
        && matches!(bytes[power - 1], b'e' | b'E')
        && let Some(base) = decimal(power - 1)
    {
        return Some(signed(base));
    }
    Some(signed(start))
}

/// An image a page names by a path on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Image {
    /// Where the page names it.
    pub at: Range<usize>,
    pub path: String,
}

/// The images `html` names by an absolute path, in quotes or `url()`, in order.
pub(super) fn local_images(html: &str) -> Vec<Image> {
    let bytes = html.as_bytes();
    let pieces = pieces(html);
    let mut pieces = pieces.iter().peekable();
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        while pieces.next_if(|(_, range)| range.end <= at).is_some() {}
        let within = pieces.peek().filter(|(_, range)| range.contains(&at));
        if let Some((Piece::Comment, range)) = within {
            at = range.end;
            continue;
        }
        let (start, end) = match bytes[at] {
            quote @ (b'"' | b'\'' | b'`') => {
                let start = at + 1;
                (start, path_end(bytes, start, |byte| byte == quote))
            }
            b'(' if at >= 3 && bytes[at - 3..at].eq_ignore_ascii_case(b"url") => {
                let spaces = bytes[at + 1..]
                    .iter()
                    .take_while(|byte| byte.is_ascii_whitespace())
                    .count();
                let start = at + 1 + spaces;
                let end = path_end(bytes, start, |byte| {
                    byte.is_ascii_whitespace() || matches!(byte, b')' | b'(' | b'"' | b'\'' | b'`')
                });
                let closed = end.filter(|end| html[*end..].trim_start().starts_with(')'));
                (start, closed)
            }
            _ => {
                at += 1;
                continue;
            }
        };
        at += 1;
        let Some(end) = end else {
            continue;
        };
        let named = &html[start..end];
        // An SVG may be named with the part of it that shows.
        let named = match named.split_once('#') {
            Some((file, _)) if file.to_ascii_lowercase().ends_with(".svg") => file,
            _ => named,
        };
        if mime(named).is_none() {
            continue;
        }
        let in_tag = matches!(within, Some((Piece::Tag, _)));
        let path = if in_tag {
            quick_xml::escape::unescape(named)
                .map_or_else(|_| named.to_owned(), |path| path.into_owned())
        } else {
            named.to_owned()
        };
        if !path.starts_with("//") {
            found.push(Image {
                at: start..start + named.len(),
                path,
            });
            at = end;
        }
    }
    found
}

/// Where a path that starts at `start` ends, when there is one.
fn path_end(bytes: &[u8], start: usize, ends: impl Fn(u8) -> bool) -> Option<usize> {
    let absolute = match bytes.get(start..)? {
        [b'/', rest @ ..] => rest.first() != Some(&b'/'),
        // A Windows one, which is missing elsewhere.
        [drive, b':', b'/' | b'\\', ..] => drive.is_ascii_alphabetic(),
        _ => false,
    };
    if !absolute {
        return None;
    }
    let most = bytes.len().min(start + MAX_PATH);
    let length = bytes[start..most]
        .iter()
        .position(|byte| ends(*byte) || matches!(byte, b'\n' | b'\r'))?;
    ends(bytes[start + length]).then_some(start + length)
}

/// The type of the image named `path`.
pub(super) fn mime(path: &str) -> Option<&'static str> {
    let (_, extension) = path.rsplit_once('.')?;
    IMAGES
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(extension))
        .map(|(_, mime)| *mime)
}

/// Whether `bytes` are an image's. A name is not asked: a key or a database
/// renamed to one, or linked from one, is none.
pub(super) fn is_image(bytes: &[u8]) -> bool {
    let at = |from: usize, wanted: &[u8]| bytes.get(from..from + wanted.len()) == Some(wanted);
    at(0, b"\x89PNG")
        || at(0, b"\xff\xd8\xff")
        || at(0, b"GIF8")
        || at(0, b"\0\0\x01\0")
        || at(0, b"BM") && at(6, b"\0\0\0\0")
        || at(0, b"RIFF") && at(8, b"WEBP")
        || at(4, b"ftyp")
            && [b"avif", b"avis", b"mif1"]
                .iter()
                .any(|brand| at(8, *brand))
        || is_svg(&String::from_utf8_lossy(&bytes[..bytes.len().min(4_096)]))
}

/// Whether the first element of `text` is an `<svg>`.
fn is_svg(text: &str) -> bool {
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        let after = if let Some(inside) = rest.strip_prefix("<?") {
            inside.split_once("?>")
        } else if let Some(inside) = rest.strip_prefix("<!--") {
            inside.split_once("-->")
        } else if rest
            .get(..9)
            .is_some_and(|start| start.eq_ignore_ascii_case("<!doctype"))
        {
            // One with declarations of its own is not looked into.
            rest.split_once('>')
                .filter(|(doctype, _)| !doctype.contains('['))
        } else {
            return rest
                .strip_prefix("<svg")
                .is_some_and(|rest| rest.starts_with([' ', '\t', '\r', '\n', '/', '>']));
        };
        let Some((_, after)) = after else {
            return false;
        };
        rest = after.trim_start();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_that_follows_the_height_is_found_where_it_is_one() {
        for (html, unit) in [
            ("<style>.a{height:100vh}</style>", "100vh"),
            ("<style>.a{min-height:calc(1E2DVH - 8px)}</style>", "1E2DVH"),
            ("<p style='margin:-.5vb'>", "-.5vb"),
            ("<p title='a > b' STYLE = height:50vmax>", "50vmax"),
            (
                "<script>el.innerHTML = '<p style=\"height:9svh\">'</script>",
                "9svh",
            ),
            ("<script>w(`<style>a{top:1lvh}</style>`)</script>", "1lvh"),
            ("<style>a{content:\"x\";top:2vh}", "2vh"),
        ] {
            assert_eq!(viewport_height(html), Some(unit), "{html}");
        }
        for html in [
            "<p>Use 100vh.</p>",
            "<!-- <style>a{top:1vh}</style> -->",
            "<style>/* 1vh */a{content:\"100vh\";background:url(/a-1vh.png)}</style>",
            "<style>.h-100vh,.h\\+100vh{width:100vw;height:50vmin}</style>",
            "<p title='style=\"top:1vh\"'>",
            "<script>const note = 'set 100vh'; a = 5</script>",
            "<textarea><style>a{top:1vh}</style></textarea>",
            "<style>a{content:'\\'1vh'}</style>",
        ] {
            assert_eq!(viewport_height(html), None, "{html}");
        }
    }

    #[test]
    fn an_image_is_found_by_its_path_and_never_in_a_comment() {
        let html = "<!-- \"/a/no.png\" --><img src=\"/a/b &amp; c.PNG\" alt='it'>\
            <script>const x = `/a/d.webp`, y = \"//host/e.png\", z = '/a/f.txt';</script>\
            <style>a{background:url( /a/g.jpg )}</style><use href='/a/h.svg#part'>\
            <img src='https://x/a.png'><img src='rel.png'>\
            <img src='C:\\a b\\i.png'><img src='d:/j.gif'><img src='\\\\host\\k.png'>";
        let found = local_images(html);
        let paths: Vec<_> = found.iter().map(|image| image.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/a/b & c.PNG",
                "/a/d.webp",
                "/a/g.jpg",
                "/a/h.svg",
                r"C:\a b\i.png",
                "d:/j.gif"
            ]
        );
        assert_eq!(&html[found[0].at.clone()], "/a/b &amp; c.PNG");
        assert_eq!(&html[found[3].at.clone()], "/a/h.svg");
    }

    #[test]
    fn what_a_file_holds_makes_it_an_image_not_its_name() {
        assert!(is_image(b"\x89PNG\r\n\x1a\n"));
        assert!(is_image(b"RIFF\0\0\0\0WEBPVP8 "));
        assert!(is_image(
            b"<?xml version='1.0'?>\n<!-- a --><!DOCTYPE svg><svg xmlns=''/>"
        ));
        assert!(!is_image(b"-----BEGIN OPENSSH PRIVATE KEY-----"));
        assert!(!is_image(b"<html><svg></svg></html>"));
        assert!(!is_image(b"<!-- never closed <svg>"));
        assert!(!is_image(b""));
    }
}
