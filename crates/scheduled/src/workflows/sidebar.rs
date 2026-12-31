//! A server's runs as the list of them has them ([`crate::entries`]), each with
//! the threads its agent steps work in, what of the list is folded, and how many
//! runs go on.
//!
//! The thread lists leave these threads out (`ThreadLineage::is_listed`), so
//! one is found by its run. An agent that asks for something in one of them is
//! no question of the run's, and shows on no other list: here its run counts
//! among those that need a person. A subagent of such an agent is none of these
//! threads ([`step_of`]). It is found in the thread it works for.

use std::collections::{HashMap, HashSet};

use tern_core::waits_on_background_work;
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::shell::{ShellThreadStatus, ThreadShell, WorkflowOrigin};
use tern_protocol::workflow::WorkflowRunStatus;

use super::state::{Standing, Workflows};
use super::steps::StepState;
use super::{Filter, Group, Listed, State, step_of};

/// How many runs go on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Live {
    pub needs_you: usize,
    pub running: usize,
}

/// A thread that an agent step of a run works in.
#[derive(Debug, Clone, PartialEq)]
pub struct StepThread<'a> {
    pub thread: &'a ThreadShell,
    /// The step's name in the run's plan.
    pub step: &'a str,
    /// How far the thread is, in the words of a step.
    pub state: StepState,
}

/// A run with the threads of its steps, the first made first.
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarRun<'a> {
    pub listed: Listed<'a>,
    pub threads: Vec<StepThread<'a>>,
}

impl SidebarRun<'_> {
    pub fn id(&self) -> &WorkflowRunId {
        &self.listed.run.run_id
    }

    /// Whether the run goes on, and one of its agents asks a person something.
    fn agent_asks(&self) -> bool {
        let mut threads = self.threads.iter();
        self.listed.group() == Group::Running
            && threads.any(|thread| thread.state == StepState::NeedsYou)
    }

    pub fn group(&self) -> Group {
        match self.agent_asks() {
            true => Group::NeedsYou,
            false => self.listed.group(),
        }
    }

    pub fn state(&self) -> State {
        match self.agent_asks() {
            true => State::NeedsYou,
            false => self.listed.state(),
        }
    }

    /// Whether the run is held back by the failure of the thread in `failed`. It
    /// pauses on one and starts nothing more until it is resumed, which has the
    /// step tried again: in the same thread, or by another agent in a new one.
    fn waits_on_failure(&self, failed: &StepThread) -> bool {
        let run = self.listed.run;
        if run.status != WorkflowRunStatus::Paused {
            return false;
        }
        let Some(failed_at) = &failed.thread.latest_run_completed_at else {
            return true;
        };
        // What failed in the thread of a step that is done is a later step, which
        // went on in it. Another agent's thread for that one has its own name.
        let done = !run.current_steps.iter().any(|step| step == failed.step);
        // The thread of a step beside this one can be made after it failed, too.
        !self.threads.iter().any(|other| {
            other.thread.created_at > *failed_at && (done || other.step == failed.step)
        })
    }

    /// Whether its threads show: as the user left it, else while it goes on or
    /// the thread on screen, `shown`, is one of them.
    pub fn is_open(&self, folds: &Folds, shown: Option<&ThreadId>) -> bool {
        folds
            .left(&Fold::Run(self.id().clone()))
            .unwrap_or_else(|| {
                let mut threads = self.threads.iter();
                self.group() != Group::Ended || threads.any(|row| Some(&row.thread.id) == shown)
            })
    }
}

/// A part of the list that the user folds.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Fold {
    /// What goes on in a project, by the key that the thread list has for it.
    Project(String),
    /// What goes on in none of its projects.
    NoProject,
    Schedules,
    /// What ended.
    Ended,
    /// The threads of a run's steps.
    Run(WorkflowRunId),
}

/// What of the list the user showed or hid.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Folds(HashMap<Fold, bool>);

impl Folds {
    /// Shows what is in `fold`, or hides it.
    pub fn set(&mut self, fold: Fold, open: bool) {
        self.0.insert(fold, open);
    }

    fn left(&self, fold: &Fold) -> Option<bool> {
        self.0.get(fold).copied()
    }

    /// Whether what is in `fold` shows, but for a run's threads
    /// ([`SidebarRun::is_open`]): as the user left it, else what goes on does.
    pub fn is_open(&self, fold: &Fold) -> bool {
        let goes_on = matches!(fold, Fold::Project(_) | Fold::NoProject);
        self.left(fold).unwrap_or(goes_on)
    }
}

/// Every run with its threads among `threads`, which are all of the server's.
pub fn with_threads<'a>(
    workflows: &'a Workflows,
    threads: &'a [ThreadShell],
) -> impl Iterator<Item = SidebarRun<'a>> {
    let mut of_runs: HashMap<&WorkflowRunId, Vec<StepThread<'a>>> = HashMap::new();
    for (origin, thread) in step_threads(workflows, threads) {
        of_runs.entry(&origin.run_id).or_default().push(thread);
    }
    let listed = workflows.list(Filter::All).into_iter();
    listed.map(move |listed| {
        let threads = of_runs.remove(&listed.run.run_id);
        let threads = in_order(threads.unwrap_or_default());
        SidebarRun { listed, threads }
    })
}

