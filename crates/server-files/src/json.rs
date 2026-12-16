//! JSON as upstream reads settings and workspace files.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// Parses JSON with comments and trailing commas, as upstream's `fromLenientJson` does.
pub fn parse_lenient(text: &str) -> Option<Value> {
    static COMMENTS: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r#"("(?:[^"\\]|\\.)*")|//[^\r\n]*|/\*[\s\S]*?\*/"#));
    static TRAILING_COMMAS: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r#"("(?:[^"\\]|\\.)*")|,(\s*[}\]])"#));
    let stripped = COMMENTS
        .as_ref()
        .ok()?
        .replace_all(text, |captures: &regex::Captures<'_>| {
            captures
                .get(1)
                .map_or_else(|| " ".to_owned(), |string| string.as_str().to_owned())
        });
    let stripped =
        TRAILING_COMMAS
            .as_ref()
            .ok()?
            .replace_all(&stripped, |captures: &regex::Captures<'_>| {
                match (captures.get(1), captures.get(2)) {
                    (Some(string), _) => string.as_str().to_owned(),
                    (None, Some(bracket)) => bracket.as_str().to_owned(),
                    (None, None) => String::new(),
                }
            });
    serde_json::from_str(&stripped).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn comments_and_trailing_commas_are_dropped_outside_strings() {
        let parsed = parse_lenient(
            r#"{ // a comment
                "folders": [ { "path": "a//b", }, ], /* block */ }"#,
        );
        assert_eq!(parsed, Some(json!({ "folders": [{ "path": "a//b" }] })));
    }
}
