//! The CLIs that generate text in Rust: Claude (`claude -p`) and Codex (`codex exec`), as
//! upstream's `ClaudeTextGeneration.ts` and `CodexTextGeneration.ts` run them. What depends on
//! the provider instance (its executable, environment, model, effort and settings) is in the
//! launch the provider registry prepared, where the driver and its model catalog live.

mod claude;
mod codex;
mod process;

use std::collections::HashSet;
use std::io;
use std::sync::Mutex;

use serde_json::{Map, Value};

use crate::utf16::js_trim;
use crate::{Operation, TextGenerationError};

pub(crate) use process::{Failure, Finished, Spec};

/// One request to a CLI: `TextGenerationOperations.Request` without investigation.
pub(crate) struct Request<'a> {
    pub operation: Operation,
    pub cwd: &'a str,
    pub prompt: &'a str,
    pub json_schema: &'a str,
    pub attachments: &'a [Value],
    pub instance_id: &'a str,
}

/// What the runners share: where attachments are stored, and the Claude models that took
/// images and failed until sent text alone.
pub(crate) struct Runners {
    pub attachments_dir: String,
    pub text_only: Mutex<HashSet<String>>,
}

impl Runners {
    /// Runs `request` with the prepared launch: the structured output the CLI returned, not
    /// yet decoded.
    pub(crate) async fn run(
        &self,
        driver: &str,
        launch: &Value,
        request: &Request<'_>,
    ) -> Result<Value, TextGenerationError> {
        match driver {
            "claudeAgent" => claude::run(self, launch, request).await,
            "codex" => codex::run(self, launch, request).await,
            other => Err(request
                .operation
                .error(format!("tern cannot run {other} text generation."))),
        }
    }
}

/// A launch's environment.
pub(crate) fn environment(launch: &Value) -> Map<String, Value> {
    launch["env"].as_object().cloned().unwrap_or_default()
}

/// A launch's list of arguments.
pub(crate) fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// `normalizeCliError` for an error of the operating system: a missing executable or folder
/// reads as Node's `ENOENT` does.
pub(crate) fn cli_error(
    cli: &str,
    operation: Operation,
    error: &io::Error,
    fallback: &str,
) -> TextGenerationError {
    if error.kind() == io::ErrorKind::NotFound {
        let mut label = cli.to_owned();
        label[..1].make_ascii_uppercase();
        return operation.error(format!(
            "{label} CLI (`{cli}`) is required but not available on PATH."
        ));
    }
    operation.error(fallback)
}

/// The detail of a failed command: its error output, else its output.
pub(crate) fn failure_detail(finished: &Finished) -> String {
    let stderr = js_trim(&finished.stderr);
    if stderr.is_empty() {
        js_trim(&finished.stdout).to_owned()
    } else {
        stderr.to_owned()
    }
}
