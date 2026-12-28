//! Links to what a message carries beside its text, such as
//! `![shot.png](tern-context://v1/image/image_1)`.
//!
//! Conversations from before tern named its links hold the same links under
//! `t3-context://`, which read the same way.

/// What a context link's address starts with, before `<kind>/<id>`.
pub const PREFIX: &str = "tern-context://v1/";

/// The end of a link's label and the start of its address, tern's first.
const MARKERS: [&str; 2] = ["](tern-context://v1/", "](t3-context://v1/"];

/// The first place in `text` where a context link's label ends, and the length
/// from there to its `<kind>/<id>`.
pub fn find(text: &str) -> Option<(usize, usize)> {
    MARKERS
        .iter()
        .filter_map(|marker| Some((text.find(marker)?, marker.len())))
        .min()
}

/// Whether `text` holds a context link.
pub fn contains(text: &str) -> bool {
    find(text).is_some()
}

/// `text`, the start of a longer one, less the context link the cut fell in,
/// which no longer reads as one and would show its address.
pub fn without_cut_link(text: &str) -> &str {
    let whole = || {
        let end = text.rfind("](")?;
        let address = &text[end..];
        let cut = !address.contains(')')
            && MARKERS
                .iter()
                .any(|marker| address.starts_with(marker) || marker.starts_with(address));
        let label = text[..end].rfind('[').filter(|_| cut)?;
        // An image's link starts with `!`.
        Some(text[..label].strip_suffix('!').unwrap_or(&text[..label]))
    };
    whole().unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_the_cut_fell_in_goes_and_every_other_text_stays() {
        let whole = "See ![shot.png](tern-context://v1/image/image_1)";
        assert_eq!(without_cut_link(whole), whole);
        // From the start of its address to just before its end.
        for end in whole.find("](").unwrap() + 2..whole.len() {
            assert_eq!(without_cut_link(&whole[..end]), "See ", "{end}");
        }
        for text in [
            "See [the docs](https://example.com/a",
            "[a](t3-context://v1/file/f_1) and items[0]",
        ] {
            assert_eq!(without_cut_link(text), text);
        }
    }

    #[test]
    fn finds_the_first_link_under_either_name() {
        let text = "[a](t3-context://v1/file/f_1) ![b](tern-context://v1/image/i_1)";
        let (at, len) = find(text).unwrap();
        assert_eq!(&text[at + len..at + len + 8], "file/f_1");
        let rest = &text[at + len..];
        let (at, len) = find(rest).unwrap();
        assert_eq!(&rest[at + len..at + len + 9], "image/i_1");
        assert!(!contains(
            "[c](tern-thread://v1/t) [d](tern-context://v2/file/f)"
        ));
    }
}
