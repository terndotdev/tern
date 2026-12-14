//! `runClaudeJson` (`ClaudeTextGeneration.ts`): `claude -p` with the output's JSON schema, the
//! prompt on standard input (as a stream-json user message when images go with it), and the
//! structured output read from the result.
//!
//! The launch carries `binary`, `env`, `titleDirectory`, `model` (the id Claude Code takes),
//! `effort`, `settings` (the `--settings` JSON) and `strictMcpConfig`.

use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine;
use regex::Regex;
use serde_json::{Value, json};

use super::{Failure, Finished, Request, Runners, Spec, cli_error, environment, failure_detail};
use crate::utf16::js_trim;
use crate::{Operation, TextGenerationError};

const TIMEOUT: Duration = Duration::from_secs(180);
const NO_SESSION_PERSISTENCE: &str = "--no-session-persistence";
// Claude Code before 2.0.63 exits with this on stderr; those runs retry without the flag.
const NO_SESSION_PERSISTENCE_REJECTED: &str = "error: unknown option '--no-session-persistence'";
// Only a rejection of images as such marks a model text-only, not a size or count limit.
#[expect(
    clippy::expect_used,
    reason = "the fixed pattern uses a valid case flag, alternation and repetition of a class excluding newline"
)]
static IMAGES_UNSUPPORTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)image[^\n]*(?:not support|unsupported)|(?:not support|unsupported)[^\n]*image")
        .expect("a valid regex")
});

pub(super) async fn run(
    runners: &Runners,
    launch: &Value,
    request: &Request<'_>,
) -> Result<Value, TextGenerationError> {
    let operation = request.operation;
    // One fixed folder: Claude Code keeps a ~/.claude/projects entry for every cwd it runs in.
    let folder = if operation == Operation::ThreadTitle {
        let folder = launch["titleDirectory"].as_str().unwrap_or_default();
        tokio::fs::create_dir_all(folder).await.map_err(|error| {
            cli_error(
                "claude",
                operation,
                &error,
                "Failed to create title directory",
            )
        })?;
        folder
    } else {
        request.cwd
    };
    let model = launch["model"].as_str().unwrap_or_default();
    let text_only_key = format!("{}\u{0}{model}", request.instance_id);
    let text_only = runners
        .text_only
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&text_only_key);
    let images = if text_only {
        Vec::new()
    } else {
        image_blocks(&runners.attachments_dir, request.attachments).await
    };
    // `claude -p` accepts images only as content blocks of a stream-json user message.
    let image_stdin = (!images.is_empty()).then(|| {
        let mut content = vec![json!({ "type": "text", "text": request.prompt })];
        content.extend(images);
        let message = json!({
            "type": "user",
            "message": { "role": "user", "content": content },
        });
        format!("{message}\n")
    });
    let command = Command {
        launch,
        request,
        folder: Path::new(folder),
        image_stdin: image_stdin.as_deref(),
    };
    let attempts = async {
        let first = command.attempt(true).await?;
        if first.code == 0 || image_stdin.is_none() {
            return Ok(first);
        }
        // Text-only models (custom models behind Anthropic-compatible endpoints) reject image
        // blocks.
        let second = command.attempt(false).await?;
        let refused = format!("{}\n{}", first.stdout, first.stderr);
        if second.code == 0 && IMAGES_UNSUPPORTED.is_match(&refused) {
            runners
                .text_only
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(text_only_key.clone());
        }
        Ok(second)
    };
    let finished = tokio::time::timeout(TIMEOUT, attempts)
        .await
        .map_err(|_| operation.error("Claude CLI request timed out."))??;
    if finished.code != 0 {
        let detail =
            error_result(js_trim(&finished.stdout)).unwrap_or_else(|| failure_detail(&finished));
        return Err(operation.error(if detail.is_empty() {
            format!("Claude CLI command failed with code {}.", finished.code)
        } else {
            format!("Claude CLI command failed: {detail}")
        }));
    }
    structured_output(&finished.stdout)
        .ok_or_else(|| operation.error("Claude CLI returned unexpected output format."))
}

