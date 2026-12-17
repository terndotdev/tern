//! `messageMatcher` (`packages/shared/src/paletteSearch.ts`): how well a
//! message matches a query, and where its snippet starts.

use std::borrow::Cow;

use regex::Regex;

use super::query::{EXACT_PHRASE_GAP, Tokens, message_search_tokens};
use super::text::{
    self, fold_in_place, index_of, is_alphanumeric, is_mark, is_symbol, is_word_start, units,
};
use tern_server_wire::schema::utf16_len;

const MID_WORD: f64 = 0.3;
const MESSAGE_PREFIX: f64 = 0.8;
const MESSAGE_PHRASE_BONUS: f64 = 0.25;
const MESSAGE_NEAR_BONUS: f64 = 0.1;
const MESSAGE_NEAR_SPAN: usize = 60;
const MESSAGE_WORD_START_LENGTH: usize = 4;

/// JavaScript's `\s`, as a regular expression class.
const SPACE: &str = r"[\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

/// A match a message cannot be graded exactly as upstream grades it, such as
/// a fold that changed the text's length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsure;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MessageMatch {
    pub quality: f64,
    /// Where the snippet starts, in UTF-16 units.
    pub offset: usize,
}

struct Token {
    token: Vec<u16>,
    folded: Vec<u16>,
    non_ascii: bool,
    must_start_word: bool,
    grades: bool,
}

/// `wordsTogether`: the words side by side, as typed. An exact pattern
/// leaves word boundaries to [`find_exact_phrase`]; the other checks that no
/// letter or digit touches either end, which upstream writes as lookarounds.
struct Phrase {
    pattern: Regex,
    exact: bool,
}

impl Phrase {
    fn new(words: &[String], exact: bool) -> Result<Option<Self>, Unsure> {
        if words.len() < 2 {
            return Ok(None);
        }
        // An empty word lets the pattern match whitespace alone, where the
        // lookarounds would backtrack differently.
        if words.iter().any(String::is_empty) {
            return Err(Unsure);
        }
        let escaped: Vec<String> = words.iter().map(|word| regex::escape(word)).collect();
        let gap = if exact {
            format!("{SPACE}{{1,{EXACT_PHRASE_GAP}}}")
        } else {
            format!("{SPACE}+")
        };
        let pattern = Regex::new(&format!("(?i){}", escaped.join(&gap))).map_err(|_| Unsure)?;
        Ok(Some(Self { pattern, exact }))
    }

    /// Where the phrase sits in `searched`, a straightened fold of `text` of
    /// the same length in UTF-16 units.
    fn find(&self, text: &[u16], searched: &str) -> Option<usize> {
        let mut from = 0;
        while from <= searched.len() {
            let found = self.pattern.find_at(searched, from)?;
            let start = utf16_len(&searched[..found.start()]);
            let whole = if self.exact {
                let end = start + utf16_len(found.as_str());
                starts_word_at(text, start) && ends_word_at(text, end)
            } else {
                let before = searched[..found.start()].chars().next_back();
                let after = searched[found.end()..].chars().next();
                !before.is_some_and(is_letter_or_number) && !after.is_some_and(is_letter_or_number)
            };
            if whole {
                return Some(start);
            }
            from = found.start() + searched[found.start()..].chars().next()?.len_utf8();
        }
        None
    }
}

fn is_letter_or_number(c: char) -> bool {
    use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
    matches!(
        c.general_category_group(),
        GeneralCategoryGroup::Letter | GeneralCategoryGroup::Number
    )
}

fn at(text: &[u16], index: usize) -> Option<u16> {
    text.get(index).copied()
}

fn before(text: &[u16], index: usize, back: usize) -> Option<u16> {
    index.checked_sub(back).and_then(|index| at(text, index))
}

/// `startsWordAt`.
fn starts_word_at(text: &[u16], index: usize) -> bool {
    let unit = at(text, index);
    if !is_alphanumeric(unit) && !is_symbol(unit) {
        return true;
    }
    is_word_start(
        before(text, index, 2),
        before(text, index, 1),
        text[index],
        at(text, index + 1),
    )
}

