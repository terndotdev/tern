//! What the agent of a thread asks of the runs it starts, through tern's tools
//! ([`coordinators`](crate::workflows::coordinators)): inputs checked as a client's are, and
//! refusals the agent can act on.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Map, Value};
use tern_protocol::workflow::{WorkflowErrorReason, WorkflowRequestError};
use tern_server_threads::threads::Threads;

use super::agents::holds_to;
use super::{Checked, carried, checked, invalid, refused, title};
use crate::workflows::agents::{Agents, Assigned};
use crate::workflows::coordinators::{Coordinator, Refused, modes};
use crate::workflows::definitions::DefinitionError;
use crate::workflows::engine::{Engine, EngineError, ParameterKind, Start, Template};
use crate::workflows::store::StoreError;
use crate::workflows::{NewRun, Run};

/// A run an agent asks for.
pub struct Asked {
    pub workflow: String,
    /// `None` for the newest version a run can start from.
    pub version: Option<u32>,
    pub input: Map<String, Value>,
    pub title: Option<String>,
    /// A second start under the same key returns the first run.
    pub key: String,
    /// The project its thread is in, which an input for one is when it is left out.
    pub project: Option<String>,
}

/// Why an agent's request did nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// For the agent to tell one from another.
    pub code: &'static str,
    /// What went wrong and what to do next.
    pub message: String,
}

impl From<WorkflowRequestError> for Refusal {
    fn from(error: WorkflowRequestError) -> Self {
        Self {
            code: match error.reason {
                WorkflowErrorReason::Off => "workflows_off",
                WorkflowErrorReason::Invalid => "invalid_request",
                WorkflowErrorReason::NotFound => "not_found",
                WorkflowErrorReason::Ended => "run_ended",
                WorkflowErrorReason::Stale => "stale",
                _ => "orchestration_error",
            },
            message: error.message,
        }
    }
}

impl From<EngineError> for Refusal {
    fn from(error: EngineError) -> Self {
        let code = match &error {
            EngineError::Refused(refused) => match refused {
                Refused::Gone => "parent_not_active",
                Refused::Above { mode, .. } if *mode == "interaction" => {
                    "interaction_mode_escalation_denied"
                }
                Refused::Above { .. } => "runtime_mode_escalation_denied",
                Refused::Linked
                | Refused::Publishes { .. }
                | Refused::NotItsRun { .. }
                | Refused::PausedByPerson { .. } => "capability_denied",
            },
            _ => return WorkflowRequestError::from(error).into(),
        };
        Self {
            code,
            message: error.to_string(),
        }
    }
}

impl From<StoreError> for Refusal {
    fn from(error: StoreError) -> Self {
        WorkflowRequestError::from(error).into()
    }
}

impl From<DefinitionError> for Refusal {
    fn from(error: DefinitionError) -> Self {
        WorkflowRequestError::from(error).into()
    }
}

/// Starts the run for `by`. `true` when this call started it.
pub async fn start(
    engine: &Arc<Engine>,
    threads: &Arc<Threads>,
    asked: Asked,
    by: Coordinator,
) -> Result<(Run, bool), Refusal> {
    let (engine, threads) = (engine.clone(), threads.clone());
    carried(async move {
        if !engine.enabled() {
            return Err(EngineError::Off.into());
        }
        let Asked {
            workflow, project, ..
        } = asked;
        let mut input = asked.input;
        let named: Vec<String> = input.keys().cloned().collect();
        let version = match asked.version {
            Some(version) => version,
            None => newest(&engine, &workflow).await?,
        };
        if let Some(project) = project {
            let template = engine.template(&workflow, version).await?;
            let parameters = template.parameters.iter();
            for parameter in parameters.filter(|has| has.kind == ParameterKind::Project) {
                let given = input.entry(&*parameter.name).or_insert(Value::Null);
                if given.is_null() {
                    *given = Value::String(project.clone());
                }
            }
        }
        let Checked {
            template,
            inputs,
            subject,
        } = checked(&engine, &threads, &workflow, version, input, Start::Manual).await?;
        hold_to_modes(&threads, &template, &inputs, &named)?;
        let run = NewRun {
            title: title(asked.title.as_deref(), subject.as_ref(), &template),
            idempotency_key: asked.key,
            workflow,
            version,
            input: inputs,
            subject,
        };
        Ok(engine.start_for(run, by).await?)
    })
    .await
}

/// Checks that the models among the inputs the agent `named` itself work in the modes of their
/// steps, as [`holds_to`] does those a person gives a step: an option of one can set a mode of its
/// own, past the step's. What the definition or the project has instead, a person picked.
fn hold_to_modes(
    threads: &Threads,
    template: &Template,
    inputs: &Value,
    named: &[String],
) -> Result<(), Refusal> {
    let plan = template.plan(inputs)?;
    let agents = Agents {
        plan: &plan,
        input: inputs,
        outputs: &HashMap::new(),
        assigned: &Assigned::default(),
    };
    let models = template.parameters.iter().filter(|parameter| {
        let model = [ParameterKind::Model, ParameterKind::ProjectModel].contains(&parameter.kind);
        model && named.iter().any(|name| *name == parameter.name)
    });
    let models: Vec<_> = models.collect();
    for step in &plan.steps {
        let Some(agent) = agents.of(step) else {
            continue;
        };
        let Some(model) = models.iter().find(|model| inputs[&*model.name] == agent) else {
            continue;
        };
        let (mode, _) = modes(step, inputs);
        let provider = agent["instanceId"].as_str().unwrap_or_default();
        let provider = threads.provider(provider).unwrap_or_default();
        holds_to(&mode, &step.id, &agent, &provider, model.default.as_ref()).map_err(invalid)?;
    }
    Ok(())
}

/// The newest version of the workflow that a run can start from.
async fn newest(engine: &Arc<Engine>, workflow: &str) -> Result<u32, Refusal> {
    let offered = engine.offered().await?.into_iter();
    let versions = offered.filter(|offered| offered.workflow == workflow);
    let newest = versions.map(|offered| offered.version).max();
    newest.ok_or_else(|| {
        let unknown = refused(
            WorkflowErrorReason::NotFound,
            format!(
                "No run can start from a workflow named {workflow:?}: tern has none, or no person \
                 approved it. List the workflows for those there are."
            ),
        );
        unknown.into()
    })
}

/// Pauses the run for `by`. `false` when it already was paused.
pub async fn pause(engine: &Arc<Engine>, run_id: &str, by: Coordinator) -> Result<bool, Refusal> {
    let (engine, run_id) = (engine.clone(), run_id.to_owned());
    carried(async move { Ok(engine.pause_for(&run_id, by).await?) }).await
}

/// Resumes the run for `by`. `false` when it was not paused.
pub async fn resume(engine: &Arc<Engine>, run_id: &str, by: Coordinator) -> Result<bool, Refusal> {
    let (engine, run_id) = (engine.clone(), run_id.to_owned());
    carried(async move { Ok(engine.resume_for(&run_id, by).await?) }).await
}

/// Ends the run as cancelled for `by`.
pub async fn cancel(engine: &Arc<Engine>, run_id: &str, by: Coordinator) -> Result<(), Refusal> {
    let (engine, run_id) = (engine.clone(), run_id.to_owned());
    carried(async move { Ok(engine.cancel_for(&run_id, by).await?) }).await
}
