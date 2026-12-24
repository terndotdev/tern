//! What clients ask of the agents of a run's steps ([`crate::workflows::agents`]): another one for
//! steps that have not started, or for ones that failed as they are tried again. Each has to be one
//! this server can run, and to hold to the runtime mode its step works in, as an agent's own
//! `delegate_task` has to (`tern-server-agent-tools`' `delegation`).

use std::sync::Arc;

use serde_json::Value;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowErrorReason, WorkflowRequestError, WorkflowStepAgentChange, WorkflowStepAgentsInput,
};
use tern_server_threads::threads::Threads;
use tern_server_threads::turns::selection::SESSION_MODE_OPTIONS;

use super::{Asked, Unusable, invalid, refused, selection};
use crate::workflows::agents::{AgentChange, AgentError, Needs, When};
use crate::workflows::engine::Engine;
use crate::workflows::questions::Person;

/// The mode in which a provider asks for nothing, so no option of an agent's own goes past it.
const FULL_ACCESS: &str = "full-access";

pub(super) async fn change(
    engine: &Arc<Engine>,
    threads: &Threads,
    input: WorkflowStepAgentsInput,
    when: When,
    who: Person,
) -> Asked<()> {
    let run = input.run_id.as_str();
    let mut changes: Vec<AgentChange> = input.changes.into_iter().map(asked).collect();
    // A step that has started is said to have, whatever it was to be given.
    let needs = engine.check_agents(run, changes.clone(), when).await?;
    for (change, needs) in changes.iter_mut().zip(&needs) {
        if let Some(agent) = &mut change.agent {
            *agent = fitting(threads, &change.step, agent, needs)?;
        }
    }
    Ok(engine.change_agents(run, changes, when, who).await?)
}

fn asked(change: WorkflowStepAgentChange) -> AgentChange {
    let agent = |ModelSelection(agent)| agent;
    AgentChange {
        step: change.step,
        expected: change.expected.map(agent),
        agent: change.model_selection.map(agent),
    }
}

/// The `agent` a person picked for `step`, when this server can run it as the step `needs`.
fn fitting(threads: &Threads, step: &str, agent: &Value, needs: &Needs) -> Asked<Value> {
    let agent = selection(threads, agent).map_err(|unusable| match unusable {
        Unusable::Unreadable => invalid(format!(
            "The agent for step {step} names no provider and model that tern can read. Pick a \
             model again."
        )),
        Unusable::Unavailable(what) => refused(
            WorkflowErrorReason::NotFound,
            format!(
                "Step {step} cannot have the model you picked: tern cannot run {what}. Check the \
                 provider in tern's settings, or pick another model."
            ),
        ),
    })?;
    let instance = agent["instanceId"].as_str().unwrap_or_default();
    let provider = threads.provider(instance).unwrap_or_default();
    if let Some(mode) = &needs.runtime_mode {
        holds_to(mode, step, &agent, &provider, needs.agent.as_ref()).map_err(invalid)?;
    }
    Ok(agent)
}

/// Checks that `agent`, of `provider` as clients see it, works in the runtime `mode` of `step`. A
/// provider that says nothing of its modes takes any. `Err` says what does not fit.
pub(super) fn holds_to(
    mode: &str,
    step: &str,
    agent: &Value,
    provider: &Value,
    before: Option<&Value>,
) -> Result<(), String> {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let instance = &agent["instanceId"];
    let modes = list(&provider["supportedRuntimeModes"]);
    if !modes.is_empty() && !modes.iter().any(|offered| offered == mode) {
        let modes: Vec<&str> = modes.iter().filter_map(Value::as_str).collect();
        return Err(format!(
            "Step {step} works in the access mode {mode}, which the provider {} does not offer. \
             It offers {}. Pick a model of another provider.",
            instance.as_str().unwrap_or_default(),
            modes.join(", ")
        ));
    }
    if mode == FULL_ACCESS {
        return Ok(());
    }
    // What the step had already is not a pick that takes it further.
    let before = before.filter(|before| before["instanceId"] == *instance);
    let held = before.map_or_else(Vec::new, |before| list(&before["options"]));
    let models = list(&provider["models"]);
    let model = models.iter().find(|model| model["slug"] == agent["model"]);
    let known = model.map_or_else(Vec::new, |model| {
        list(&model["capabilities"]["optionDescriptors"])
    });
    let own_mode = list(&agent["options"]).into_iter().find(|option| {
        let id = option["id"].as_str().unwrap_or_default();
        let sets_mode = SESSION_MODE_OPTIONS.contains(&id)
            || known
                .iter()
                .any(|known| known["id"] == id && known["role"] == "mode");
        sets_mode && !held.contains(option)
    });
    match own_mode {
        None => Ok(()),
        Some(option) => Err(format!(
            "The option {} sets the agent's own mode, which tern cannot hold to {mode}, the \
             access mode step {step} works in. Leave the option out.",
            option["id"].as_str().unwrap_or_default()
        )),
    }
}

impl From<AgentError> for WorkflowRequestError {
    fn from(error: AgentError) -> Self {
        let message = error.to_string();
        let reason = match error {
            AgentError::Engine(error) => return error.into(),
            AgentError::NoSteps
            | AgentError::Twice(_)
            | AgentError::NoAgent(_)
            | AgentError::NotStarted(_) => WorkflowErrorReason::Invalid,
            AgentError::Started { .. } | AgentError::GoesOn(_) => WorkflowErrorReason::Started,
            AgentError::Stale(_) | AgentError::Unfolded(_) => WorkflowErrorReason::Stale,
        };
        refused(reason, message)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_agent_holds_to_the_mode_of_its_step() {
        let provider = json!({
            "instanceId": "agy", "supportedRuntimeModes": ["full-access", "auto-accept-edits"],
            "models": [{ "slug": "m", "capabilities": { "optionDescriptors": [
                { "id": "effort" }, { "id": "agent", "role": "mode" },
            ] } }],
        });
        let agent =
            |options: Value| json!({ "instanceId": "agy", "model": "m", "options": options });
        let check = |mode: &str, agent: &Value, provider: &Value, before: Option<&Value>| {
            holds_to(mode, "review", agent, provider, before)
        };
        let plain = agent(json!([{ "id": "effort", "value": "high" }]));
        assert_eq!(check("auto-accept-edits", &plain, &provider, None), Ok(()));
        let refused = check("approval-required", &plain, &provider, None).unwrap_err();
        assert!(
            refused.contains("approval-required") && refused.contains("full-access"),
            "{refused}"
        );
        // One the registry does not list yet, or that says nothing of its modes, is not refused.
        assert_eq!(check("approval-required", &plain, &json!({}), None), Ok(()));

        // An option that sets the agent's own mode goes past the step's, unless it asks nothing.
        for id in ["agent", "_tern/session-mode"] {
            let picked = agent(json!([{ "id": id, "value": "yolo" }]));
            let refused = check("auto-accept-edits", &picked, &provider, None).unwrap_err();
            assert!(refused.contains(id), "{refused}");
            assert_eq!(check("full-access", &picked, &provider, None), Ok(()));
            let held = check("auto-accept-edits", &picked, &provider, Some(&picked));
            assert_eq!(held, Ok(()));
            let mut other = picked.clone();
            other["instanceId"] = json!("other");
            assert!(check("auto-accept-edits", &picked, &provider, Some(&other)).is_err());
        }
    }
}