/// `endsWordAt`.
fn ends_word_at(text: &[u16], end: usize) -> bool {
    end >= text.len() || !is_alphanumeric(at(text, end)) || starts_word_at(text, end)
}

/// `HEX_ID`: seven or more hex characters with a digit.
fn is_hex_id(run: &[u16]) -> bool {
    run.len() >= 7
        && run
            .iter()
            .all(|&unit| u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_hexdigit()))
        && run
            .iter()
            .any(|&unit| u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_digit()))
}

struct Found {
    at: Vec<usize>,
    quality: f64,
}

/// `findMessageToken`: where `token` best sits in `folded`, a fold of `text`.
fn find_message_token(
    text: &[u16],
    folded: &[u16],
    token: &[u16],
    first_only: bool,
) -> Option<Found> {
    let mut quality = 0.0;
    let mut places: Vec<usize> = Vec::new();
    let (mut run_start, mut run_end, mut hex) = (0, None::<usize>, false);
    let mut from = 0;
    while let Some(index) = index_of(folded, token, from) {
        from = index + 1;
        if run_end.is_none_or(|end| index + token.len() > end) {
            let mut start = index;
            while start > 0 && is_alphanumeric(at(text, start - 1)) {
                start -= 1;
            }
            let mut end = index + token.len();
            while end < text.len() && is_alphanumeric(at(text, end)) {
                end += 1;
            }
            run_start = start;
            run_end = Some(end);
            hex = is_hex_id(&text[start.min(text.len())..end.min(text.len())]);
        }
        if hex && run_start < index {
            continue;
        }
        let found = if !starts_word_at(text, index) {
            MID_WORD
        } else if ends_word_at(text, index + token.len()) {
            1.0
        } else {
            MESSAGE_PREFIX
        };
        if found > quality {
            quality = found;
            places = vec![index];
            if first_only && quality == 1.0 {
                return Some(Found {
                    at: places,
                    quality,
                });
            }
        } else if !first_only && found == quality {
            places.push(index);
        }
    }
    (!places.is_empty()).then_some(Found {
        at: places,
        quality,
    })
}

/// `shortestSpan`: the shortest stretch holding one place of each word.
fn shortest_span(places: &[Vec<usize>]) -> (usize, f64) {
    let mut hits: Vec<(usize, usize)> = places
        .iter()
        .enumerate()
        .flat_map(|(word, at)| at.iter().map(move |&index| (index, word)))
        .collect();
    hits.sort_by_key(|&(index, _)| index);
    let mut counts = vec![0usize; places.len()];
    let mut covered = 0;
    let mut best = (hits.first().map_or(0, |&(index, _)| index), f64::INFINITY);
    let mut left = 0;
    for &(index, word) in &hits {
        counts[word] += 1;
        if counts[word] == 1 {
            covered += 1;
        }
        while covered == places.len() {
            let (first, first_word) = hits[left];
            let length = (index - first) as f64;
            if length < best.1 {
                best = (first, length);
            }
            counts[first_word] -= 1;
            if counts[first_word] == 0 {
                covered -= 1;
            }
            left += 1;
        }
    }
    best
}

fn without_marks(units: &[u16]) -> Vec<u16> {
    match text::text(units) {
        Some(text) => text::units(&text.chars().filter(|c| !is_mark(*c)).collect::<String>()),
        None => units.to_vec(),
    }
}

/// Curly apostrophes straight, which keeps every offset.
fn straight(text: &str) -> Cow<'_, str> {
    if text.contains(['\u{2018}', '\u{2019}']) {
        Cow::Owned(text.replace(['\u{2018}', '\u{2019}'], "'"))
    } else {
        Cow::Borrowed(text)
    }
}

/// `foldInPlace(text)`, made once and only when needed. Upstream reads the
/// text at offsets found in it, so it must keep the text's length.
fn folded<'a>(slot: &'a mut Option<Vec<u16>>, text: &[u16]) -> Result<&'a [u16], Unsure> {
    let folded = slot.get_or_insert_with(|| fold_in_place(text));
    if folded.len() == text.len() {
        Ok(folded)
    } else {
        Err(Unsure)
    }
}