struct Command<'a> {
    launch: &'a Value,
    request: &'a Request<'a>,
    folder: &'a Path,
    image_stdin: Option<&'a str>,
}

impl Command<'_> {
    /// `runClaudeAttempt`: without session persistence, then with it when Claude Code is too
    /// old to know the flag.
    async fn attempt(&self, with_images: bool) -> Result<Finished, TextGenerationError> {
        let finished = self.run(true, with_images).await?;
        if finished.code == 0 || !finished.stderr.contains(NO_SESSION_PERSISTENCE_REJECTED) {
            return Ok(finished);
        }
        self.run(false, with_images).await
    }

    /// `runClaudeCommand`.
    async fn run(
        &self,
        no_session_persistence: bool,
        with_images: bool,
    ) -> Result<Finished, TextGenerationError> {
        let operation = self.request.operation;
        let stream = with_images && self.image_stdin.is_some();
        let launch = self.launch;
        let mut args: Vec<String> = vec!["-p".into()];
        if stream {
            args.extend(
                [
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--verbose",
                ]
                .map(String::from),
            );
        } else {
            args.extend(["--output-format", "json"].map(String::from));
        }
        args.extend([
            "--json-schema".into(),
            self.request.json_schema.to_owned(),
            "--model".into(),
            launch["model"].as_str().unwrap_or_default().to_owned(),
        ]);
        if let Some(effort) = launch["effort"]
            .as_str()
            .filter(|effort| !effort.is_empty())
        {
            args.extend(["--effort".into(), effort.to_owned()]);
        }
        args.extend([
            "--settings".into(),
            launch["settings"].as_str().unwrap_or("{}").to_owned(),
            "--tools".into(),
            String::new(),
            "--disable-slash-commands".into(),
        ]);
        if no_session_persistence {
            args.push(NO_SESSION_PERSISTENCE.into());
        }
        // managed-mcp.json already isolates servers and makes Claude reject this flag.
        if launch["strictMcpConfig"] != false {
            args.push("--strict-mcp-config".into());
        }
        args.extend(["--permission-mode", "dontAsk"].map(String::from));
        let stdin = if stream {
            self.image_stdin.unwrap_or_default()
        } else {
            self.request.prompt
        };
        let binary = launch["binary"]
            .as_str()
            .filter(|binary| !binary.is_empty())
            .unwrap_or("claude");
        let env = environment(launch);
        let finished = super::process::run(
            Spec {
                program: binary,
                args: &args,
                env: &env,
                cwd: self.folder,
                stdin: Some(stdin.as_bytes()),
            },
            TIMEOUT,
        )
        .await
        .map_err(|failure| match failure {
            Failure::Spawn(error) => cli_error(
                "claude",
                operation,
                &error,
                "Failed to spawn Claude CLI process",
            ),
            Failure::Io(error) => cli_error(
                "claude",
                operation,
                &error,
                "Failed to collect process output",
            ),
            Failure::TimedOut => operation.error("Claude CLI request timed out."),
        })?;
        // stream-json prints one message per line and ends with the result message.
        Ok(if stream {
            let last = js_trim(&finished.stdout)
                .rsplit('\n')
                .next()
                .unwrap_or_default();
            Finished {
                stdout: last.to_owned(),
                ..finished
            }
        } else {
            finished
        })
    }
}

/// `readImageBlocks`: each stored image as a base64 content block, its type read from its bytes.
async fn image_blocks(attachments_dir: &str, attachments: &[Value]) -> Vec<Value> {
    let mut blocks = Vec::new();
    for attachment in attachments.iter().filter(|a| a["type"] == "image") {
        let Some(path) = tern_server_assets::names::resolve(attachments_dir, attachment) else {
            continue;
        };
        let Ok(bytes) = tokio::fs::read(&path).await else {
            continue;
        };
        let media_type = image_mime_type(&bytes)
            .map(str::to_owned)
            .or_else(|| attachment["mimeType"].as_str().map(str::to_owned));
        blocks.push(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": media_type,
                "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
            },
        }));
    }
    blocks
}

