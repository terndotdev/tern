//! The service tern's callers use. The bridge routes each request as upstream's
//! `TextGeneration` does (the text generators, the fallback when the chosen provider cannot
//! run, the installation gate) and answers it for every provider but Claude and Codex, whose
//! launch it prepares for Rust to run instead.
//!
//! - **Rust's callers** ([`TextGeneration::generate`]) ask the bridge `textGeneration.prepare
//!   {operation, input}`, which answers `{exit: "success", value}`, `{exit: "failure", error}`
//!   or `{exit: "prepared", prepared}`, and run a prepared one here.
//! - **The bridge's callers** (the Git actions and the branch rename it still runs) prepare in
//!   the bridge and ask Rust `textGeneration.run {operation, input, prepared}`
//!   ([`TextGeneration::run_prepared`]).
//!
//! A prepared request is `{driver, modelSelection, linkedContext?, launch}`: the driver that
//! runs it (`claudeAgent` or `codex`), the selection routing chose, a title's linked pull
//! request or issue, and the instance's launch.

use std::collections::HashSet;
use std::sync::Mutex;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::run::{Request, Runners};
use crate::{Operation, TextGenerationError};

/// What the bridge answers for text generation.
pub trait Bridge: Send + Sync {
    /// `textGeneration.prepare {operation, input}`, or why the bridge gave no answer.
    fn prepare(&self, params: Value) -> BoxFuture<'_, Result<Value, String>>;
}

/// Why a generation gave no result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The operation failed, as upstream's `TextGenerationError` says.
    Generation(TextGenerationError),
    /// The bridge gave no answer tern can read.
    Other(String),
}

/// Text generation, shared by every caller so what it learns about models holds for all.
pub struct TextGeneration {
    runners: Runners,
}

impl TextGeneration {
    /// Text generation that reads image attachments from `attachments_dir`.
    pub fn new(attachments_dir: impl Into<String>) -> Self {
        Self {
            runners: Runners {
                attachments_dir: attachments_dir.into(),
                text_only: Mutex::new(HashSet::new()),
            },
        }
    }

    /// Runs `operation` for `input`, its upstream input type as JSON with `modelSelection` and
    /// `projectId`: in Rust for Claude and Codex, in the bridge for the rest.
    pub async fn generate(
        &self,
        bridge: &dyn Bridge,
        operation: Operation,
        input: Value,
    ) -> Result<Value, Error> {
        let params = json!({ "operation": operation.name(), "input": input });
        let answer = bridge.prepare(params).await.map_err(Error::Other)?;
        match answer["exit"].as_str() {
            Some("success") => Ok(answer["value"].clone()),
            Some("failure") => Err(TextGenerationError::decode(&answer["error"]).map_or_else(
                || Error::Other(answer["error"].to_string()),
                Error::Generation,
            )),
            Some("prepared") => self
                .run_prepared(operation, &input, &answer["prepared"])
                .await
                .map_err(Error::Generation),
            _ => Err(Error::Other(format!(
                "an answer tern cannot read: {answer}"
            ))),
        }
    }

    /// Runs `operation` for `input` with the launch the bridge prepared: the prompt, the CLI,
    /// and its answer decoded and cleaned.
    pub async fn run_prepared(
        &self,
        operation: Operation,
        input: &Value,
        prepared: &Value,
    ) -> Result<Value, TextGenerationError> {
        let mut input = input.clone();
        if let Some(context) = prepared.get("linkedContext").filter(|c| c.is_string()) {
            input["linkedContext"] = context.clone();
        }
        let driver = prepared["driver"].as_str().unwrap_or_default();
        let prompt = operation.prompt(&input);
        let request = Request {
            operation,
            cwd: input["cwd"].as_str().unwrap_or_default(),
            prompt: &prompt.text,
            json_schema: prompt.output.json_schema(),
            attachments: operation.attachments(&input),
            instance_id: prepared["modelSelection"]["instanceId"]
                .as_str()
                .unwrap_or_default(),
        };
        let raw = self
            .runners
            .run(driver, &prepared["launch"], &request)
            .await?;
        let label = if driver == "codex" { "Codex" } else { "Claude" };
        let decoded = prompt.output.decode(&raw).ok_or_else(|| {
            operation.error(format!("{label} returned invalid structured output."))
        })?;
        operation.finish(&input, &decoded)
    }
}

/// `textGeneration.run`'s answer: `{exit: "success", value}` or `{exit: "failure", error}`.
pub fn run_answer(result: Result<Value, TextGenerationError>) -> Value {
    match result {
        Ok(value) => json!({ "exit": "success", "value": value }),
        Err(error) => json!({ "exit": "failure", "error": error.encode() }),
    }
}