/// How many of the runs go on now. None on a server that did not say so on this
/// connection.
pub fn live(workflows: &Workflows, threads: &[ThreadShell]) -> Live {
    if *workflows.standing() != Standing::Loaded {
        return Live::default();
    }
    let mut live = Live::default();
    for run in with_threads(workflows, threads) {
        match run.group() {
            Group::NeedsYou => live.needs_you += 1,
            Group::Running => live.running += 1,
            Group::Ended => {}
        }
    }
    live
}

/// `run` with its threads. `None` for one the server did not send.
pub fn run<'a>(
    workflows: &'a Workflows,
    run: &WorkflowRunId,
    threads: &'a [ThreadShell],
) -> Option<SidebarRun<'a>> {
    Some(SidebarRun {
        listed: workflows.listed(run)?,
        threads: threads_of(workflows, run, threads),
    })
}

/// The threads among `threads` that the steps of `run` work in, the first made
/// first. There may be some of a run the server did not send, which ended long
/// ago.
pub fn threads_of<'a>(
    workflows: &Workflows,
    run: &WorkflowRunId,
    threads: &'a [ThreadShell],
) -> Vec<StepThread<'a>> {
    let threads = step_threads(workflows, threads);
    let of_run = threads.filter(|(origin, _)| origin.run_id == *run);
    in_order(of_run.map(|(_, thread)| thread).collect())
}

/// The threads among `threads` that can be deleted with `run`: those of its steps
/// and of their agents' subagents, the first made first. A subagent's is in no
/// list and is not deleted with the thread it works for, so nothing would lead
/// to one that is left.
pub fn deletable_threads(
    workflows: &Workflows,
    run: &WorkflowRunId,
    threads: &[ThreadShell],
) -> Vec<ThreadId> {
    let threads = run_threads(workflows, threads);
    let mut of_run: Vec<_> = threads
        .filter(|(origin, _)| origin.run_id == *run)
        .map(|(_, thread)| thread)
        .collect();
    of_run.sort_by(|one, other| one.created_at.cmp(&other.created_at));
    of_run.into_iter().map(|thread| thread.id.clone()).collect()
}

/// The threads that say how the agents of the runs that go on stand, as on the
/// row of an issue they work on. Nobody can settle one, so none is here for good:
/// it goes once its run has ended, and a failure once the run is past it. Of a
/// run the server has not told of, or failed to, there are none.
pub fn current_threads(workflows: &Workflows, threads: &[ThreadShell]) -> HashSet<ThreadId> {
    if matches!(workflows.standing(), Standing::Failed(_)) {
        return HashSet::new();
    }
    let mut current = HashSet::new();
    for run in with_threads(workflows, threads) {
        if run.listed.group() == Group::Ended {
            continue;
        }
        let rows = run.threads.iter();
        let rows = rows.filter(|row| row.state != StepState::Failed || run.waits_on_failure(row));
        current.extend(rows.map(|row| row.thread.id.clone()));
    }
    current
}

/// Those of `threads` that a step of a run of this server works in, each with
/// the run.
fn step_threads<'a>(
    workflows: &Workflows,
    threads: &'a [ThreadShell],
) -> impl Iterator<Item = (&'a WorkflowOrigin, StepThread<'a>)> {
    let steps = run_threads(workflows, threads).filter(|(_, thread)| step_of(thread).is_some());
    steps.map(|(origin, thread)| {
        let step = StepThread {
            thread,
            step: &origin.step,
            state: state(thread),
        };
        (origin, step)
    })
}

/// Those of `threads` that name a run of this server, each with the run: the
/// threads of its steps and of their agents' subagents.
fn run_threads<'a>(
    workflows: &Workflows,
    threads: &'a [ThreadShell],
) -> impl Iterator<Item = (&'a WorkflowOrigin, &'a ThreadShell)> {
    let here = |origin: &WorkflowOrigin| {
        let environment = workflows.environment();
        environment.is_none_or(|here| here == origin.environment_id)
    };
    threads.iter().filter_map(move |thread| {
        let origin = thread.workflow_run.as_ref().filter(|origin| here(origin))?;
        let gone = thread.archived_at.is_some() || thread.deleted_at.is_some();
        (!gone).then_some((origin, thread))
    })
}

fn in_order(mut threads: Vec<StepThread<'_>>) -> Vec<StepThread<'_>> {
    threads.sort_by(|one, other| one.thread.created_at.cmp(&other.thread.created_at));
    threads
}

/// How far `thread` is. What its step came to is for the run to say: an answer
/// the workflow cannot use fails the step of a thread that is done.
fn state(thread: &ThreadShell) -> StepState {
    if thread.pending_runtime_request.is_some() {
        return StepState::NeedsYou;
    }
    match thread.status {
        ShellThreadStatus::Preparing | ShellThreadStatus::Starting | ShellThreadStatus::Running => {
            StepState::Working
        }
        ShellThreadStatus::Queued => StepState::Queued,
        ShellThreadStatus::Waiting => StepState::Waiting,
        ShellThreadStatus::Failed => StepState::Failed,
        // The turn ended, but the thread goes on once what it left does.
        _ if waits_on_background_work(thread) => StepState::Waiting,
        ShellThreadStatus::Idle => StepState::Pending,
        ShellThreadStatus::Completed => StepState::Completed,
        ShellThreadStatus::Interrupted
        | ShellThreadStatus::Cancelled
        | ShellThreadStatus::RolledBack => StepState::Ended,
        ShellThreadStatus::Unknown => StepState::Unknown,
    }
}

#[cfg(test)]
mod tests;
