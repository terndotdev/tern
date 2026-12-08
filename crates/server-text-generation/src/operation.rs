//! The operations tern generates text for, as upstream's `fromRunner` builds each request and
//! reads its answer (`textGenerationOperations.ts`).

use serde_json::{Map, Value, json};

use crate::prompts::{self, Prompt};
use crate::sanitize;
use crate::utf16::js_trim;

/// One of upstream's `TextGeneration` operations that tern runs in Rust.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    CommitMessage,
    PrContent,
    BranchName,
    ThreadTitle,
}

/// `TextGenerationError`: why an operation failed, in words a person reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextGenerationError {
    pub operation: String,
    pub detail: String,
}

impl TextGenerationError {
    /// The error as upstream's schema encodes it.
    pub fn encode(&self) -> Value {
        json!({
            "_tag": "TextGenerationError",
            "operation": self.operation,
            "detail": self.detail,
        })
    }

    /// An error as upstream's schema encodes it, or `None` for anything else.
    pub fn decode(value: &Value) -> Option<Self> {
        (value["_tag"] == "TextGenerationError").then(|| Self {
            operation: value["operation"].as_str().unwrap_or_default().to_owned(),
            detail: value["detail"].as_str().unwrap_or_default().to_owned(),
        })
    }
}

impl Operation {
    /// Upstream's name for the operation.
    pub fn name(self) -> &'static str {
        match self {
            Self::CommitMessage => "generateCommitMessage",
            Self::PrContent => "generatePrContent",
            Self::BranchName => "generateBranchName",
            Self::ThreadTitle => "generateThreadTitle",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::CommitMessage,
            Self::PrContent,
            Self::BranchName,
            Self::ThreadTitle,
        ]
        .into_iter()
        .find(|operation| operation.name() == name)
    }

    /// The operation's `TextGenerationError` with `detail`.
    pub fn error(self, detail: impl Into<String>) -> TextGenerationError {
        TextGenerationError {
            operation: self.name().to_owned(),
            detail: detail.into(),
        }
    }

    /// The prompt for `input`, the operation's upstream input type as JSON.
    pub fn prompt(self, input: &Value) -> Prompt {
        match self {
            Self::CommitMessage => prompts::commit_message(input),
            Self::PrContent => prompts::pr_content(input),
            Self::BranchName => prompts::branch_name(input),
            Self::ThreadTitle => prompts::thread_title(input),
        }
    }

    /// The attachments the CLI is shown: a title's and a branch name's.
    pub fn attachments(self, input: &Value) -> &[Value] {
        match self {
            Self::BranchName | Self::ThreadTitle => prompts::attachments(input),
            Self::CommitMessage | Self::PrContent => &[],
        }
    }

    /// The result upstream answers for the decoded `output`.
    pub fn finish(self, input: &Value, output: &Value) -> Result<Value, TextGenerationError> {
        let text = |key: &str| output[key].as_str().unwrap_or_default();
        let mut result = Map::new();
        match self {
            Self::CommitMessage => {
                result.insert(
                    "subject".into(),
                    json!(sanitize::commit_subject(text("subject"))),
                );
                result.insert("body".into(), json!(js_trim(text("body"))));
                if let Some(branch) = output["branch"].as_str() {
                    result.insert(
                        "branch".into(),
                        json!(sanitize::feature_branch_name(branch)),
                    );
                }
            }
            Self::PrContent => {
                result.insert("title".into(), json!(sanitize::pr_title(text("title"))));
                result.insert("body".into(), json!(js_trim(text("body"))));
            }
            Self::BranchName => {
                let branch = sanitize::generated_branch_name(text("branch"), &input["naming"]);
                result.insert("branch".into(), json!(branch));
            }
            Self::ThreadTitle => {
                let title = sanitize::thread_title(text("title"));
                // Some models echo the output schema's key instead of a title.
                if title.to_lowercase() == "title" {
                    return Err(self.error(r#"The model returned the placeholder title "title"."#));
                }
                result.insert("title".into(), json!(title));
                if output["needsRefinement"] == true {
                    result.insert("needsRefinement".into(), json!(true));
                }
            }
        }
        Ok(Value::Object(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_cleaned_as_upstream_cleans_them() {
        let commit = Operation::CommitMessage
            .finish(
                &json!({}),
                &json!({ "subject": "Add x.", "body": " b ", "branch": "Add X" }),
            )
            .unwrap();
        assert_eq!(
            commit,
            json!({ "subject": "Add x", "body": "b", "branch": "feature/add-x" })
        );
        let branch = Operation::BranchName
            .finish(
                &json!({ "naming": { "mode": "static", "prefix": "tern" } }),
                &json!({ "branch": "Fix Login" }),
            )
            .unwrap();
        assert_eq!(branch, json!({ "branch": "tern/fix-login" }));
        let title = Operation::ThreadTitle
            .finish(
                &json!({}),
                &json!({ "title": "\"Fix login\"", "needsRefinement": false }),
            )
            .unwrap();
        assert_eq!(title, json!({ "title": "Fix login" }));
        let placeholder = Operation::ThreadTitle.finish(&json!({}), &json!({ "title": "Title" }));
        assert!(placeholder.is_err());
    }

    #[test]
    fn errors_travel_in_upstreams_encoding() {
        let error = Operation::BranchName.error("Codex CLI request timed out.");
        assert_eq!(TextGenerationError::decode(&error.encode()), Some(error));
        assert_eq!(
            TextGenerationError::decode(&json!({ "_tag": "Other" })),
            None
        );
    }
}
