//! JavaScript's string semantics, where thread search depends on them.
//!
//! Upstream matches, folds and cuts message text as JavaScript strings: by
//! UTF-16 code unit, with `toLowerCase`, `normalize` and regular expressions
//! that test one code unit at a time. Search results carry those offsets in
//! their snippets, so Rust works on the same units.

use std::sync::OnceLock;

use unicode_normalization::UnicodeNormalization;
use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory};

pub use tern_server_wire::schema::is_js_whitespace;

pub fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// The text of `units`, or `None` when they split a surrogate pair, which
/// Rust cannot hold and serde would not write as JavaScript does.
pub fn text(units: &[u16]) -> Option<String> {
    String::from_utf16(units).ok()
}

/// The character a lone code unit is, as a regular expression with the `u`
/// flag reads a one-unit string: a surrogate half is no character.
fn character(unit: Option<u16>) -> Option<char> {
    unit.and_then(|unit| char::from_u32(unit.into()))
}

fn category(unit: Option<u16>) -> Option<GeneralCategory> {
    character(unit).map(UnicodeGeneralCategory::general_category)
}

fn group(unit: Option<u16>) -> Option<GeneralCategoryGroup> {
    character(unit).map(UnicodeGeneralCategory::general_category_group)
}

/// `/[\p{L}\p{N}]/u`.
pub fn is_alphanumeric(unit: Option<u16>) -> bool {
    matches!(
        group(unit),
        Some(GeneralCategoryGroup::Letter | GeneralCategoryGroup::Number)
    )
}

/// `/\p{So}/u`.
pub fn is_symbol(unit: Option<u16>) -> bool {
    category(unit) == Some(GeneralCategory::OtherSymbol)
}

/// `/\p{N}/u`.
fn is_digit(unit: Option<u16>) -> bool {
    group(unit) == Some(GeneralCategoryGroup::Number)
}

fn is_lowercase(unit: Option<u16>) -> bool {
    category(unit) == Some(GeneralCategory::LowercaseLetter)
}

fn is_uppercase(unit: Option<u16>) -> bool {
    category(unit) == Some(GeneralCategory::UppercaseLetter)
}

/// `LETTER_MARK`: a vowel sign or accent, but not a variation selector.
fn is_letter_mark(unit: Option<u16>) -> bool {
    !matches!(unit, Some(0xFE00..=0xFE0F))
        && matches!(
            category(unit),
            Some(GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark)
        )
}

/// `SPACELESS`: Thai, Lao, Myanmar and Khmer.
fn is_spaceless(unit: Option<u16>) -> bool {
    matches!(
        unit,
        Some(0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF)
    )
}

fn is_apostrophe(unit: Option<u16>) -> bool {
    matches!(unit, Some(0x27 | 0x2019))
}

/// `isCjk`, on a code point.
pub fn is_cjk(code: u32) -> bool {
    matches!(
        code,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

/// `hasCjkWord`: two such characters already make a word.
pub fn has_cjk_word(token: &str) -> bool {
    token
        .chars()
        .any(|c| is_cjk(c.into()) || matches!(u32::from(c), 0xAC00..=0xD7AF))
}

/// `isWordStart` over single code units, `None` where upstream passes `""`.
pub fn is_word_start(
    before_previous: Option<u16>,
    previous: Option<u16>,
    unit: u16,
    next: Option<u16>,
) -> bool {
    let current = Some(unit);
    let after_apostrophe = is_apostrophe(previous) && is_alphanumeric(before_previous);
    let continues_word = is_alphanumeric(previous)
        || (is_letter_mark(previous) && is_alphanumeric(current) && !is_spaceless(current));
    (is_alphanumeric(current) || is_symbol(current))
        && !after_apostrophe
        && (previous.is_none()
            || !continues_word
            || (is_lowercase(previous) && is_uppercase(current))
            || (is_uppercase(previous) && is_uppercase(current) && is_lowercase(next))
            || is_digit(previous) != is_digit(current)
            || is_cjk(unit.into()))
}

/// Whether `c` is `\p{M}`.
pub fn is_mark(c: char) -> bool {
    c.general_category_group() == GeneralCategoryGroup::Mark
}

/// `foldCharacter`: one character with its accents dropped and its case
/// lowered, and a typed straight apostrophe for a curly one.
fn fold_character(c: char) -> String {
    let lowered = std::iter::once(c)
        .nfkd()
        .filter(|c| !is_mark(*c))
        .collect::<String>()
        .to_lowercase();
    let sigma = lowered.replacen('ς', "σ", 1);
    match sigma.find(['‘', '’']) {
        Some(at) => {
            let mut folded = sigma;
            let width = folded[at..].chars().next().map_or(0, char::len_utf8);
            folded.replace_range(at..at + width, "'");
            folded
        }
        None => sigma,
    }
}

/// What `foldInPlace` turns each code unit from U+0080 up into: its fold
/// when that is one unit, else itself.
fn fold_table() -> &'static [u16] {
    static TABLE: OnceLock<Box<[u16]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..=u16::MAX)
            .map(|unit| {
                let Some(c) = (unit >= 0x80).then(|| character(Some(unit))).flatten() else {
                    return unit;
                };
                let folded = units(&fold_character(c));
                if folded.len() == 1 { folded[0] } else { unit }
            })
            .collect()
    })
}

/// `foldInPlace`: case and accents folded one code unit at a time, so offsets
/// still read from the source.
pub fn fold_in_place(source: &[u16]) -> Vec<u16> {
    let table = fold_table();
    let folded: Vec<u16> = source
        .iter()
        .map(|&unit| table[usize::from(unit)])
        .collect();
    to_lower_case(&folded)
}

/// `String.prototype.toLowerCase`. A surrogate half alone is kept as it is.
pub fn to_lower_case(source: &[u16]) -> Vec<u16> {
    match text(source) {
        Some(text) => units(&text.to_lowercase()),
        None => source.to_vec(),
    }
}

/// `String.prototype.normalize("NFC")`.
pub fn nfc(text: &str) -> String {
    text.nfc().collect()
}

/// `String.prototype.normalize("NFD")`.
pub fn nfd(text: &str) -> String {
    text.nfd().collect()
}

/// `text.trim()`, on units.
pub fn trim(source: &[u16]) -> &[u16] {
    let space = |unit: &u16| character(Some(*unit)).is_some_and(is_js_whitespace);
    let start = source
        .iter()
        .position(|unit| !space(unit))
        .unwrap_or(source.len());
    let end = source
        .iter()
        .rposition(|unit| !space(unit))
        .map_or(start, |at| at + 1);
    &source[start..end]
}

/// Whether a unit is JavaScript's `\s`.
pub fn is_space(unit: u16) -> bool {
    character(Some(unit)).is_some_and(is_js_whitespace)
}

/// `String.prototype.indexOf(needle, from)`.
pub fn index_of(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(haystack.len()));
    }
    let first = needle[0];
    let last_start = haystack.len().checked_sub(needle.len())?;
    let mut at = from;
    while at <= last_start {
        let offset = haystack[at..=last_start]
            .iter()
            .position(|&unit| unit == first)?;
        at += offset;
        if haystack[at..at + needle.len()] == *needle {
            return Some(at);
        }
        at += 1;
    }
    None
}
