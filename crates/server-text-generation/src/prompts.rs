//! Upstream's prompts (`textGenerationPrompts.ts`) and the output each asks for. Upstream's
//! text names its app ("this T3 Code thread"); tern's says tern, as the packed bridge does.

mod git;
mod title;

pub use git::{branch_name, commit_message, pr_content};
pub use title::{limit_title_message, thread_title};

use serde_json::Value;

use crate::utf16::{self, js_trim};

/// What a prompt asks the model to return, as upstream's output schemas say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    CommitMessage { with_branch: bool },
    PrContent,
    BranchName,
    ThreadTitle,
}

impl Output {
    /// The JSON schema the CLI is given, as `toJsonSchemaObject` writes it.
    pub fn json_schema(self) -> &'static str {
        match self {
            Self::CommitMessage { with_branch: false } => {
                r#"{"type":"object","properties":{"subject":{"type":"string"},"body":{"type":"string"}},"required":["subject","body"],"additionalProperties":false}"#
            }
            Self::CommitMessage { with_branch: true } => {
                r#"{"type":"object","properties":{"subject":{"type":"string"},"body":{"type":"string"},"branch":{"type":"string"}},"required":["subject","body","branch"],"additionalProperties":false}"#
            }
            Self::PrContent => {
                r#"{"type":"object","properties":{"title":{"type":"string"},"body":{"type":"string"}},"required":["title","body"],"additionalProperties":false}"#
            }
            Self::BranchName => {
                r#"{"type":"object","properties":{"branch":{"type":"string"}},"required":["branch"],"additionalProperties":false}"#
            }
            Self::ThreadTitle => {
                r#"{"type":"object","properties":{"title":{"type":"string"},"needsRefinement":{"type":"boolean"}},"required":["title","needsRefinement"],"additionalProperties":false}"#
            }
        }
    }

    /// The output decoded as upstream's schema decodes it: the named string fields, extra keys
    /// ignored, and a title's `needsRefinement` false when it is missing.
    pub fn decode(self, value: &Value) -> Option<Value> {
        let strings: &[&str] = match self {
            Self::CommitMessage { with_branch: false } => &["subject", "body"],
            Self::CommitMessage { with_branch: true } => &["subject", "body", "branch"],
            Self::PrContent => &["title", "body"],
            Self::BranchName => &["branch"],
            Self::ThreadTitle => &["title"],
        };
        let mut decoded = serde_json::Map::new();
        for key in strings {
            decoded.insert(
                (*key).to_owned(),
                Value::String(value.get(key)?.as_str()?.to_owned()),
            );
        }
        if self == Self::ThreadTitle {
            let needs = match value.get("needsRefinement") {
                None => false,
                Some(flag) => flag.as_bool()?,
            };
            decoded.insert("needsRefinement".to_owned(), Value::Bool(needs));
        }
        Some(Value::Object(decoded))
    }
}

/// A prompt and the output it asks for.
#[derive(Debug)]
pub struct Prompt {
    pub text: String,
    pub output: Output,
}

/// `limitSection`.
pub(crate) fn limit_section(value: &str, max: usize) -> String {
    if utf16::len(value) <= max {
        return value.to_owned();
    }
    format!("{}\n\n[truncated]", utf16::prefix(value, max))
}

/// `policyInstruction`: an instruction under its heading, when there is one.
fn policy_instruction(instruction: Option<&str>, heading: &str) -> Vec<String> {
    match instruction.map(js_trim).filter(|text| !text.is_empty()) {
        Some(text) => vec![
            String::new(),
            heading.to_owned(),
            limit_section(text, 20_000),
        ],
        None => Vec::new(),
    }
}

/// `- <name> (<mimeType>, <sizeBytes> bytes)` for each attachment.
fn attachment_lines(attachments: &[Value]) -> Vec<String> {
    attachments
        .iter()
        .map(|attachment| {
            format!(
                "- {} ({}, {} bytes)",
                js_text(&attachment["name"]),
                js_text(&attachment["mimeType"]),
                js_text(&attachment["sizeBytes"]),
            )
        })
        .collect()
}

/// A value as a template literal writes it.
fn js_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_owned(),
        other => other.to_string(),
    }
}

/// An optional string field of a request.
pub(crate) fn text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

/// A request's attachments.
pub(crate) fn attachments(input: &Value) -> &[Value] {
    input["attachments"].as_array().map_or(&[], Vec::as_slice)
}

/// `JSON.stringify` of a string.
fn quoted(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn outputs_decode_as_upstream_schemas_do() {
        let title = Output::ThreadTitle.decode(&json!({ "title": "A", "extra": 1 }));
        assert_eq!(
            title,
            Some(json!({ "title": "A", "needsRefinement": false }))
        );
        assert_eq!(Output::ThreadTitle.decode(&json!({ "title": 3 })), None);
        assert_eq!(
            Output::ThreadTitle.decode(&json!({ "title": "A", "needsRefinement": "yes" })),
            None
        );
        let commit = Output::CommitMessage { with_branch: true };
        assert_eq!(commit.decode(&json!({ "subject": "s", "body": "" })), None);
    }

    #[test]
    fn a_long_section_is_cut_and_marked() {
        assert_eq!(limit_section("abcdef", 3), "abc\n\n[truncated]");
        assert_eq!(limit_section("abc", 3), "abc");
    }
}
