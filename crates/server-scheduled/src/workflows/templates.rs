//! The workflows tern comes with, each in a module of its own.
//!
//! A run keeps the version of the template it started with and builds its plan again whenever it
//! goes on, so the plan of a version that shipped never changes: a change to its steps, to what
//! they read or to where they lead is a new version, beside the one its runs still follow.

pub mod compare_implementations;
pub mod implement_review;
pub mod second_opinion;

use serde_json::Value;

use super::engine::Template;

/// Every version of every template, in the order clients list them.
pub fn builtin() -> Vec<Template> {
    vec![
        second_opinion::template(),
        implement_review::template(),
        compare_implementations::template(),
    ]
}

/// Which of `words`, given in lower case, an agent's answer ends with after `label`. `None` when
/// its last line says something else, or its provider ended it early.
fn conclusion(output: &Value, label: &str, words: &[&'static str]) -> Option<&'static str> {
    if output["notice"].is_string() {
        return None;
    }
    let mut lines = output["answer"].as_str()?.lines().rev();
    let (said, word) = lines
        .find(|line| !line.trim().is_empty())?
        .split_once(':')?;
    // An agent may set the line in bold or as code.
    let plain = |text: &str| {
        text.trim_matches(|at: char| !at.is_alphanumeric())
            .to_lowercase()
    };
    if plain(said) != label.to_lowercase() {
        return None;
    }
    words.iter().find(|known| plain(word) == **known).copied()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_a_last_line_that_says_so_concludes_an_answer() {
        let verdict = |answer: &str| {
            conclusion(
                &json!({ "answer": answer }),
                "Review",
                &["clean", "findings"],
            )
        };
        for clean in [
            "Fine.\n\nReview: clean",
            "Fine.\n**Review: clean**\n\n",
            "review: `Clean`.",
        ] {
            assert_eq!(verdict(clean), Some("clean"), "{clean}");
        }
        assert_eq!(verdict("1. A lock.\nReview: findings"), Some("findings"));
        for unclear in [
            "",
            "Fine.",
            "Review: clean\n\nBut look at the lock again.",
            "Review: clean or findings",
            "Verification: passed",
            "The review: clean",
        ] {
            assert_eq!(verdict(unclear), None, "{unclear}");
        }
        let cut = json!({ "answer": "Review: clean", "notice": "It reached its output limit" });
        assert_eq!(conclusion(&cut, "Review", &["clean"]), None);
    }
}
