//! Steering decisions without I/O (`decideSteeringExecution`, `planSelectionTransition` and
//! whether attachments force an interrupt-restart).

use serde_json::{Map, Value};

use super::selection::selections_equal;
use crate::threads::plan::Refusal;

fn refused(what: &str) -> Refusal {
    Refusal::NotApplied(what.to_owned())
}

/// What deciding a steer needs from the provider, asked before the command is decided: the
/// adapter's turn capabilities (`getCapabilities`), which a steer for a turn that has not started
/// is checked against, and how the adapter takes the steer's change of model
/// (`planSelectionTransition`), when the steer changes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    /// The run they were read for.
    pub run_id: String,
    pub adapter_turns: Result<Value, String>,
    pub transition: Option<Result<Value, String>>,
}

/// How a steer reaches the provider's running turn (`decideSteeringExecution`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Into the running turn, as it runs (`active_steering`).
    Active,
    /// By interrupting the turn and starting it again with the message (`interrupt_restart`).
    Restart,
}

/// `decideSteeringExecution`.
pub fn steering_execution(turns: &Value, force_restart: bool) -> Result<Policy, Refusal> {
    if !force_restart && turns["supportsActiveSteering"] == true {
        return Ok(Policy::Active);
    }
    if turns["supportsInterrupt"] == true && turns["supportsSteeringByInterruptRestart"] == true {
        return Ok(Policy::Restart);
    }
    Err(Refusal::Dispatch(
        "The provider cannot steer the running turn.".to_owned(),
    ))
}

/// How the steer takes its change of model (`planSelectionTransition`): `Ok(true)` when the
/// selection changed, refused when the adapter rejects it or needs a new session or a handoff.
pub fn selection_change(
    facts: Option<&Facts>,
    target: &Map<String, Value>,
    model_selection: &Value,
) -> Result<bool, Refusal> {
    let current = target.get("modelSelection").unwrap_or(&Value::Null);
    if selections_equal(current, model_selection) {
        return Ok(false);
    }
    if current["instanceId"] != model_selection["instanceId"] {
        return Err(refused(
            "a steer that moves the running turn to another provider instance",
        ));
    }
    let target_id = target.get("id").and_then(Value::as_str).unwrap_or_default();
    let Some(Some(transition)) = facts
        .filter(|facts| facts.run_id == target_id)
        .map(|facts| facts.transition.as_ref())
    else {
        return Err(refused("a steer whose run changed while it was decided"));
    };
    let transition = transition.as_ref().map_err(|error| {
        Refusal::Dispatch(format!(
            "The provider could not plan the model change: {error}"
        ))
    })?;
    match transition["type"].as_str() {
        Some("apply_on_next_turn") => Ok(true),
        Some("reject") => Err(Refusal::Dispatch(
            transition["reason"].as_str().unwrap_or_default().to_owned(),
        )),
        _ => Err(refused(
            "a steer whose model change restarts the provider's session or hands its context \
             over",
        )),
    }
}

/// Whether `attachments` force an interrupt-restart because active steering refuses them.
pub fn attachments_need_restart(turns: &Value, attachments: &[Value]) -> bool {
    !attachments.is_empty() && turns["activeSteeringAcceptsAttachments"] == false
}
