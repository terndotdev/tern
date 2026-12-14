//! What a model's answer becomes before tern uses it: upstream's `sanitizeCommitSubject`,
//! `sanitizePrTitle` and `sanitizeThreadTitle` (`textGenerationUtils.ts`), and
//! `sanitizeBranchFragment`, `formatGeneratedBranchName` and `sanitizeFeatureBranchName`
//! (`packages/shared/src/git.ts`).

use std::sync::LazyLock;

use icu_normalizer::DecomposingNormalizerBorrowed;
use regex::Regex;
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use crate::utf16::{self, is_js_whitespace, js_trim};

const MAX_COMMIT_SUBJECT: usize = 72;
const MAX_THREAD_TITLE_CHARS: usize = 120;

/// `sanitizeCommitSubject`.
pub fn commit_subject(raw: &str) -> String {
    let single_line = js_trim(utf16::first_line(js_trim(raw)));
    let subject = js_trim(single_line.trim_end_matches('.'));
    if subject.is_empty() {
        return "Update project files".to_owned();
    }
    if utf16::len(subject) <= MAX_COMMIT_SUBJECT {
        return subject.to_owned();
    }
    let mut kept = String::new();
    let mut units = 0;
    for grapheme in subject.graphemes(true) {
        let size = utf16::len(grapheme);
        if units + size > MAX_COMMIT_SUBJECT {
            break;
        }
        kept.push_str(grapheme);
        units += size;
    }
    let kept = kept.trim_end_matches(is_js_whitespace);
    if kept.is_empty() {
        "Update project files".to_owned()
    } else {
        kept.to_owned()
    }
}

/// `sanitizePrTitle`.
pub fn pr_title(raw: &str) -> String {
    let single_line = js_trim(utf16::first_line(js_trim(raw)));
    if single_line.is_empty() {
        "Update project changes".to_owned()
    } else {
        single_line.to_owned()
    }
}

/// `sanitizeThreadTitle`: a JSON-wrapped title unwrapped, one line, outer quotes and runs of
/// white space gone, and at most 120 code units.
pub fn thread_title(raw: &str) -> String {
    let decoded = serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|value| value.get("title")?.as_str().map(str::to_owned));
    let title = decoded.as_deref().unwrap_or(raw);
    let line = js_trim(utf16::first_line(js_trim(title)));
    let unquoted = js_trim(strip_matching_quotes(line));
    let mut normalized = String::with_capacity(unquoted.len());
    let mut in_space = false;
    for character in unquoted.chars() {
        if is_js_whitespace(character) {
            if !in_space {
                normalized.push(' ');
            }
            in_space = true;
        } else {
            normalized.push(character);
            in_space = false;
        }
    }
    if js_trim(&normalized).is_empty() {
        return "New thread".to_owned();
    }
    if utf16::len(&normalized) <= MAX_THREAD_TITLE_CHARS {
        return normalized;
    }
    let kept = utf16::prefix(&normalized, MAX_THREAD_TITLE_CHARS - 3);
    format!("{}...", kept.trim_end_matches(is_js_whitespace))
}

