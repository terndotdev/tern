//! Web and thread links typed or pasted into the composer, drawn as the
//! conversation draws a link. ⌘-click (Ctrl-click off macOS) opens the
//! link under the pointer. A
//! plain click or drag still places the caret and selects, as in any text.
//!
//! An address ends at whitespace, at a character no address carries
//! unencoded (`<`, `>`, `"`, `` ` ``, `{`, `}`, `|`, `\`, `^`) and at the
//! first character past ASCII. Korean is often written straight after an
//! address (`https://example.com에서`), and the syllable being composed with
//! an input method sits there too, so neither joins the link. Browsers copy
//! an address with its non-ASCII parts percent-encoded, which stays whole.

use std::ops::Range;

use gpui_kit::component::input::{TextDecoration, TextareaState};
use gpui_kit::{Bounds, HighlightStyle, Hsla, Pixels, Point, UnderlineStyle, px};
use tern_composer::composer_attachments;
use tern_composer::composer_menu;
use tern_protocol::thread_links;

/// The links in `text`, in order: each address's bytes, without the
/// punctuation that closes the sentence or the brackets around it.
pub fn url_spans(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let thread_scheme = thread_links::scheme_len(&bytes[at..]);
        let Some(scheme) = thread_scheme.or_else(|| web_scheme_len(&bytes[at..])) else {
            at += 1;
            continue;
        };
        // `xhttp://` is a word that happens to hold a scheme, not a link.
        let joined = at > 0 && bytes[at - 1].is_ascii_alphanumeric();
        let host = at + scheme;
        let (end, valid) = if thread_scheme.is_some() {
            let end = thread_end(bytes, at, host);
            (end, thread_links::parse(&text[at..end]).is_some())
        } else {
            let end = host
                + bytes[host..]
                    .iter()
                    .take_while(|&&b| is_url_byte(b))
                    .count();
            let end = trim_end(bytes, host, end, b".,:;!?'*_~");
            // A web link names a host: `https://` alone or followed by `.` is no link.
            let valid = end > host && (bytes[host].is_ascii_alphanumeric() || bytes[host] == b'[');
            (end, valid)
        };
        if !joined && valid {
            spans.push(at..end);
            at = end;
        } else {
            at = host;
        }
    }
    spans
}

/// The links in the composer's `text`, leaving out the file mentions
/// and attachments, which show as chips and open as chips do.
fn composer_links(text: &str) -> Vec<Range<usize>> {
    let chips: Vec<Range<usize>> = composer_menu::file_mentions(text)
        .into_iter()
        .map(|mention| mention.range)
        .chain(
            composer_attachments::chip_links(text)
                .into_iter()
                .map(|chip| chip.range),
        )
        .collect();
    url_spans(text)
        .into_iter()
        .filter(|link| {
            !chips
                .iter()
                .any(|chip| chip.start < link.end && link.start < chip.end)
        })
        .collect()
}

/// How the composer draws its links: in the theme's `link` color with
/// the faint underline the conversation gives a link.
pub fn decorations(text: &str, link: Hsla) -> Vec<TextDecoration> {
    let style = HighlightStyle {
        color: Some(link),
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(link.opacity(0.4)),
            wavy: false,
        }),
        ..Default::default()
    };
    composer_links(text)
        .into_iter()
        .map(|range| TextDecoration::new(range, style))
        .collect()
}

/// The link of `links` whose text is under `position`, where `bounds` gives
/// where a range of `text` shows on screen, or `None` when it is not laid
/// out. A point past the end of a line, or between two words, is on no
/// link, though the caret a click there places may touch one.
pub fn link_at(
    text: &str,
    links: &[Range<usize>],
    position: Point<Pixels>,
    bounds: impl Fn(&Range<usize>) -> Option<Bounds<Pixels>>,
) -> Option<Range<usize>> {
    links
        .iter()
        .find(|link| {
            text[(*link).clone()].char_indices().any(|(index, char)| {
                let start = link.start + index;
                // A character that wraps to the next row has no single box;
                // the next one's covers the row it starts.
                bounds(&(start..start + char.len_utf8())).is_some_and(|bounds| {
                    bounds.size.width > px(0.)
                        && bounds.size.height > px(0.)
                        && bounds.contains(&position)
                })
            })
        })
        .cloned()
}

/// The address of the link under `position` in the composer, as the
/// window places it.
pub fn link_under(state: &TextareaState, position: Point<Pixels>) -> Option<String> {
    let text = state.value();
    let links = composer_links(&text);
    if links.is_empty() {
        return None;
    }
    let link = link_at(&text, &links, position, |range| {
        state.range_to_bounds(range)
    })?;
    Some(text[link].to_owned())
}

