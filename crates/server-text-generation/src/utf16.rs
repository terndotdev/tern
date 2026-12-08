//! JavaScript's string measures, which upstream's limits count in: UTF-16 code units. A cut
//! never splits a character, as upstream's cuts step back from half a surrogate pair.

pub(crate) use tern_server_wire::schema::{is_js_whitespace, js_trim, utf16_len as len};

/// The longest prefix of `text` of at most `units` code units.
pub(crate) fn prefix(text: &str, units: usize) -> &str {
    let mut count = 0;
    for (index, character) in text.char_indices() {
        count += character.len_utf16();
        if count > units {
            return &text[..index];
        }
    }
    text
}

/// The longest suffix of `text` of at most `units` code units.
pub(crate) fn suffix(text: &str, units: usize) -> &str {
    let mut count = 0;
    for (index, character) in text.char_indices().rev() {
        count += character.len_utf16();
        if count > units {
            return &text[index + character.len_utf8()..];
        }
    }
    text
}

/// `text.split(/\r?\n/g)[0]`.
pub(crate) fn first_line(text: &str) -> &str {
    let line = text.split('\n').next().unwrap_or_default();
    line.strip_suffix('\r').unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_count_code_units_and_keep_pairs_whole() {
        assert_eq!(prefix("ab😀c", 3), "ab");
        assert_eq!(prefix("ab😀c", 4), "ab😀");
        assert_eq!(suffix("a😀bc", 3), "bc");
        assert_eq!(suffix("a😀bc", 4), "😀bc");
        assert_eq!(suffix("abc", 0), "");
        assert_eq!(first_line("one\r\ntwo"), "one");
    }
}