/// `.replace(/^(['"`])((?:(?!\1).)*)\1$/, "$2")`.
fn strip_matching_quotes(text: &str) -> &str {
    let Some(quote) = text
        .chars()
        .next()
        .filter(|c| matches!(c, '\'' | '"' | '`'))
    else {
        return text;
    };
    if text.len() < 2 || !text.ends_with(quote) {
        return text;
    }
    let inner = &text[1..text.len() - 1];
    // `.` stops at a line terminator.
    let plain = inner
        .chars()
        .all(|c| c != quote && !matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'));
    if plain { inner } else { text }
}

/// Latin letters NFKD leaves whole (ł, ø, ß) or splits with a spacing mark (Ŀ, ŉ).
const LATIN_FOLDS: &[(char, &str)] = &[
    ('Ŀ', "L"),
    ('ŀ', "l"),
    ('ŉ', "n"),
    ('Đ', "D"),
    ('đ', "d"),
    ('Ð', "D"),
    ('ð', "d"),
    ('ß', "ss"),
    ('ẞ', "SS"),
    ('Ł', "L"),
    ('ł', "l"),
    ('Ø', "O"),
    ('ø', "o"),
    ('Æ', "AE"),
    ('æ', "ae"),
    ('Œ', "OE"),
    ('œ', "oe"),
    ('Þ', "TH"),
    ('þ', "th"),
    ('Ħ', "H"),
    ('ħ', "h"),
    ('ı', "i"),
    ('ĸ', "q"),
    ('Ŋ', "N"),
    ('ŋ', "n"),
    ('Ŧ', "T"),
    ('ŧ', "t"),
];

/// `foldLatinDiacritics`: accented Latin letters folded to ASCII; other scripts pass through.
pub fn fold_latin_diacritics(text: &str) -> String {
    let folded: String = text
        .chars()
        .map(|letter| {
            LATIN_FOLDS
                .iter()
                .find(|(from, _)| *from == letter)
                .map_or_else(|| letter.to_string(), |(_, to)| (*to).to_owned())
        })
        .collect();
    DecomposingNormalizerBorrowed::new_nfkd()
        .normalize(&folded)
        .chars()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect()
}

/// `sanitizeBranchFragment`.
pub fn branch_fragment(raw: &str) -> String {
    #[expect(
        clippy::expect_used,
        reason = "both anchored alternatives repeat the same fixed class of punctuation and valid Unicode whitespace ranges"
    )]
    static EDGES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[./\t\n\x0B\x0C\r \u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}_-]+|[./\t\n\x0B\x0C\r \u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}_-]+$")
            .expect("a valid regex")
    });
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern repeats a negated class with ordered lowercase ASCII and digit ranges"
    )]
    static OTHER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[^a-z0-9/_-]+").expect("a valid regex"));
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern repeats a literal slash"
    )]
    static SLASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/+").expect("a valid regex"));
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern repeats a literal dash"
    )]
    static DASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-+").expect("a valid regex"));
    #[expect(
        clippy::expect_used,
        reason = "both anchored alternatives repeat the same fixed punctuation class with a final literal dash"
    )]
    static PUNCTUATION_EDGES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[./_-]+|[./_-]+$").expect("a valid regex"));

    let folded = fold_latin_diacritics(raw);
    let lower = js_trim(&folded)
        .to_lowercase()
        .replace(['\'', '"', '`'], "");
    let normalized = EDGES.replace_all(&lower, "");
    let fragment = OTHER.replace_all(&normalized, "-");
    let fragment = SLASHES.replace_all(&fragment, "/");
    let fragment = DASHES.replace_all(&fragment, "-");
    let fragment = PUNCTUATION_EDGES.replace_all(&fragment, "");
    // Only ASCII is left, so 64 bytes are 64 code units.
    let fragment = &fragment[..fragment.len().min(64)];
    let fragment = fragment.trim_end_matches(['.', '/', '_', '-']);
    if fragment.is_empty() {
        "update".to_owned()
    } else {
        fragment.to_owned()
    }
}

/// `formatGeneratedBranchName`: `naming` is the request's `BranchNamingOptions`.
pub fn generated_branch_name(raw: &str, naming: &Value) -> String {
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern repeats a negated class with ordered ASCII letter and digit ranges"
    )]
    static OTHER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[^a-zA-Z0-9_-]+").expect("a valid regex"));
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern repeats a literal dash"
    )]
    static DASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-+").expect("a valid regex"));
    let mode = naming["mode"].as_str();
    if mode == Some("custom") {
        return js_trim(raw).to_owned();
    }
    let branch = branch_fragment(raw);
    if mode != Some("static") {
        return branch;
    }
    let prefix = naming["prefix"]
        .as_str()
        .unwrap_or_default()
        .split('/')
        .map(|part| {
            let part = OTHER.replace_all(part, "-");
            DASHES.replace_all(&part, "-").trim_matches('-').to_owned()
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if prefix.is_empty() {
        branch
    } else {
        format!("{prefix}/{branch}")
    }
}

/// `sanitizeFeatureBranchName`.
pub fn feature_branch_name(raw: &str) -> String {
    let sanitized = branch_fragment(raw);
    if sanitized.contains('/') {
        sanitized
    } else {
        format!("feature/{sanitized}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_commit_subject_is_one_line_without_a_period_and_at_most_72_units() {
        assert_eq!(commit_subject("  Fix login.\n\nbody"), "Fix login");
        assert_eq!(commit_subject("..."), "Update project files");
        let long = format!("{} 👍🏽 tail", "a".repeat(68));
        assert_eq!(commit_subject(&long), "a".repeat(68));
    }

    #[test]
    fn a_thread_title_is_unwrapped_unquoted_and_cut() {
        assert_eq!(thread_title(r#"{"title":"\"Fix  login\""}"#), "Fix login");
        assert_eq!(thread_title("'it''s'"), "'it''s'");
        assert_eq!(thread_title("  \n"), "New thread");
        let long = "word ".repeat(30);
        let title = thread_title(&long);
        assert!(
            title.ends_with("...") && utf16::len(&title) <= 120,
            "{title}"
        );
    }

    #[test]
    fn a_branch_name_follows_the_naming_mode() {
        assert_eq!(branch_fragment("  Fix Łódź login!  "), "fix-lodz-login");
        assert_eq!(branch_fragment("./\u{feff}Fíx///x---y😺"), "fix/x-y");
        assert_eq!(branch_fragment("..."), "update");
        let naming = json!({ "mode": "static", "prefix": "Team--- A//x" });
        assert_eq!(
            generated_branch_name("Add search", &naming),
            "Team-A/x/add-search"
        );
        let naming = json!({ "mode": "custom" });
        assert_eq!(generated_branch_name(" Mine/Here ", &naming), "Mine/Here");
        assert_eq!(feature_branch_name("Add search"), "feature/add-search");
        assert_eq!(feature_branch_name("fix/login"), "fix/login");
    }
}