/// The length of the `http://` or `https://` that starts `bytes`, in any case.
fn web_scheme_len(bytes: &[u8]) -> Option<usize> {
    ["https://", "http://"].into_iter().find_map(|scheme| {
        bytes
            .get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme.as_bytes()))
            .then_some(scheme.len())
    })
}

/// Whether an address carries `byte` as it is.
fn is_url_byte(byte: u8) -> bool {
    byte.is_ascii_graphic() && !b"<>\"`{}|\\^".contains(&byte)
}

/// An explicit destination can end in punctuation that belongs to its ID.
/// Otherwise a bare URL ends at sentence punctuation or a closing bracket.
fn thread_end(bytes: &[u8], start: usize, body: usize) -> usize {
    let angled = bytes[..start].ends_with(b"<");
    let mut parens = 0usize;
    let mut end = body;
    for &b in &bytes[body..] {
        if !is_url_byte(b) {
            break;
        }
        if !angled {
            match b {
                b'(' => parens += 1,
                b')' if parens > 0 => parens -= 1,
                b')' | b']' => break,
                _ => {}
            }
        }
        end += 1;
    }
    if angled || bytes[..start].ends_with(b"](") {
        end
    } else {
        trim_end(bytes, body, end, b".,;!?'*~")
    }
}

/// Where the address in `bytes[host..end]` really ends: before the
/// punctuation that closes a sentence, and before a closing bracket with no
/// opening one inside the address, as in `(see https://example.com)`.
fn trim_end(bytes: &[u8], host: usize, mut end: usize, punctuation: &[u8]) -> usize {
    while end > host {
        let last = bytes[end - 1];
        let unopened = |open, close| {
            let span = &bytes[host..end];
            let count = |byte| span.iter().filter(|&&b| b == byte).count();
            last == close && count(open) < count(close)
        };
        if punctuation.contains(&last) || unopened(b'(', b')') || unopened(b'[', b']') {
            end -= 1;
        } else {
            break;
        }
    }
    end
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, size};

    use super::*;

    fn links(text: &str) -> Vec<&str> {
        url_spans(text)
            .into_iter()
            .map(|range| &text[range])
            .collect()
    }

    #[test]
    fn finds_http_and_https_addresses_in_any_case() {
        assert_eq!(
            links("see https://example.com/a?b=1#c and HTTP://Example.org"),
            ["https://example.com/a?b=1#c", "HTTP://Example.org"]
        );
    }

    #[test]
    fn finds_bare_and_markdown_thread_links_in_both_schemes() {
        let text = "See [Build \\[UI\\]](tern-thread://v2/lab/mcp:thread.)다음 +                    or T3-THREAD://v1/mcp%3Athread%20two, +                    then [legacy](<t3-thread://v1/mcp:x(y)>) +                    or tern-thread://v1/mcp:thread_한글";
        assert_eq!(
            links(text),
            [
                "tern-thread://v2/lab/mcp:thread.",
                "T3-THREAD://v1/mcp%3Athread%20two",
                "t3-thread://v1/mcp:x(y)",
                "tern-thread://v1/mcp:thread_"
            ]
        );
    }

    #[test]
    fn leaves_malformed_thread_links_as_text() {
        assert!(
            links("xtern-thread://v1/a t3-thread://v2//a tern-thread://v1/%ZZ tern-thread://v3/a")
                .is_empty()
        );
    }

    #[test]
    fn leaves_out_sentence_punctuation_and_unopened_brackets() {
        assert_eq!(links("Go to https://example.com."), ["https://example.com"]);
        assert_eq!(links("https://example.com, then"), ["https://example.com"]);
        assert_eq!(
            links("Really https://example.com?!"),
            ["https://example.com"]
        );
        assert_eq!(
            links("(see https://example.com/docs)"),
            ["https://example.com/docs"]
        );
        assert_eq!(
            links("[docs](https://example.com/docs)."),
            ["https://example.com/docs"]
        );
        assert_eq!(links("'https://example.com'"), ["https://example.com"]);
    }

    #[test]
    fn keeps_brackets_the_address_opens() {
        assert_eq!(
            links("https://en.wikipedia.org/wiki/Rust_(programming_language)."),
            ["https://en.wikipedia.org/wiki/Rust_(programming_language)"]
        );
        assert_eq!(links("http://[::1]:3773/path"), ["http://[::1]:3773/path"]);
    }

    #[test]
    fn needs_a_host_and_a_word_boundary() {
        assert!(links("https://").is_empty());
        assert!(links("https://.").is_empty());
        assert!(links("ftp://example.com").is_empty());
        assert!(links("xhttps://example.com").is_empty());
        assert_eq!(links("a:https://example.com"), ["https://example.com"]);
    }

    #[test]
    fn stops_at_whitespace_and_line_ends() {
        assert_eq!(
            links("https://a.example\nhttps://b.example\thttps://c.example"),
            [
                "https://a.example",
                "https://b.example",
                "https://c.example"
            ]
        );
        assert_eq!(links("<https://example.com>"), ["https://example.com"]);
    }

    #[test]
    fn korean_around_an_address_is_not_part_of_it() {
        let text = "링크는 https://example.com/경로에서 봤어요";
        let spans = url_spans(text);
        assert_eq!(spans, vec![10..30]);
        assert_eq!(&text[spans[0].clone()], "https://example.com/");
        assert_eq!(links("주소:https://example.com"), ["https://example.com"]);
    }

    #[test]
    fn a_syllable_being_composed_does_not_join_the_link() {
        // An input method keeps the syllable it composes in the text, right
        // where the caret is; the link before it keeps its bytes.
        for composing in ["ㅇ", "에", "에ㅅ", "日"] {
            let text = format!("https://example.com{composing}");
            assert_eq!(url_spans(&text), vec![0..19], "{composing}");
        }
        let text = "한글 https://example.com 한";
        assert_eq!(url_spans(text), vec![7..26]);
    }

    #[test]
    fn web_links_leave_chips_alone() {
        let mention = composer_menu::file_link("src/main.rs");
        let text = format!(
            "{mention} and ![shot.png](tern-context://v1/image/image_1) at https://example.com"
        );
        assert_eq!(
            composer_links(&text)
                .into_iter()
                .map(|range| &text[range])
                .collect::<Vec<_>>(),
            ["https://example.com"]
        );
    }

    /// A row of monospaced characters 10 wide and 20 tall, one row per line
    /// of `text`, as the composer lays it out.
    fn grid(text: &str) -> impl Fn(&Range<usize>) -> Option<Bounds<Pixels>> + '_ {
        move |range| {
            let row = text[..range.start].matches('\n').count();
            let line_start = text[..range.start].rfind('\n').map_or(0, |at| at + 1);
            let column = text[line_start..range.start].chars().count();
            let width = text[range.clone()].chars().count();
            Some(Bounds::new(
                point(px(10. * column as f32), px(20. * row as f32)),
                size(px(10. * width as f32), px(20.)),
            ))
        }
    }

    #[test]
    fn hit_testing_finds_the_link_under_the_pointer() {
        let text = "go https://a.example now\nand https://b.example";
        let links = composer_links(text);
        let at = |x: f32, y: f32| {
            link_at(text, &links, point(px(x), px(y)), grid(text)).map(|range| &text[range])
        };
        // On the first and the last character of the first link.
        assert_eq!(at(35., 10.), Some("https://a.example"));
        assert_eq!(at(199., 10.), Some("https://a.example"));
        // On the space before it and the one after it.
        assert_eq!(at(25., 10.), None);
        assert_eq!(at(205., 10.), None);
        // The second line's link, and past its end.
        assert_eq!(at(45., 30.), Some("https://b.example"));
        assert_eq!(at(300., 30.), None);
    }

    #[test]
    fn hit_testing_skips_what_is_not_laid_out() {
        let text = "https://example.com";
        let links = composer_links(text);
        let position = point(px(5.), px(5.));
        assert_eq!(link_at(text, &links, position, |_| None), None);
        // A character that wraps reports an inverted box.
        let inverted = |_: &Range<usize>| {
            Some(Bounds::from_corners(
                point(px(10.), px(10.)),
                point(px(0.), px(30.)),
            ))
        };
        assert_eq!(link_at(text, &links, position, inverted), None);
    }

    #[test]
    fn hit_testing_counts_bytes_after_korean_text() {
        let text = "한글 https://example.com";
        let links = composer_links(text);
        assert_eq!(links, vec![7..26]);
        // `한글 ` is three characters, so the link starts at x = 30.
        let hit = link_at(text, &links, point(px(31.), px(5.)), grid(text));
        assert_eq!(hit, Some(7..26));
        assert_eq!(
            link_at(text, &links, point(px(15.), px(5.)), grid(text)),
            None
        );
    }
}
