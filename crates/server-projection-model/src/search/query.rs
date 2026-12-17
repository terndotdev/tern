//! How a query becomes words and the SQL inputs that find its hits:
//! `messageSearchTokens`, `foldSearchQuery` and `pickedQuery`
//! (`packages/shared/src/paletteSearch.ts`), and `buildMessageSearch`
//! (`orchestration-v2/ThreadSearch.ts`).

use std::sync::OnceLock;

use super::text::{self, has_cjk_word, is_js_whitespace, is_mark, units};

/// A message token shorter than this is too short to search alone.
const MESSAGE_TOKEN_MIN_LENGTH: usize = 3;
/// The most whitespace between two words of an exact query in a message.
pub const EXACT_PHRASE_GAP: usize = 16;
/// The newest hits read per query.
const MESSAGE_HIT_LIMIT: u32 = 2000;
/// How many of the newest index hits the filters may pass over.
pub const MESSAGE_CANDIDATE_LIMIT: u32 = 10_000;
/// Picked queries are stored this long.
const THREAD_SEARCH_PICK_MAX_LENGTH: usize = 32;

/// A query's words, as `messageSearchTokens` splits them.
#[derive(Debug, PartialEq)]
pub struct Tokens {
    /// Every one must match.
    pub long: Vec<String>,
    /// These only narrow hits.
    pub short: Vec<String>,
    /// Every token, in the order typed.
    pub words: Vec<String>,
    /// The query is in double quotes.
    pub exact: bool,
}

fn is_quote_or_space(unit: u16) -> bool {
    matches!(unit, 0x22 | 0x27 | 0x60 | 0x201C | 0x201D | 0x2018 | 0x2019) || text::is_space(unit)
}

fn is_double_quote(unit: u16) -> bool {
    matches!(unit, 0x22 | 0x201C | 0x201D)
}

/// `unwrapQuery`: without the quotes and spaces around it.
fn unwrap_query(query: &str) -> String {
    let units = units(query);
    let start = units
        .iter()
        .position(|&unit| !is_quote_or_space(unit))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|&unit| !is_quote_or_space(unit))
        .map_or(start, |at| at + 1);
    // Quotes and spaces are whole characters, so the cut keeps every pair.
    String::from_utf16_lossy(&units[start..end])
}

/// `isExactQuery`: double quotes around the whole query.
pub fn is_exact_query(query: &str) -> bool {
    let trimmed = units(query.trim_matches(is_js_whitespace));
    trimmed.len() > 2 && is_double_quote(trimmed[0]) && is_double_quote(trimmed[trimmed.len() - 1])
}

fn split_words(text: &str) -> Vec<String> {
    text.split(is_js_whitespace)
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn message_search_tokens(query: &str) -> Tokens {
    let unwrapped = unwrap_query(query).replace(['\u{2018}', '\u{2019}'], "'");
    let words = split_words(&text::nfc(&unwrapped).to_lowercase());
    let searchable = |token: &String| {
        let length = token.chars().count();
        length >= MESSAGE_TOKEN_MIN_LENGTH || (length == 2 && has_cjk_word(token))
    };
    Tokens {
        long: words
            .iter()
            .filter(|token| searchable(token))
            .cloned()
            .collect(),
        short: words
            .iter()
            .filter(|token| !searchable(token))
            .cloned()
            .collect(),
        words,
        exact: is_exact_query(query),
    }
}

/// `foldQueryWords`.
fn fold_query_words(query: &str) -> String {
    let folded = text::fold_in_place(&units(&text::nfc(&unwrap_query(query))));
    split_words(&String::from_utf16_lossy(&folded)).join(" ")
}

/// `foldSearchQuery`: folded and whitespace-collapsed; an exact query keeps
/// straight double quotes around its words.
pub fn fold_search_query(query: &str) -> String {
    let words = fold_query_words(query);
    if !words.is_empty() && is_exact_query(query) {
        format!("\"{words}\"")
    } else {
        words
    }
}

/// `pickedQuery`: a query as a pick is stored and compared.
pub fn picked_query(query: &str) -> Vec<u16> {
    let words = units(&fold_query_words(query));
    let mut cut = &words[..words.len().min(THREAD_SEARCH_PICK_MAX_LENGTH)];
    if cut
        .last()
        .is_some_and(|unit| (0xD800..=0xDBFF).contains(unit))
    {
        cut = &cut[..cut.len() - 1];
    }
    text::trim(cut).to_vec()
}

/// Latin letters that fold to an ASCII letter, grouped by it in the order
/// upstream groups them (`accentedForms`).
fn accented_forms() -> &'static [(char, Vec<char>)] {
    static FORMS: OnceLock<Vec<(char, Vec<char>)>> = OnceLock::new();
    FORMS.get_or_init(|| {
        let mut groups: Vec<(char, Vec<char>)> = Vec::new();
        for code in (0xC0..0x250).chain(0x1E00..0x1F00) {
            let Some(c) = char::from_u32(code) else {
                continue;
            };
            let Some(letter) = ascii_letter(&fold_search_query(&c.to_string())) else {
                continue;
            };
            match groups.iter_mut().find(|(key, _)| *key == letter) {
                Some((_, forms)) => forms.push(c),
                None => groups.push((letter, vec![c])),
            }
        }
        groups
    })
}

