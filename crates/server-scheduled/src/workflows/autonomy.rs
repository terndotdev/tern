//! How far the user lets a workflow that publishes something go without them
//! ([`WorkflowAutonomy`]): whether agents and triggers start its runs, and whether a pull request
//! goes out without a person confirming it. By default none of that.
//!
//! - It opens only what it says. Nobody starts a definition that no person approved, a definition
//!   still says what may start it, and an agent stays within the modes of its own thread
//!   ([`super::coordinators`]).
//! - Only a person changes it, over a connection that may change who has access. No tool of an agent
//!   does, and neither does the settings file (`tern-server-store`'s `workflow_autonomy`).
//! - The settings count as they are when something starts, resumes or goes out, so what the user
//!   takes back holds from then on, also for schedules saved before.
//! - A pull request that the settings confirm is what a person would have been shown, and is
//!   published as if they had confirmed it: the files have to be as they were read, and only the
//!   draft kept with the answer goes out. The answer names the setting where another one names the
//!   person ([`by`]), so nobody takes one for the other.
//! - The settings confirm a pull request once. When it could not be published, or the user made them
//!   stricter before it was, a person is asked. A question that is open already stays open.

use serde_json::{Map, Value, json};
use tern_protocol::server::{ConfirmPublishing, WorkflowAutonomy};
use tern_server_workflow_model::pull_request::PUBLISH;

use super::engine::Engine;
use super::plan::{Plan, PlanStep, Source, Transition};
use super::workspace::publish::CONFIRMED;
use super::{Step, StepKind, StepStatus};

/// The setting that confirms pull requests, as an answer names it.
const SETTING: &str = "confirmPublishing";

/// Who gave an answer that the user's settings gave.
fn by(confirm: ConfirmPublishing) -> Value {
    json!({ "setting": SETTING, "value": confirm })
}

/// What the setting was that gave the `answer`; `None` for one of a person.
pub(super) fn setting_of(answer: &Value) -> Option<ConfirmPublishing> {
    let by = &answer["by"];
    let value = (by["setting"] == SETTING).then(|| by["value"].clone())?;
    serde_json::from_value(value).ok()
}

/// The answer that `confirm` gives to the question of the ask step in a person's place, and what
/// it approves. `None` when a person is to be asked: it is no question about a pull request, or
/// they confirm this one.
pub(super) fn answer(
    plan: &Plan,
    step: &PlanStep,
    request: &Value,
    confirm: ConfirmPublishing,
) -> Option<(Value, Value)> {
    let Transition::Branch { cases, .. } = &step.next else {
        return None;
    };
    let publishes = |id: &String| {
        let step = plan.step(id);
        step.is_some_and(|step| step.publishes && step.kind == StepKind::Step)
    };
    let (_, target) = cases.iter().find(|(value, _)| value == PUBLISH)?;
    let mut choices = request["choices"].as_array()?.iter();
    let publish = choices.find(|choice| choice["value"] == PUBLISH)?;
    let approved = publish.get("approves")?;
    let asks = confirm.asks(approved["draft"] == true);
    if asks || !target.steps().iter().any(publishes) {
        return None;
    }
    let answer = json!({
        "outcome": "answered",
        "choice": PUBLISH,
        "reason": null,
        "by": by(confirm),
        "approves": approved,
    });
    Some((answer, approved.clone()))
}

/// The question to ask a person after all before the publishing `step` goes on with its `input`,
/// which a setting confirmed: the step failed with it, or the setting is stricter by `now`.
pub(super) fn lapsed<'a>(
    step: &'a PlanStep,
    input: &Map<String, Value>,
    record: Option<&Step>,
    now: ConfirmPublishing,
) -> Option<&'a str> {
    let then = setting_of(input.get(CONFIRMED)?)?;
    let ended = [StepStatus::Failed, StepStatus::Interrupted];
    let failed = record.is_some_and(|record| ended.contains(&record.status));
    if !failed && now >= then {
        return None;
    }
    let from = step.inputs.iter().find(|input| input.name == CONFIRMED);
    match &from?.from {
        Source::Output { step, .. } => Some(step),
        _ => None,
    }
}

impl Engine {
    /// Follows what the user lets workflows do by themselves from now on.
    pub fn set_autonomy(&self, autonomy: WorkflowAutonomy) {
        self.autonomy.send_replace(autonomy);
    }

    /// What the user lets them do now.
    pub(super) fn autonomy(&self) -> WorkflowAutonomy {
        *self.autonomy.borrow()
    }
}
