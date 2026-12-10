//! The service tern's callers use. The bridge routes each request as upstream's
//! `TextGeneration` does (the text generators, the fallback when the chosen provider cannot
//! run, the installation gate) and answers it for every provider but Claude and Codex. It
//! prepares Claude's launch for Rust to run, and leaves Codex's to Rust's provider registry,
//! which alone holds managed Codex's ChatGPT sign-in ([`PrepareCodex`]).
//!
//! - **Rust's callers** ([`TextGeneration::generate`]) ask the bridge `textGeneration.prepare
//!   {operation, input}`, which answers `{exit: "success", value}`, `{exit: "failure", error}`,
//!   `{exit: "prepared", prepared}` with Claude's launch, or `{exit: "rust", modelSelection,
//!   linkedContext?}` for a Codex instance, and run a prepared one here.
//! - **The bridge's callers** (the Git actions and the branch rename it still runs) prepare in
//!   the bridge and ask Rust `textGeneration.run {operation, input, prepared}`
//!   ([`TextGeneration::run_prepared`]).
//!
//! A prepared request is `{driver, modelSelection, linkedContext?, launch}`: the driver that
//! runs it (`claudeAgent` or `codex`), the selection routing chose, a title's linked pull
//! request or issue, and the instance's launch. A Codex request comes without `launch`, which
//! the registry prepares here.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::run::{Request, Runners};
use crate::{Operation, TextGenerationError};

/// What the bridge answers for text generation.
pub trait Bridge: Send + Sync {
    /// `textGeneration.prepare {operation, input}`, or why the bridge gave no answer.
    fn prepare(&self, params: Value) -> BoxFuture<'_, Result<Value, String>>;
}

/// A Codex launch the provider registry prepared, and what its process holds while it runs (a
/// managed instance's token grant).
pub struct PreparedLaunch {
    /// `{driver, modelSelection, launch}`.
    pub prepared: Value,
    pub guard: Option<Box<dyn Send>>,
}

/// Prepares a Codex text generation for a model selection (`{instanceId, model, options?}`).
/// `Err` says what went wrong, in words for the person.
pub type PrepareCodex =
    Arc<dyn Fn(&Value) -> BoxFuture<'static, Result<PreparedLaunch, String>> + Send + Sync>;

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
    codex: OnceLock<PrepareCodex>,
}

impl TextGeneration {
    /// Text generation that reads image attachments from `attachments_dir`.
    pub fn new(attachments_dir: impl Into<String>) -> Self {
        Self {
            runners: Runners {
                attachments_dir: attachments_dir.into(),
                text_only: Mutex::new(HashSet::new()),
            },
            codex: OnceLock::new(),
        }
    }

    /// Prepares Codex's requests with `prepare` from now on.
    pub fn prepare_codex_with(&self, prepare: PrepareCodex) {
        let _ = self.codex.set(prepare);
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
            Some("rust") => {
                let mut prepared =
                    json!({ "driver": "codex", "modelSelection": answer["modelSelection"] });
                if answer["linkedContext"].is_string() {
                    prepared["linkedContext"] = answer["linkedContext"].clone();
                }
                self.run_prepared(operation, &input, &prepared)
                    .await
                    .map_err(Error::Generation)
            }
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
        // Held until the run ends: a managed Codex run reads its token through it.
        let (prepared, _guard) = self.complete(operation, prepared).await?;
        let prepared = &prepared;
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

impl TextGeneration {
    /// `prepared` with its launch: a Codex request the bridge routed is prepared by the
    /// provider registry here.
    async fn complete(
        &self,
        operation: Operation,
        prepared: &Value,
    ) -> Result<(Value, Option<Box<dyn Send>>), TextGenerationError> {
        if prepared["driver"] != "codex" || !prepared["launch"].is_null() {
            return Ok((prepared.clone(), None));
        }
        let Some(prepare) = self.codex.get() else {
            return Err(operation.error("Codex text generation is not available in this server."));
        };
        let launch = prepare(&prepared["modelSelection"])
            .await
            .map_err(|detail| operation.error(detail))?;
        let mut completed = launch.prepared;
        if prepared["linkedContext"].is_string() {
            completed["linkedContext"] = prepared["linkedContext"].clone();
        }
        Ok((completed, launch.guard))
    }
}

/// `textGeneration.run`'s answer: `{exit: "success", value}` or `{exit: "failure", error}`.
pub fn run_answer(result: Result<Value, TextGenerationError>) -> Value {
    match result {
        Ok(value) => json!({ "exit": "success", "value": value }),
        Err(error) => json!({ "exit": "failure", "error": error.encode() }),
    }
}