fn ascii_letter(folded: &str) -> Option<char> {
    let mut chars = folded.chars();
    match (chars.next(), chars.next()) {
        (Some(c @ 'a'..='z'), None) => Some(c),
        _ => None,
    }
}

/// `MESSAGE_HOLDS_ACCENTED_LATIN`: text that may hold one of those letters,
/// by UTF-8 lead byte.
pub fn holds_accented_latin() -> &'static str {
    static CONDITION: OnceLock<String> = OnceLock::new();
    CONDITION.get_or_init(|| {
        let mut leads: Vec<u8> = Vec::new();
        for (_, forms) in accented_forms() {
            for c in forms {
                let mut bytes = [0; 4];
                let lead = c.encode_utf8(&mut bytes).as_bytes()[0];
                if !leads.contains(&lead) {
                    leads.push(lead);
                }
            }
        }
        leads
            .iter()
            .map(|lead| format!("instr(CAST(message.text AS BLOB), x'{lead:02x}') > 0"))
            .collect::<Vec<_>>()
            .join(" OR ")
    })
}

/// `accentInsensitiveGlob`: `token` anywhere, in any case and with or
/// without Latin accents.
fn accent_insensitive_glob(token: &str) -> String {
    let mut pattern = String::from("*");
    for c in token.chars() {
        match ascii_letter(&fold_search_query(&c.to_string())) {
            Some(letter) => {
                pattern.push('[');
                pattern.push(letter);
                pattern.push(letter.to_ascii_uppercase());
                if let Some((_, forms)) = accented_forms().iter().find(|(key, _)| *key == letter) {
                    pattern.extend(forms);
                }
                pattern.push(']');
            }
            None if matches!(c, '*' | '?' | '[') => {
                pattern.push('[');
                pattern.push(c);
                pattern.push(']');
            }
            None => pattern.push(c),
        }
    }
    pattern.push('*');
    pattern
}

/// `shortTokenSpellings`: each spelling a short word outside ASCII can match.
fn short_token_spellings(token: &str) -> Vec<String> {
    let mut spellings = vec![String::new()];
    for c in token.chars() {
        let character = c.to_string();
        let plain: String = text::nfd(&character)
            .chars()
            .filter(|c| !is_mark(*c))
            .collect();
        let forms = [
            character.clone(),
            character.to_uppercase(),
            plain.clone(),
            plain.to_uppercase(),
        ];
        spellings = spellings
            .iter()
            .flat_map(|prefix| forms.iter().map(move |form| format!("{prefix}{form}")))
            .collect();
    }
    let mut unique: Vec<String> = Vec::with_capacity(spellings.len());
    for spelling in spellings {
        if !unique.contains(&spelling) {
            unique.push(spelling);
        }
    }
    unique
}

/// The SQL inputs of a message search (`buildMessageSearch`).
#[derive(Debug, PartialEq)]
pub struct Search {
    /// The FTS5 query, or `None` to scan messages instead.
    pub fts: Option<String>,
    /// `[{ token, accentInsensitive }]`, as JSON.
    pub substrings: String,
    /// Spellings per short word outside ASCII, as JSON.
    pub short_spellings: String,
    pub hit_limit: u32,
}

/// `None` when the query has no token long enough to search.
pub fn build_message_search(query: &str, has_index: bool) -> Option<Search> {
    let Tokens {
        long,
        short,
        words,
        exact,
    } = message_search_tokens(query);
    if long.is_empty() {
        return None;
    }
    let indexed = has_index && long.iter().all(|token| token.chars().count() >= 3);
    let narrowing = short.iter().filter(|token| token.is_ascii());
    let phrases = long
        .iter()
        .map(|token| format!("\"{}\"", token.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ");
    let near = (exact && long.len() > 1)
        .then(|| text::units(&words.join(" ")).len() + (words.len() - 1) * EXACT_PHRASE_GAP);
    let fts = indexed.then(|| match near {
        Some(near) => format!("NEAR({phrases}, {near})"),
        None => phrases,
    });
    let substrings: Vec<serde_json::Value> = if indexed {
        narrowing.collect::<Vec<_>>()
    } else {
        long.iter().chain(narrowing).collect()
    }
    .into_iter()
    .map(|token| {
        serde_json::json!({
            "token": token,
            "accentInsensitive": accent_insensitive_glob(token),
        })
    })
    .collect();
    let short_spellings: Vec<Vec<String>> = short
        .iter()
        .filter(|token| !token.is_ascii())
        .map(|token| short_token_spellings(token))
        .collect();
    Some(Search {
        fts,
        substrings: serde_json::Value::Array(substrings).to_string(),
        short_spellings: serde_json::to_string(&short_spellings).ok()?,
        hit_limit: if exact && words.len() > 1 {
            MESSAGE_CANDIDATE_LIMIT
        } else {
            MESSAGE_HIT_LIMIT
        },
    })
}
