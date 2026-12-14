//! A thread's title, the generation half of `ThreadTitleRegenerationService.execute`: what the
//! title is generated from, the project's title settings, the retries of an initial title and
//! the outcome. The caller reads the thread and commits the outcome.
//!
//! The request is what the caller read: `{kind, projectId, projectTitle, workspaceRoot,
//! worktreePath, threadTitle, messages, forkSource?}`, where `kind` is `{type: "initial",
//! messageId}` or `{type: "regenerate"}` and a fork's `forkSource` is `{title, messages}`.

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::Operation;
use crate::context::{format_thread_title_context, is_attachment_only_bootstrap_prompt};
use crate::service::{Error, TextGeneration};
use crate::utf16::{self, js_trim};

const MAX_FAILURE_MESSAGE_LENGTH: usize = 300;
const FAILED: &str = "Title generation failed.";

/// How a title generation ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TitleOutcome {
    Renamed(String),
    Unchanged,
    Failed(String),
}

impl TextGeneration {
    /// Generates the title `request` asks for with the settings as they are, retrying an
    /// initial title twice, two and four seconds apart, unless the provider refused it.
    pub async fn thread_title(&self, settings: &Value, request: &Value) -> TitleOutcome {
        let retries = if request["kind"]["type"] == "initial" {
            2
        } else {
            0
        };
        let mut attempt = 0;
        loop {
            match self.title_once(settings, request).await {
                Ok(outcome) => return outcome,
                Err(error) if attempt < retries && retryable(&error) => {
                    tokio::time::sleep(Duration::from_secs(2 << attempt)).await;
                    attempt += 1;
                }
                Err(error) => {
                    tracing::warn!(?error, "Thread title generation failed");
                    return TitleOutcome::Failed(failure_message(&error));
                }
            }
        }
    }

    async fn title_once(&self, settings: &Value, request: &Value) -> Result<TitleOutcome, Error> {
        let regenerate = request["kind"]["type"] != "initial";
        let messages = request["messages"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let (message, attachments) = if regenerate {
            let current: Vec<Value> = messages
                .iter()
                .filter(|message| message["streaming"] != true)
                .cloned()
                .collect();
            let context = format_thread_title_context(&current);
            (context.message, context.attachments)
        } else {
            let id = &request["kind"]["messageId"];
            match messages
                .iter()
                .find(|message| &message["id"] == id && message["streaming"] != true)
            {
                None => (String::new(), Vec::new()),
                Some(message) => {
                    let text = message["text"].as_str().unwrap_or_default();
                    let text = if is_attachment_only_bootstrap_prompt(text) {
                        ""
                    } else {
                        text
                    };
                    let attachments = message["attachments"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    (text.to_owned(), attachments)
                }
            }
        };
        // A fork's subject lives in the history it inherited.
        let inherited = request.get("forkSource").and_then(|source| {
            let history = format_thread_title_context(source["messages"].as_array()?).message;
            (!history.is_empty()).then(|| json!({ "title": source["title"], "history": history }))
        });
        if message.is_empty() && attachments.is_empty() && inherited.is_none() {
            return Ok(TitleOutcome::Failed(
                "This thread has no messages to title yet.".to_owned(),
            ));
        }
        let project_id = request["projectId"].as_str().unwrap_or_default();
        let (instructions, selection) = title_settings(settings, project_id);
        if !selection.is_object() {
            return Err(Error::Other(
                "no text generation model is chosen".to_owned(),
            ));
        }
        // Storage cleanup removes worktrees but keeps the path; CLIs cannot spawn in a missing cwd.
        let worktree = request["worktreePath"].as_str();
        let worktree_exists = match worktree {
            Some(path) => tokio::fs::try_exists(path).await.unwrap_or(false),
            None => false,
        };
        let cwd = match worktree {
            Some(path) if worktree_exists => path,
            _ => request["workspaceRoot"].as_str().unwrap_or_default(),
        };
        let mut input = Map::new();
        input.insert("cwd".into(), json!(cwd));
        input.insert("message".into(), json!(message));
        input.insert("projectTitle".into(), request["projectTitle"].clone());
        input.insert("attachments".into(), json!(attachments));
        if regenerate {
            input.insert("previousTitle".into(), request["threadTitle"].clone());
        }
        if let Some(inherited) = inherited {
            input.insert("forkSource".into(), inherited);
        }
        input.insert("instructions".into(), instructions);
        input.insert("modelSelection".into(), selection);
        input.insert("projectId".into(), json!(project_id));
        let result = self
            .generate(Operation::ThreadTitle, Value::Object(input))
            .await?;
        let title = result["title"].as_str().unwrap_or_default();
        let current = request["threadTitle"].as_str().unwrap_or_default();
        Ok(
            if js_trim(title) == "New thread" || (regenerate && js_trim(title) == js_trim(current))
            {
                TitleOutcome::Unchanged
            } else {
                TitleOutcome::Renamed(title.to_owned())
            },
        )
    }
}

/// `threadTitleInstructions` and `textGenerationModelSelection` for the project, as
/// `resolveProjectSettings` resolves them: a project's selection counts only while what it
/// names is on.
fn title_settings(settings: &Value, project_id: &str) -> (Value, Value) {
    let overrides = &settings["projectSettingsOverrides"][project_id];
    let instructions = overrides
        .get("threadTitleInstructions")
        .unwrap_or(&settings["threadTitleInstructions"])
        .clone();
    let selection = match overrides.get("textGenerationModelSelection") {
        Some(Value::Null) => Value::Null,
        Some(selection)
            if tern_server_store::settings::text_generation_selection_enabled(
                settings,
                Some(project_id),
                selection["instanceId"].as_str().unwrap_or_default(),
            ) =>
        {
            selection.clone()
        }
        _ => settings["textGenerationModelSelection"].clone(),
    };
    (instructions, selection)
}

/// An auth, permission or quota refusal fails the same way on every attempt.
fn retryable(error: &Error) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed pattern uses a valid case flag and word boundaries around finite alternatives of literals and character classes"
    )]
    static PROVIDER_REFUSAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:40[13]|forbidden|unauthori[sz]ed|quota|usage limit)\b")
            .expect("a valid regex")
    });
    !matches!(error, Error::Generation(error) if PROVIDER_REFUSAL.is_match(&error.detail))
}

