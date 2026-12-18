//! `recordThreadOpen` and the query folding it stores picks with, from
//! `packages/shared/src/paletteSearch.ts`.
//!
//! JavaScript strings are UTF-16, and upstream folds and cuts them one unit at a time, so this
//! works on UTF-16 units too.

use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
use serde_json::{Value, json};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

use tern_server_wire::schema::is_js_whitespace;

const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
const SEARCH_RECENCY_HALF_LIFE_MS: f64 = 14.0 * DAY_MS;
const THREAD_OPEN_DEDUPE_MS: f64 = 10.0 * 60.0 * 1000.0;
const PICK_WINDOW_MS: f64 = 21.0 * DAY_MS;
const THREAD_SEARCH_PICK_LIMIT: usize = 3;
const THREAD_SEARCH_PICK_MAX_LENGTH: usize = 32;

/// `foldCharacter`: NFKD, without combining marks, lowercased, with a final sigma and curly
/// apostrophes made plain.
fn fold_character(character: char) -> String {
    let character = character.to_string();
    let decomposed = DecomposingNormalizerBorrowed::new_nfkd().normalize(&character);
    let without_marks: String = decomposed
        .chars()
        .filter(|c| c.general_category_group() != GeneralCategoryGroup::Mark)
        .collect();
    let lowered = without_marks.to_lowercase();
    let sigma = lowered.replacen('ς', "σ", 1);
    match sigma.find(['‘', '’']) {
        Some(at) => {
            let mut text = sigma.clone();
            let end = at + sigma[at..].chars().next().map_or(0, char::len_utf8);
            text.replace_range(at..end, "'");
            text
        }
        None => sigma,
    }
}

/// `foldInPlace`: each character from U+0080 to U+FFFF that folds to one UTF-16 unit is
/// replaced, then the whole text is lowercased.
fn fold_in_place(text: &str) -> String {
    let replaced: String = text
        .chars()
        .map(|character| {
            let code = u32::from(character);
            if !(0x80..=0xFFFF).contains(&code) {
                return character.to_string();
            }
            let folded = fold_character(character);
            if folded.encode_utf16().count() == 1 {
                folded
            } else {
                character.to_string()
            }
        })
        .collect();
    replaced.to_lowercase()
}

/// `QUOTE_OR_SPACE`.
fn quote_or_space(character: char) -> bool {
    matches!(character, '"' | '\'' | '`' | '“' | '”' | '‘' | '’') || is_js_whitespace(character)
}

/// `unwrapQuery`: without quotes and white space around it.
fn unwrap_query(query: &str) -> &str {
    query.trim_matches(quote_or_space)
}

/// `foldQueryWords`.
fn fold_query_words(query: &str) -> String {
    let normalized = ComposingNormalizerBorrowed::new_nfc().normalize(unwrap_query(query));
    fold_in_place(&normalized)
        .split(is_js_whitespace)
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `pickedQuery`: folded, cut to 32 UTF-16 units without splitting a pair, and trimmed.
pub fn picked_query(query: &str) -> String {
    let folded: Vec<u16> = fold_query_words(query).encode_utf16().collect();
    let mut cut = &folded[..folded.len().min(THREAD_SEARCH_PICK_MAX_LENGTH)];
    if cut
        .last()
        .is_some_and(|unit| (0xD800..=0xDBFF).contains(unit))
    {
        cut = &cut[..cut.len() - 1];
    }
    String::from_utf16_lossy(cut)
        .trim_matches(is_js_whitespace)
        .to_owned()
}

/// A number as `JSON.stringify` writes it: whole numbers without a fraction.
pub fn js_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// `recordThreadOpen`: the open stats after an open at `at`. `previous` is the stored stats as
/// `LenientThreadOpens` reads them, `null` included.
pub fn record_open(previous: &Value, at: i64, query: Option<&str>) -> Value {
    let at_ms = at as f64;
    let previous = previous.as_object();
    let pick = picked_query(query.unwrap_or_default());
    let earlier: Vec<Value> = previous
        .and_then(|previous| previous.get("picks"))
        .and_then(Value::as_array)
        .map(|picks| {
            picks
                .iter()
                .filter(|entry| {
                    entry["at"]
                        .as_f64()
                        .is_some_and(|picked| at_ms - picked <= PICK_WINDOW_MS)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let picks: Vec<Value> = if pick.is_empty() {
        earlier
    } else {
        std::iter::once(json!({ "query": pick, "at": at }))
            .chain(
                earlier
                    .into_iter()
                    .filter(|entry| entry["query"].as_str() != Some(pick.as_str())),
            )
            .take(THREAD_SEARCH_PICK_LIMIT)
            .collect()
    };
    let opened_at = previous
        .and_then(|previous| previous.get("openedAt"))
        .and_then(Value::as_f64);
    if let (Some(previous), Some(opened_at)) = (previous, opened_at)
        && at_ms - opened_at < THREAD_OPEN_DEDUPE_MS
    {
        let mut kept = previous.clone();
        kept.insert("picks".to_owned(), Value::Array(picks));
        return Value::Object(kept);
    }
    let score = match (previous, opened_at) {
        (Some(previous), Some(opened_at)) => {
            let score = previous.get("score").and_then(Value::as_f64).unwrap_or(0.0);
            let decay = 2f64.powf(-(at_ms - opened_at).max(0.0) / SEARCH_RECENCY_HALF_LIFE_MS);
            score * decay + 1.0
        }
        _ => 1.0,
    };
    json!({ "openedAt": at, "score": js_number(score), "picks": picks })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_fold_case_accents_and_quotes() {
        assert_eq!(picked_query("  \"Café  Shell\" "), "cafe shell");
        assert_eq!(picked_query("ΟΔΟΣ"), "οδοσ");
    }

    #[test]
    fn a_long_pick_is_cut_without_splitting_an_emoji() {
        let query = format!("{}😀", "a".repeat(31));
        assert_eq!(picked_query(&query), "a".repeat(31));
    }

    #[test]
    fn a_second_open_within_ten_minutes_only_adds_its_pick() {
        let first = record_open(&Value::Null, 1_000_000, Some("Shell"));
        assert_eq!(
            first,
            json!({ "openedAt": 1_000_000, "score": 1, "picks": [{ "query": "shell", "at": 1_000_000 }] })
        );
        let second = record_open(&first, 1_060_000, Some("other"));
        assert_eq!(second["openedAt"], 1_000_000);
        assert_eq!(second["score"], 1);
        assert_eq!(second["picks"][0]["query"], "other");
        assert_eq!(second["picks"][1]["query"], "shell");
    }

    #[test]
    fn a_later_open_decays_the_score() {
        let first = record_open(&Value::Null, 0, None);
        let two_weeks = (14.0 * DAY_MS) as i64;
        let later = record_open(&first, two_weeks, None);
        assert_eq!(later["score"], json!(1.5));
    }
}