fn non_ascii(units: &[u16]) -> bool {
    units.iter().any(|&unit| unit >= 0x80)
}

/// A query prepared once, since a search grades thousands of hits for it.
pub struct Matcher {
    tokens: Vec<Token>,
    long: usize,
    words: usize,
    exact: bool,
    phrase: Option<Phrase>,
    folded_phrase: Option<Phrase>,
    query_non_ascii: bool,
}

impl Matcher {
    pub fn new(query: &str) -> Result<Self, Unsure> {
        let Tokens {
            long,
            short,
            words,
            exact,
        } = message_search_tokens(query);
        let tokens = long
            .iter()
            .chain(&short)
            .map(|token| {
                let units = units(token);
                Token {
                    folded: without_marks(&fold_in_place(&units)),
                    non_ascii: non_ascii(&units),
                    must_start_word: token.chars().count() < MESSAGE_WORD_START_LENGTH,
                    grades: long.contains(token),
                    token: units,
                }
            })
            .collect();
        let folded_words: Vec<String> = words
            .iter()
            .map(|word| String::from_utf16_lossy(&without_marks(&fold_in_place(&units(word)))))
            .collect();
        Ok(Self {
            tokens,
            long: long.len(),
            words: words.len(),
            exact,
            phrase: Phrase::new(&words, exact)?,
            folded_phrase: Phrase::new(&folded_words, exact)?,
            query_non_ascii: non_ascii(&units(query)),
        })
    }

    /// `None` when the message does not match. `text` is `source` in UTF-16
    /// units.
    pub fn grade(&self, source: &str, text: &[u16]) -> Result<Option<MessageMatch>, Unsure> {
        let lower_source = source.to_lowercase();
        let lower = units(&lower_source);
        let (plain, plain_source) = if lower.len() == text.len() {
            (lower, lower_source)
        } else {
            let plain = fold_in_place(text);
            let plain_source = text::text(&plain).ok_or(Unsure)?;
            (plain, plain_source)
        };
        // Upstream reads the text at offsets found in its folds.
        if plain.len() != text.len() {
            return Err(Unsure);
        }
        let text_non_ascii = !source.is_ascii();
        let mut fold: Option<Vec<u16>> = None;
        let first_only = self.tokens.len() == 1;
        let mut quality: f64 = 1.0;
        let mut positions: Vec<Vec<usize>> = Vec::with_capacity(self.tokens.len());
        for token in &self.tokens {
            let mut found = find_message_token(text, &plain, &token.token, first_only);
            if found.as_ref().is_none_or(|found| found.quality != 1.0)
                && !token.folded.is_empty()
                && (token.non_ascii || text_non_ascii)
            {
                let folded = folded(&mut fold, text)?;
                if let Some(better) = find_message_token(text, folded, &token.folded, first_only) {
                    found = Some(better);
                }
            }
            let Some(found) = found else {
                return Ok(None);
            };
            if found.quality == MID_WORD && token.must_start_word {
                return Ok(None);
            }
            if token.grades {
                quality = quality.min(found.quality);
            }
            positions.push(found.at);
        }
        let mut together = self
            .phrase
            .as_ref()
            .and_then(|phrase| phrase.find(text, &straight(&plain_source)));
        if together.is_none()
            && (self.query_non_ascii || text_non_ascii)
            && let Some(phrase) = &self.folded_phrase
        {
            let folded = text::text(folded(&mut fold, text)?).ok_or(Unsure)?;
            together = phrase.find(text, &straight(&folded));
        }
        if let Some(offset) = together {
            return Ok(Some(MessageMatch {
                quality: quality + MESSAGE_PHRASE_BONUS,
                offset,
            }));
        }
        if self.exact && (self.words > 1 || quality < 1.0) {
            return Ok(None);
        }
        let (start, length) = shortest_span(&positions);
        Ok(Some(MessageMatch {
            quality: if self.long > 1 && length <= MESSAGE_NEAR_SPAN as f64 {
                quality + MESSAGE_NEAR_BONUS
            } else {
                quality
            },
            offset: start,
        }))
    }
}
