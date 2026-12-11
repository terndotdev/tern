//! Finding text as the find bars do: every occurrence of a query, ignoring
//! case the way upstream's thread search folds it.
//!
//! Ported from `foldThreadSearchCase` and `findThreadSearchOccurrences` in
//! `upstream/packages/shared/src/threadSearch.ts`. The conversation and the
//! Changes tab search with it, so a query finds the same text in both.

use std::ops::Range;

/// One character as find compares it, as upstream's `foldThreadSearchCase`:
/// lowercased where that gives one character, `ς` as `σ`, and a curly
/// apostrophe as a straight one, which a keyboard types.
fn fold_char(c: char) -> char {
    let mut lower = c.to_lowercase();
    let folded = match (lower.next(), lower.next(), lower.next()) {
        (Some(lower), None, _) => lower,
        // Lowercasing `İ` adds a combining dot, which is dropped.
        (Some('i'), Some('\u{307}'), None) => 'i',
        _ => c,
    };
    match folded {
        'ς' => 'σ',
        '‘' | '’' => '\'',
        other => other,
    }
}

/// `text` folded, and where each of its bytes came from in `text`, with one
/// more entry for its end.
fn fold(text: &str) -> (String, Vec<usize>) {
    let mut folded = String::with_capacity(text.len());
    let mut from = Vec::with_capacity(text.len() + 1);
    for (at, c) in text.char_indices() {
        let c = fold_char(c);
        folded.push(c);
        from.resize(folded.len(), at);
    }
    from.push(text.len());
    (folded, from)
}

/// Where `query` occurs in `text`, as byte ranges of `text`, without
/// overlapping, ignoring case as upstream's `findThreadSearchOccurrences`.
pub fn occurrences(text: &str, query: &str) -> Vec<Range<usize>> {
    if text.is_empty() || query.is_empty() {
        return Vec::new();
    }
    let (folded, from) = fold(text);
    let (query, _) = fold(query);
    let mut found = Vec::new();
    let mut cursor = 0;
    while let Some(at) = folded[cursor..].find(&query) {
        let start = cursor + at;
        let end = start + query.len();
        found.push(from[start]..from[end]);
        cursor = end;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_case_and_apostrophes_without_moving_offsets() {
        assert_eq!(occurrences("Hello hello HELLO", "hello").len(), 3);
        assert_eq!(occurrences("don’t", "don't"), vec![0..7]);
        assert_eq!(occurrences("ΟΔΟΣ οδος", "οδοσ").len(), 2);
        // `İ` lowercases with a dot, which find drops, and the range still
        // covers the character as written.
        let text = "xİstanbul";
        assert_eq!(occurrences(text, "istanbul"), vec![1..text.len()]);
        // The Kelvin sign lowercases to a shorter `k`.
        let text = "\u{212a}ey key";
        let found = occurrences(text, "key");
        assert_eq!(found.len(), 2);
        assert_eq!(&text[found[0].clone()], "\u{212a}ey");
    }

    #[test]
    fn occurrences_do_not_overlap() {
        assert_eq!(occurrences("aaaa", "aa"), vec![0..2, 2..4]);
        assert!(occurrences("abc", "").is_empty());
    }
}
