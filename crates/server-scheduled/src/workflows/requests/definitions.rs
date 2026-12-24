//! What clients ask of the workflows people and agents define
//! ([`definitions`](crate::workflows::definitions)): each as the person of its session, whom the
//! engine lets approve one only by the hash of what they read.

use std::sync::Arc;

use serde_json::Value;
use tern_protocol::workflow::{
    WorkflowApproveInput, WorkflowDefinitionDetail, WorkflowDefinitionRef, WorkflowDraftInput,
    WorkflowErrorReason, WorkflowRequestError,
};

use super::{Asked, failed, refused};
use crate::workflows::definitions::DefinitionError;
use crate::workflows::engine::Engine;
use crate::workflows::questions::{Person, Respondent};

pub(super) async fn read(
    engine: &Arc<Engine>,
    input: WorkflowDefinitionRef,
) -> Asked<WorkflowDefinitionDetail> {
    Ok(engine.definition(&input.name).await?)
}

pub(super) async fn save(
    engine: &Arc<Engine>,
    input: WorkflowDraftInput,
    who: Person,
) -> Asked<WorkflowDefinitionDetail> {
    let content = Value::Object(input.content);
    let saved = engine.save_draft(content, input.made_from, Respondent::Person(who));
    let name = saved.await?;
    Ok(engine.definition(&name).await?)
}

pub(super) async fn approve(
    engine: &Arc<Engine>,
    input: WorkflowApproveInput,
    who: Person,
) -> Asked<WorkflowDefinitionDetail> {
    let WorkflowApproveInput { name, hash } = input;
    let who = Respondent::Person(who);
    engine.approve_definition(&name, &hash, who).await?;
    Ok(engine.definition(&name).await?)
}

pub(super) async fn remove(
    engine: &Arc<Engine>,
    input: WorkflowDefinitionRef,
    who: Person,
) -> Asked<()> {
    let who = Respondent::Person(who);
    Ok(engine.remove_definition(&input.name, who).await?)
}

impl From<DefinitionError> for WorkflowRequestError {
    fn from(error: DefinitionError) -> Self {
        let message = error.to_string();
        let reason = match error {
            DefinitionError::Store(error) => return error.into(),
            // What the system said can name folders of the server, and is for its log.
            DefinitionError::Files(_) => {
                tracing::warn!(error = message, "a workflow definition request failed");
                return failed(
                    "The server could not read or save its workflow definitions. Check that it \
                     can use the folder `workflows` beside its settings, and try again.",
                );
            }
            DefinitionError::NotFound(_) => WorkflowErrorReason::NotFound,
            DefinitionError::Taken(_) | DefinitionError::Changed(_) => WorkflowErrorReason::Stale,
            DefinitionError::Invalid(_)
            | DefinitionError::AgentRefused
            | DefinitionError::NotPermitted => WorkflowErrorReason::Invalid,
        };
        refused(reason, message)
    }
}
