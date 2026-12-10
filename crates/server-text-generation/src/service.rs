//! The service tern's callers use. A [`Router`] chooses the provider instance for each request
//! as upstream's `TextGeneration` does (the fallback when the chosen provider cannot run, the
//! installation gate) and answers with what runs it: a launch this crate's runners run (Claude
//! and Codex), or a runner the router brings (Antigravity), which takes the prompt and answers
//! the model's raw text.
//!
//! - **tern's callers** ([`TextGeneration::generate`]): the thread titles, a launch's branch
//!   name, and the Git actions' commit messages and pull request text.
//! - **The bridge's callers** ask `textGeneration.run {operation, input, prepared}` with a
//!   request it prepared ([`TextGeneration::run_prepared`]), until the bridge's host goes.
//!
//! A prepared launch is `{driver, modelSelection, linkedContext?, launch}`: the driver that runs
//! it (`claudeAgent` or `codex`), the selection routing chose, a title's linked pull request or
//! issue, and the instance's launch.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::links::{LinkResolver, thread_title_links};
use crate::run::{Request, Runners};
use crate::{Operation, TextGenerationError};

/// Chooses and prepares the provider instance that runs a request.
pub trait Router: Send + Sync {
    /// Routes `operation` for `input` (its upstream input type as JSON, with `modelSelection`
    /// and `projectId`; an input without `modelSelection` gets the source control writer's).
    fn route<'a>(
        &'a self,
        operation: Operation,
        input: &'a Value,
    ) -> BoxFuture<'a, Result<Routed, Error>>;

    /// Prepares the instance `selection` names as it is, with no routing: a request the bridge
    /// routed already.
    fn prepare<'a>(
        &'a self,
        operation: Operation,
        selection: &'a Value,
    ) -> BoxFuture<'a, Result<Routed, Error>>;
}

/// What runs a routed request.
pub enum Routed {
    /// A launch this crate's runners run.
    Launch(PreparedLaunch),
    /// A runner the router brings, for the selection it chose.
    Runner {
        model_selection: Value,
        runner: Box<dyn Runner>,
    },
}

/// A provider's own run of a prompt, which answers the model's raw text.
pub trait Runner: Send {
    /// The provider's name, as an invalid answer's error names it ("Antigravity").
    fn label(&self) -> &'static str;
    /// Runs `prompt` for `operation`.
    fn run(
        self: Box<Self>,
        operation: Operation,
        prompt: String,
    ) -> BoxFuture<'static, Result<String, TextGenerationError>>;
}

/// A launch a router prepared, and what its process holds while it runs (the installation gate,
/// a managed instance's token grant).
pub struct PreparedLaunch {
    /// `{driver, modelSelection, launch}`.
    pub prepared: Value,
    pub guard: Option<Box<dyn Send>>,
}

/// Why a generation gave no result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The operation failed, as upstream's `TextGenerationError` says.
    Generation(TextGenerationError),
    /// Something else, not for a person to read (the router is not ready).
    Other(String),
}

impl From<TextGenerationError> for Error {
    fn from(error: TextGenerationError) -> Self {
        Self::Generation(error)
    }
}

/// Text generation, shared by every caller so what it learns about models holds for all.
pub struct TextGeneration {
    runners: Runners,
    router: OnceLock<Arc<dyn Router>>,
    links: OnceLock<Arc<dyn LinkResolver>>,
}

impl TextGeneration {
    /// Text generation that reads image attachments from `attachments_dir`.
    pub fn new(attachments_dir: impl Into<String>) -> Self {
        Self {
            runners: Runners {
                attachments_dir: attachments_dir.into(),
                text_only: Mutex::new(HashSet::new()),
            },
            router: OnceLock::new(),
            links: OnceLock::new(),
        }
    }

    /// Routes requests with `router` from now on. Only the first counts.
    pub fn route_with(&self, router: Arc<dyn Router>) {
        let _ = self.router.set(router);
    }

    /// Reads the links of a title's first message with `links` from now on. Only the first
    /// counts.
    pub fn read_links_with(&self, links: Arc<dyn LinkResolver>) {
        let _ = self.links.set(links);
    }

    fn router(&self) -> Result<&Arc<dyn Router>, Error> {
        self.router
            .get()
            .ok_or_else(|| Error::Other("the provider registry has not started".to_owned()))
    }