/// `imageMimeTypeFromBytes`.
fn image_mime_type(bytes: &[u8]) -> Option<&'static str> {
    let at = |offset: usize, signature: &[u8]| {
        bytes.get(offset..offset + signature.len()) == Some(signature)
    };
    if at(0, &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if at(0, &[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if at(0, b"GIF87a") || at(0, b"GIF89a") {
        Some("image/gif")
    } else if at(0, b"RIFF") && at(8, b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// `claudeErrorResult`: Claude reports JSON errors on standard output; its error output may
/// hold only wrapper notices.
fn error_result(stdout: &str) -> Option<String> {
    let output: Value = serde_json::from_str(stdout).ok()?;
    let messages = match output {
        Value::Array(items) => items,
        other => vec![other],
    };
    messages
        .iter()
        .filter(|message| message["is_error"] == true)
        .filter(|message| {
            message.get("result").is_none_or(Value::is_string)
                && message.get("errors").is_none_or(|errors| {
                    errors
                        .as_array()
                        .is_some_and(|errors| errors.iter().all(Value::is_string))
                })
        })
        .map(|message| {
            let text = match (message["result"].as_str(), message["errors"].as_array()) {
                (Some(result), _) => result.to_owned(),
                // error_during_execution mixes CLI telemetry into the list.
                (None, Some(errors)) => errors
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|error| !error.starts_with("[ede_diagnostic]"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                (None, None) => String::new(),
            };
            js_trim(&text).to_owned()
        })
        .rfind(|result| !result.is_empty())
}

/// The structured output of Claude's answer: the envelope's, or the last result message's in a
/// list. `None` when the answer is neither.
fn structured_output(stdout: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(stdout).ok()? {
        Value::Object(envelope) => envelope.get("structured_output").cloned(),
        Value::Array(messages) => {
            if !messages.iter().all(|message| message["type"].is_string()) {
                return None;
            }
            Some(
                messages
                    .iter()
                    .rev()
                    .find(|message| message["type"] == "result")
                    .and_then(|message| message.get("structured_output").cloned())
                    .unwrap_or(Value::Null),
            )
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_rejection_must_be_on_the_same_line() {
        assert!(IMAGES_UNSUPPORTED.is_match("IMAGE input is unsupported"));
        assert!(IMAGES_UNSUPPORTED.is_match("Model does not support image input"));
        assert!(!IMAGES_UNSUPPORTED.is_match("Image exceeds the size limit"));
        assert!(!IMAGES_UNSUPPORTED.is_match("Unsupported model\nImage attached"));
    }

    #[test]
    fn the_answer_is_the_envelopes_or_the_last_results_output() {
        assert_eq!(
            structured_output(r#"{"type":"result","structured_output":{"title":"A"}}"#),
            Some(json!({ "title": "A" }))
        );
        assert_eq!(
            structured_output(
                r#"[{"type":"system"},{"type":"result","structured_output":1},{"type":"result","structured_output":2}]"#
            ),
            Some(json!(2))
        );
        assert_eq!(structured_output(r#"{"type":"result"}"#), None);
        assert_eq!(structured_output("not json"), None);
    }

    #[test]
    fn a_failure_reads_the_last_error_result() {
        let stdout = r#"[{"is_error":true,"result":"first"},{"is_error":true,"errors":["[ede_diagnostic] x","Quota reached"]}]"#;
        assert_eq!(error_result(stdout).as_deref(), Some("Quota reached"));
        assert_eq!(error_result(r#"{"is_error":false,"result":"ok"}"#), None);
    }
}
