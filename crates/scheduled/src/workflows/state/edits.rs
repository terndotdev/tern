//! What a person makes of a run itself: they pin it over the others, call it
//! something else, or delete it once it has ended. Muting one is the app's own
//! (`tern_notifications`), and the server knows nothing of it.

use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{
    WorkflowPinInput, WorkflowRenameInput, WorkflowRun, WorkflowRunRef, WorkflowRunsSnapshot,
};

use super::Workflows;
use crate::workflows::{Command, has_ended};

impl Workflows {
    /// Whether the server can pin, rename and delete runs, which an older one
    /// cannot.
    pub fn edits_runs(&self) -> bool {
        self.edits_runs
    }

    /// The command that pins `run`, or unpins it. `None` when it is so already.
    pub fn pin(&self, run: &WorkflowRunId, pinned: bool) -> Option<Command> {
        let run = self.editable(run)?;
        (run.pinned_at.is_some() != pinned).then(|| {
            Command::Pin(WorkflowPinInput {
                run_id: run.run_id.clone(),
                pinned,
            })
        })
    }

    /// The command that calls `run` by `title`, or by the title it was started
    /// with when that is empty. `None` when it goes by that already.
    pub fn rename(&self, run: &WorkflowRunId, title: &str) -> Option<Command> {
        let run = self.editable(run)?;
        let title = title.trim();
        let changes = match title.is_empty() {
            true => run.started_title.is_some(),
            false => title != run.title,
        };
        changes.then(|| {
            Command::Rename(WorkflowRenameInput {
                run_id: run.run_id.clone(),
                title: title.to_owned(),
            })
        })
    }

    /// The command that deletes `run`, which has to have ended.
    pub fn delete(&self, run: &WorkflowRunId) -> Option<Command> {
        let run = self.editable(run).filter(|run| has_ended(run))?;
        Some(Command::Delete(WorkflowRunRef {
            run_id: run.run_id.clone(),
        }))
    }

    fn editable(&self, run: &WorkflowRunId) -> Option<&WorkflowRun> {
        self.run(run).filter(|_| self.edits_runs)
    }

    /// Lets go of what else was asked of the run that `command` deleted.
    pub(super) fn deleted(&mut self, command: &Command) {
        let run = command.run();
        self.commands.retain(|sent| sent.command.run() != run);
    }

    /// Whether `now` says that a run which had ended was changed, and does not
    /// have the open one, so that this may be it: the server need not say so of
    /// one it was done following. One that is being deleted from here is left
    /// alone, since the answer says what became of it.
    pub(super) fn may_have_changed_open(&self, now: &WorkflowRunsSnapshot) -> bool {
        let (Some(open), Some(held)) = (self.open_id(), &self.runs) else {
            return false;
        };
        now.history_revision > held.history_revision
            && !now.runs.iter().any(|run| run.run_id == *open)
            && !self.commands_on(open).any(|sent| {
                sent.failure().is_none() && matches!(sent.command(), Command::Delete(_))
            })
    }

    /// The open run, if it is to be asked for again. It is once.
    pub(crate) fn take_recheck(&mut self) -> Option<WorkflowRunId> {
        let recheck = std::mem::take(&mut self.recheck_open);
        self.open_id().filter(|_| recheck).cloned()
    }
}

#[cfg(test)]
mod tests;