    /// Runs `operation` for `input`, its upstream input type as JSON with `projectId` and,
    /// unless the source control writer's model applies, `modelSelection`.
    pub fn generate(
        &self,
        operation: Operation,
        input: Value,
    ) -> BoxFuture<'_, Result<Value, Error>> {
        Box::pin(async move {
            let routed = self.router()?.route(operation, &input).await?;
            let mut input = input;
            // As upstream, a title's links are read once routing chose who writes it.
            if operation == Operation::ThreadTitle
                && input.get("linkedContext").is_none_or(Value::is_null)
                && let Some(links) = self.links.get()
                && let Some(context) = thread_title_links(
                    links.as_ref(),
                    input["message"].as_str().unwrap_or_default(),
                    input["cwd"].as_str().unwrap_or_default(),
                )
                .await
            {
                input["linkedContext"] = json!(context);
            }
            self.run_routed(operation, &input, routed)
                .await
                .map_err(Error::Generation)
        })
    }

    /// Runs `operation` for `input` with a launch the bridge prepared: the prompt, the CLI,
    /// and its answer decoded and cleaned. A Codex request comes without its launch, which the
    /// router prepares.
    pub async fn run_prepared(
        &self,
        operation: Operation,
        input: &Value,
        prepared: &Value,
    ) -> Result<Value, TextGenerationError> {
        let routed = if prepared["driver"] == "codex" && prepared["launch"].is_null() {
            let router = self
                .router()
                .map_err(|_| operation.error("Codex text generation is not available yet."))?;
            match router.prepare(operation, &prepared["modelSelection"]).await {
                Ok(routed) => routed,
                Err(Error::Generation(error)) => return Err(error),
                Err(Error::Other(_)) => return Err(operation.error("Text generation failed.")),
            }
        } else {
            Routed::Launch(PreparedLaunch {
                prepared: prepared.clone(),
                guard: None,
            })
        };
        let mut input = input.clone();
        if let Some(context) = prepared.get("linkedContext").filter(|c| c.is_string()) {
            input["linkedContext"] = context.clone();
        }
        self.run_routed(operation, &input, routed).await
    }

    /// Runs a routed request: its prompt, the run, and the answer decoded and cleaned.
    async fn run_routed(
        &self,
        operation: Operation,
        input: &Value,
        routed: Routed,
    ) -> Result<Value, TextGenerationError> {
        let prompt = operation.prompt(input);
        match routed {
            Routed::Launch(PreparedLaunch { prepared, guard }) => {
                // Held until the run ends: the installation gate, a managed Codex token.
                let _guard = guard;
                let driver = prepared["driver"].as_str().unwrap_or_default();
                let request = Request {
                    operation,
                    cwd: input["cwd"].as_str().unwrap_or_default(),
                    prompt: &prompt.text,
                    json_schema: prompt.output.json_schema(),
                    attachments: operation.attachments(input),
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
                operation.finish(input, &decoded)
            }
            Routed::Runner { runner, .. } => {
                let label = runner.label();
                let raw = runner.run(operation, prompt.text).await?;
                // `decodeJsonReply`: the first JSON object in the text, read as the output.
                let decoded = serde_json::from_str::<Value>(extract_json_object(&raw))
                    .ok()
                    .and_then(|value| prompt.output.decode(&value))
                    .ok_or_else(|| {
                        operation.error(format!("{label} returned invalid structured output."))
                    })?;
                operation.finish(input, &decoded)
            }
        }
    }
}

/// `extractJsonObject`: the first balanced JSON object in `raw` (trimmed), strings and escapes
/// read as JSON reads them; the rest from the first brace when it never closes, and the trimmed
/// text when it has none.
pub fn extract_json_object(raw: &str) -> &str {
    let trimmed = crate::utf16::js_trim(raw);
    let Some(start) = trimmed.find('{') else {
        return trimmed;
    };
    let (mut depth, mut in_string, mut escaping) = (0usize, false, false);
    for (index, character) in trimmed[start..].char_indices() {
        if in_string {
            if escaping {
                escaping = false;
            } else if character == '\\' {
                escaping = true;
            } else if character == '"' {
                in_string = false;
            }
            continue;
        }
        match character {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return &trimmed[start..start + index + 1];
                }
            }
            _ => {}
        }
    }
    &trimmed[start..]
}

/// `textGeneration.run`'s answer: `{exit: "success", value}` or `{exit: "failure", error}`.
pub fn run_answer(result: Result<Value, TextGenerationError>) -> Value {
    match result {
        Ok(value) => json!({ "exit": "success", "value": value }),
        Err(error) => json!({ "exit": "failure", "error": error.encode() }),
    }
}
