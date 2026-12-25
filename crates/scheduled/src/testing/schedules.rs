//! The schedules of a server's workflows: one that starts runs as it should,
//! and one for each way that it does not.

use jiff::{Span, Timestamp, ToSpan as _};
use serde_json::{Value, json};
use tern_protocol::ids::{WorkflowRunId, WorkflowTriggerId};
use tern_protocol::scheduled_task::Schedule;
use tern_protocol::workflow::{
    WorkflowRunSubject, WorkflowSkipReason, WorkflowSkippedOccurrence, WorkflowTrigger,
    WorkflowTriggerRun, WorkflowTriggerSaveInput, WorkflowTriggersSnapshot,
};

use super::PROJECT;
use crate::workflows::state::{CommandId, Workflows};
use crate::workflows::{Command, Done, server::Answer};

/// The schedules at `now`, in the order they were made, by id:
///
/// - `nightly` starts a definition each day, and started a run last night.
/// - `answers` starts one of tern's own on weekdays, and skipped some of its
///   times for every reason there is.
/// - `notes` is off, and its definition was approved again since.
/// - `report` starts a version the server no longer has.
pub fn workflow_schedules(now: Timestamp) -> WorkflowTriggersSnapshot {
    let at = |span: Span| (now + span).to_string();
    let daily = |time: &str, weekdays: Option<Vec<u8>>| Schedule::FixedTime {
        time_of_day: time.into(),
        weekdays,
    };
    let brief = json!({"brief": "Look at what failed last night.", "reviewer": agent("gpt-5")});
    let trigger = |id: &str, title: &str, workflow: &str, version, schedule| WorkflowTrigger {
        trigger_id: WorkflowTriggerId(id.into()),
        configuration_version: 3,
        workflow: workflow.into(),
        version,
        title: title.into(),
        input: input(&brief),
        subject: Some(WorkflowRunSubject {
            kind: "project".into(),
            key: PROJECT.into(),
            title: "tern".into(),
            url: None,
        }),
        schedule,
        github: None,
        enabled: true,
        retired: false,
        next_at: Some(at(9.hours())),
        last_run: None,
        skipped: Vec::new(),
        created_at: at(-(24 * 20).hours()),
        updated_at: at(-(24 * 5).hours()),
    };
    let ran = |run: &str, hours: i64| {
        Some(WorkflowTriggerRun {
            run_id: WorkflowRunId(run.into()),
            due_at: at(-hours.hours()),
        })
    };
    let skipped = |hours: i64, reason, detail: &str| WorkflowSkippedOccurrence {
        due_at: at(-hours.hours()),
        reason,
        detail: detail.into(),
        run_id: None,
    };
    let question = json!({"question": "What should we look at first today?"});
    use WorkflowSkipReason::{Missed, Overlap, Refused};
    WorkflowTriggersSnapshot {
        revision: 10,
        triggers: vec![
            WorkflowTrigger {
                last_run: ran("run-6", 15),
                ..trigger(
                    "nightly",
                    "Nightly check",
                    "custom/nightly-check",
                    2,
                    daily("23:00", None),
                )
            },
            WorkflowTrigger {
                input: input(&question),
                last_run: ran("run-1", 24),
                skipped: vec![
                    WorkflowSkippedOccurrence {
                        run_id: Some(WorkflowRunId("run-1".into())),
                        ..skipped(1, Overlap, "The run before it still waits for a decision.")
                    },
                    skipped(73, Missed, "tern was not running workflows at this time."),
                    skipped(
                        97,
                        Refused,
                        "tern cannot run codex, which the input firstModel names.",
                    ),
                ],
                ..trigger(
                    "answers",
                    "Morning question",
                    "second-opinion",
                    1,
                    daily("09:00", Some(vec![1, 2, 3, 4, 5])),
                )
            },
            WorkflowTrigger {
                enabled: false,
                next_at: None,
                ..trigger(
                    "notes",
                    "Release notes",
                    "custom/release-notes",
                    2,
                    Schedule::Interval {
                        every_ms: 6 * 3_600_000,
                    },
                )
            },
            WorkflowTrigger {
                retired: true,
                ..trigger(
                    "report",
                    "Old report",
                    "custom/older-report",
                    1,
                    daily("08:30", Some(vec![1])),
                )
            },
        ],
        time_zone: "Asia/Seoul".into(),
    }
}

fn agent(model: &str) -> Value {
    json!({"instanceId": "codex", "model": model})
}

/// What each of the workflows takes, with `words` in place of what is in it.
fn input(words: &Value) -> serde_json::Map<String, Value> {
    let mut input = json!({"project": PROJECT, "fixer": agent("gpt-5")});
    if let (Some(input), Some(words)) = (input.as_object_mut(), words.as_object()) {
        input.extend(words.clone());
    }
    input.as_object().cloned().unwrap_or_default()
}

/// What the server makes of a schedule that is saved, in place of the `saved`
/// one it changes.
fn save(
    input: &WorkflowTriggerSaveInput,
    saved: Option<&WorkflowTrigger>,
    now: Timestamp,
) -> WorkflowTrigger {
    let input = input.clone();
    WorkflowTrigger {
        trigger_id: input.trigger_id,
        configuration_version: input.configuration_version.unwrap_or(0) + 1,
        workflow: input.workflow,
        version: input.version,
        title: input.title.unwrap_or_else(|| "tern".into()),
        input: input.input,
        subject: None,
        schedule: input.schedule,
        github: input.github,
        enabled: input.enabled,
        retired: false,
        next_at: input.enabled.then(|| (now + 5.hours()).to_string()),
        last_run: saved.and_then(|saved| saved.last_run.clone()),
        skipped: saved.map_or_else(Vec::new, |saved| saved.skipped.clone()),
        created_at: saved.map_or_else(|| now.to_string(), |saved| saved.created_at.clone()),
        updated_at: now.to_string(),
    }
}

/// Carries out a command on a schedule as the server would, and says what it
/// did. `None` for another command.
pub fn take_schedule_command(
    workflows: &mut Workflows,
    id: CommandId,
    now: Timestamp,
) -> Option<Done> {
    let sent = workflows.commands().iter().find(|sent| sent.id() == id);
    let command = sent?.command().clone();
    let saved = workflows.trigger(command.trigger()?);
    let done = match &command {
        Command::SaveTrigger(input) => Done::Scheduled(Box::new(save(input, saved, now))),
        Command::SwitchTrigger(input) => Done::Scheduled(Box::new(WorkflowTrigger {
            enabled: input.enabled,
            configuration_version: saved?.configuration_version + 1,
            next_at: input.enabled.then(|| (now + 5.hours()).to_string()),
            ..saved?.clone()
        })),
        Command::DeleteTrigger(_) => Done::Unscheduled,
        _ => return None,
    };
    workflows.finish(Answer {
        command: id,
        result: Ok(done),
    })
}
