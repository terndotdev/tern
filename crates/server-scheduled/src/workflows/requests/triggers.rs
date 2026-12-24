//! What clients ask of the schedules that start workflows. A schedule keeps inputs that were
//! checked as a start's are, so what a run could not start with is refused while a person is there
//! to change it.

use std::sync::Arc;

use tern_protocol::workflow::{
    WorkflowErrorReason, WorkflowRequestError, WorkflowTrigger, WorkflowTriggerRef,
    WorkflowTriggerSaveInput, WorkflowTriggerSwitchInput,
};
use tern_server_threads::threads::Threads;
use tern_server_wire::schema::js_trim;

use super::{Asked, Checked, KEY_LIMIT, checked, invalid, longer, refused, title};
use crate::workflows::engine::Engine;
use crate::workflows::triggers::{Configuration, TriggerError};
use crate::workflows::views::{by_name, trigger};

pub(super) async fn save(
    engine: &Arc<Engine>,
    threads: &Arc<Threads>,
    input: WorkflowTriggerSaveInput,
) -> Asked<WorkflowTrigger> {
    let id = input.trigger_id.as_str();
    if js_trim(id).is_empty() || longer(id, KEY_LIMIT) {
        return Err(invalid(format!(
            "A workflow schedule needs an id of 1 to {KEY_LIMIT} characters, so that saving it \
             again does not make a second one."
        )));
    }
    let Checked {
        template,
        inputs,
        subject,
    } = checked(engine, threads, &input.workflow, input.version, input.input).await?;
    let configuration = Configuration {
        title: title(input.title.as_deref(), subject.as_ref(), &template),
        workflow: input.workflow,
        template_version: input.version,
        input: inputs,
        subject,
        // One that is no schedule is refused with those a workflow cannot run on.
        schedule: serde_json::to_value(&input.schedule).unwrap_or_default(),
        enabled: input.enabled,
    };
    let saved = engine
        .save_trigger(
            input.trigger_id.as_str(),
            input.configuration_version,
            configuration,
        )
        .await?;
    Ok(trigger(saved, &engine.offered().await?))
}

/// Turns a schedule off, or on when its runs could start now, as when its project is still there.
pub(super) async fn switch(
    engine: &Arc<Engine>,
    threads: &Arc<Threads>,
    input: WorkflowTriggerSwitchInput,
) -> Asked<WorkflowTrigger> {
    let id = input.trigger_id.as_str();
    if input.enabled {
        let named = id.to_owned();
        let saved = engine
            .store()
            .blocking(move |store| store.trigger(&named))
            .await?
            .ok_or_else(|| TriggerError::NoTrigger(id.to_owned()))?;
        let kept = saved.configuration;
        let inputs = by_name(kept.input);
        checked(
            engine,
            threads,
            &kept.workflow,
            kept.template_version,
            inputs,
        )
        .await?;
    }
    let left = engine.switch_trigger(id, input.enabled).await?;
    Ok(trigger(left, &engine.offered().await?))
}

pub(super) async fn delete(engine: &Arc<Engine>, input: WorkflowTriggerRef) -> Asked<()> {
    Ok(engine.delete_trigger(input.trigger_id.as_str()).await?)
}

impl From<TriggerError> for WorkflowRequestError {
    fn from(error: TriggerError) -> Self {
        let message = error.to_string();
        let reason = match error {
            TriggerError::Engine(error) => return error.into(),
            TriggerError::Publishes { .. } | TriggerError::Schedule => WorkflowErrorReason::Invalid,
            TriggerError::NoTrigger(_) => WorkflowErrorReason::NotFound,
            TriggerError::Changed(_) => WorkflowErrorReason::Stale,
        };
        refused(reason, message)
    }
}
