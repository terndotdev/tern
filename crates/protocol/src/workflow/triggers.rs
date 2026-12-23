//! What starts a workflow's runs on a schedule: a template's version with the
//! inputs its runs start with, saved by a person.
//!
//! upstream's triggers are part of its workflow files, so all of this is
//! tern's own.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::WorkflowRunSubject;
use crate::ids::{WorkflowRunId, WorkflowTriggerId};
use crate::scheduled_task::Schedule;

/// Streams [`WorkflowTriggersSnapshot`]s, a whole one each time it changes.
pub const SUBSCRIBE_WORKFLOW_TRIGGERS: &str = "workflows.subscribeTriggers";

/// Takes a [`WorkflowTriggerSaveInput`] and returns the [`WorkflowTrigger`]: a
/// new one, or the one it names as the edit leaves it.
pub const SAVE_WORKFLOW_TRIGGER: &str = "workflows.saveTrigger";

/// Takes a [`WorkflowTriggerSwitchInput`] and returns the [`WorkflowTrigger`]
/// as it is left. Turned on, it counts from then.
pub const SET_WORKFLOW_TRIGGER_ENABLED: &str = "workflows.setTriggerEnabled";

/// Takes a [`WorkflowTriggerRef`]. The runs it started stay, and so does what
/// they are doing. One that is gone already is no failure.
pub const DELETE_WORKFLOW_TRIGGER: &str = "workflows.deleteTrigger";

/// The longest interval the server accepts, a leap year. The shortest is
/// [`MIN_INTERVAL_MS`](crate::scheduled_task::MIN_INTERVAL_MS).
pub const MAX_WORKFLOW_INTERVAL_MS: u64 = 366 * 24 * 60 * 60 * 1000;

/// Every trigger of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTriggersSnapshot {
    pub revision: u64,
    /// In the order they were made.
    pub triggers: Vec<WorkflowTrigger>,
    /// The server's IANA zone, whose wall clock a time of day is read on.
    pub time_zone: String,
}

/// A template's version that starts runs on a schedule, while workflows are on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTrigger {
    pub trigger_id: WorkflowTriggerId,
    /// Goes up each time a person changes the trigger. An edit names the one
    /// it was made from.
    pub configuration_version: u32,
    pub workflow: String,
    /// The template's version, which its runs keep starting with until a person
    /// picks another.
    pub version: u32,
    /// What its runs are called.
    pub title: String,
    /// The template's own inputs by name, as the server read them when the
    /// trigger was saved, for a person to edit. A model left out then is the
    /// one the server chose.
    pub input: Map<String, Value>,
    /// What its runs are about.
    #[serde(default)]
    pub subject: Option<WorkflowRunSubject>,
    pub schedule: Schedule,
    pub enabled: bool,
    /// The server no longer has its version of the template, so every
    /// occurrence is skipped until a person picks another.
    pub retired: bool,
    /// When it starts its next run. `None` while it is off. While workflows are
    /// off nothing starts, and it can be past.
    #[serde(default)]
    pub next_at: Option<String>,
    #[serde(default)]
    pub last_run: Option<WorkflowTriggerRun>,
    /// The latest occurrences that started no run, the last one first.
    pub skipped: Vec<WorkflowSkippedOccurrence>,
    pub created_at: String,
    /// When a person last changed it.
    pub updated_at: String,
}

/// The run a trigger started last. It may have been deleted since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTriggerRun {
    pub run_id: WorkflowRunId,
    /// When it was due, which can be some time before it started.
    pub due_at: String,
}

/// A time a trigger was due and started no run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowSkippedOccurrence {
    pub due_at: String,
    pub reason: WorkflowSkipReason,
    /// For a person: why, and what to do about it.
    pub detail: String,
    /// The run before it, when that is why.
    #[serde(default)]
    pub run_id: Option<WorkflowRunId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowSkipReason {
    /// The server was not carrying workflows out at that time of day, and was
    /// more than ten minutes late once it was.
    Missed,
    /// The trigger's run before it had not ended.
    Overlap,
    /// What it starts cannot start, as when its project was deleted.
    Refused,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTriggerSaveInput {
    /// The client picks a new trigger's id, of 1 to 200 characters, so that
    /// sending it again, as after a lost connection, makes no second one.
    pub trigger_id: WorkflowTriggerId,
    /// For an edit, the [`WorkflowTrigger::configuration_version`] it was made
    /// from: one that has changed since is refused as stale. Absent for a new
    /// trigger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration_version: Option<u32>,
    pub workflow: String,
    pub version: u32,
    /// The template's own inputs by name. The server refuses any other.
    pub input: Map<String, Value>,
    /// Cut to 200 characters. Absent or blank, its runs take the name of what
    /// they are about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// An interval or a time of day. The server refuses any other.
    pub schedule: Schedule,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTriggerSwitchInput {
    pub trigger_id: WorkflowTriggerId,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTriggerRef {
    pub trigger_id: WorkflowTriggerId,
}
