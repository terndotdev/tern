//! Text generation's routing (upstream's `TextGeneration.generate` for commit messages, pull
//! request text, branch names and thread titles): which instance writes a text, from the
//! registry's snapshots, and what runs it. `tern-server-text-generation` holds the prompts and
//! runs what this answers.
//!
//! - [`writer`]: the source control writer's model, for a request that names none.
//! - [`routing`]: the fallback when the chosen instance cannot run.
//! - [`claude`]: a Claude instance's launch.
//!
//! Codex's launch comes from its driver (`CodexInstance::text_generation`), and Antigravity's
//! run from its own (`AntigravityInstance::text_runner`). Every run holds the instance's
//! installation gate, so an update of its runtime waits for it.

mod claude;
mod routing;
mod writer;

use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use serde_json::Value;
use tern_server_text_generation::{Error, Operation, PreparedLaunch, Routed, Router};

use crate::drivers::antigravity::antigravity_instance;
use crate::drivers::claude::claude_instance;
use crate::drivers::codex::codex_instance;
use crate::install::gate::Gate;
use crate::registry::Registry;

/// Routes text generation on the registry's instances.
pub struct TextRouter {
    registry: Weak<Registry>,
    gate: Arc<Gate>,
}

impl TextRouter {
    /// A router on `registry`'s instances, whose runs hold `gate`, the installations' gate.
    pub fn new(registry: Weak<Registry>, gate: Arc<Gate>) -> Arc<Self> {
        Arc::new(Self { registry, gate })
    }

    /// The registry once it has built its instances.
    async fn registry(&self) -> Result<Arc<Registry>, Error> {
        let registry = self
            .registry
            .upgrade()
            .ok_or_else(|| Error::Other("the provider registry has stopped".to_owned()))?;
        registry.ready().await;
        Ok(registry)
    }

    async fn route_inner(&self, operation: Operation, input: &Value) -> Result<Routed, Error> {
        let registry = self.registry().await?;
        let settings = registry.host().settings.current();
        let snapshots: Vec<Value> = registry
            .live()
            .iter()
            .map(|(_, _, instance)| instance.snapshot().get())
            .collect();
        let project_id = input["projectId"].as_str();
        let requested = match input.get("modelSelection") {
            Some(selection) if selection.is_object() => selection.clone(),
            _ => writer::writer_selection(&settings, &snapshots, project_id),
        };
        let now = jiff::Timestamp::now().as_millisecond();
        let selection = routing::choose(&requested, project_id, &settings, &snapshots, now)
            .map_err(|detail| operation.error(detail))?;
        self.launch(&registry, operation, input, selection).await
    }

    /// What runs `operation` on the instance `selection` names, under its installation gate.
    async fn launch(
        &self,
        registry: &Registry,
        operation: Operation,
        input: &Value,
        selection: Value,
    ) -> Result<Routed, Error> {
        let instance_id = selection["instanceId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let work = self.gate.execute(&instance_id).await;
        let Some(instance) = registry.instance(&instance_id) else {
            return Err(operation
                .error(format!(
                    "No provider instance registered for id '{instance_id}'."
                ))
                .into());
        };
        if let Some(claude) = claude_instance(&instance) {
            let title_directory = registry.host().status_cache_dir().join("claude-title");
            let prepared = claude::prepare(
                claude.settings(),
                &claude.model_catalog(),
                operation,
                input,
                &selection,
                &title_directory,
            )?;
            return Ok(Routed::Launch(PreparedLaunch {
                prepared,
                guard: Some(Box::new(work)),
            }));
        }
        if let Some(codex) = codex_instance(&instance) {
            let launch = codex
                .text_generation(&selection)
                .await
                .map_err(|detail| operation.error(detail))?;
            return Ok(Routed::Launch(PreparedLaunch {
                prepared: launch.prepared,
                guard: Some(Box::new((work, launch.guard))),
            }));
        }
        if let Some(antigravity) = antigravity_instance(&instance) {
            let runner = antigravity.text_runner(selection.clone(), Some(Box::new(work)));
            return Ok(Routed::Runner {
                model_selection: selection,
                runner,
            });
        }
        Err(operation.error(routing::NO_PROVIDER).into())
    }
}

impl Router for TextRouter {
    fn route<'a>(
        &'a self,
        operation: Operation,
        input: &'a Value,
    ) -> BoxFuture<'a, Result<Routed, Error>> {
        Box::pin(self.route_inner(operation, input))
    }

    fn prepare<'a>(
        &'a self,
        operation: Operation,
        selection: &'a Value,
    ) -> BoxFuture<'a, Result<Routed, Error>> {
        Box::pin(async move {
            let registry = self.registry().await?;
            self.launch(&registry, operation, &Value::Null, selection.clone())
                .await
        })
    }
}