/// The last line of a generation error's detail, at most 300 code units; another error's
/// detail is not a person's to read.
fn failure_message(error: &Error) -> String {
    let Error::Generation(error) = error else {
        return FAILED.to_owned();
    };
    let Some(detail) = error
        .detail
        .split('\n')
        .map(js_trim)
        .rfind(|line| !line.is_empty())
    else {
        return FAILED.to_owned();
    };
    if utf16::len(detail) <= MAX_FAILURE_MESSAGE_LENGTH {
        return detail.to_owned();
    }
    format!("{}…", utf16::prefix(detail, MAX_FAILURE_MESSAGE_LENGTH - 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TextGenerationError;

    fn generation(detail: &str) -> Error {
        Error::Generation(TextGenerationError {
            operation: "generateThreadTitle".to_owned(),
            detail: detail.to_owned(),
        })
    }

    #[test]
    fn a_refusal_is_not_retried() {
        assert!(!retryable(&generation(
            "Claude CLI command failed: 401 Unauthorized"
        )));
        assert!(!retryable(&generation("You reached your usage limit")));
        assert!(retryable(&generation("Claude CLI request timed out.")));
        assert!(retryable(&Error::Other("closed".to_owned())));
    }

    #[test]
    fn a_failure_says_its_last_line() {
        assert_eq!(
            failure_message(&generation("first\n  last line  \n\n")),
            "last line"
        );
        assert_eq!(failure_message(&generation(" ")), FAILED);
        assert_eq!(failure_message(&Error::Other("closed".to_owned())), FAILED);
        let long = failure_message(&generation(&"x".repeat(400)));
        assert_eq!(long, format!("{}…", "x".repeat(299)));
    }

    #[test]
    fn a_projects_title_settings_win_while_what_they_name_is_on() {
        let settings = json!({
            "threadTitleInstructions": "",
            "textGenerationModelSelection": { "instanceId": "codex", "model": "gpt-5" },
            "providerInstances": { "off": { "driver": "claudeAgent", "enabled": false, "config": {} } },
            "projectSettingsOverrides": {
                "p1": {
                    "threadTitleInstructions": "Short",
                    "textGenerationModelSelection": { "instanceId": "off", "model": "m" },
                },
                "p2": { "textGenerationModelSelection": { "instanceId": "claudeAgent", "model": "m" } },
            },
        });
        let (instructions, selection) = title_settings(&settings, "p1");
        assert_eq!(
            (instructions, selection["instanceId"].clone()),
            (json!("Short"), json!("codex"))
        );
        let (instructions, selection) = title_settings(&settings, "p2");
        assert_eq!(
            (instructions, selection["instanceId"].clone()),
            (json!(""), json!("claudeAgent"))
        );
    }
}
