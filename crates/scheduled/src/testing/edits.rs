//! A server that pins, renames and deletes runs.

use jiff::Timestamp;
use tern_core::server_events::WorkflowEvent;
use tern_protocol::workflow::WorkflowRun;

use super::answer_workflow_command;
use crate::workflows::state::{CommandId, Workflows};
use crate::workflows::{Command, Done};

/// Does what the command `id` asks to make of a run, and sends the runs as they
/// are then. `None` for a command that is about something else.
pub fn take_run_edit(workflows: &mut Workflows, id: CommandId, now: Timestamp) -> Option<Done> {
    let mut commands = workflows.commands().iter();
    let command = commands.find(|sent| sent.id() == id)?.command().clone();
    let mut sent = workflows.sent_runs()?.clone();
    sent.revision += 1;
    sent.history_revision = sent.revision;
    let run = command.run()?;
    let held = sent.runs.iter_mut().find(|held| held.run_id == *run)?;
    let done = match &command {
        Command::Pin(input) => {
            held.pinned_at = input.pinned.then(|| now.to_string());
            Done::Edited
        }
        Command::Rename(input) => {
            rename(held, &input.title);
            Done::Edited
        }
        Command::Delete(_) => {
            sent.runs.retain(|held| held.run_id != *run);
            Done::Deleted
        }
        _ => return None,
    };
    workflows.receive(WorkflowEvent::Runs(Box::new(sent)));
    answer_workflow_command(workflows, id, Ok(done))
}

fn rename(run: &mut WorkflowRun, title: &str) {
    let started = run.started_title.take();
    let started = started.unwrap_or_else(|| run.title.clone());
    run.title = match title {
        "" => started.clone(),
        title => title.to_owned(),
    };
    run.started_title = Some(started).filter(|started| *started != run.title);
}
