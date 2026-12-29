//! What the app's sidebar lists of a server's runs, beside its threads: those
//! that need a person, those under way and the last that ended, each with the
//! threads its agent steps work in. The Workflows page's own list
//! ([`crate::entries`]) is made of the same runs.
//!
//! The thread lists leave these threads out (`ThreadLineage::is_listed`), so
//! one is found by its run. An agent that asks for something in one of them is
//! no question of the run's, and shows on no other list: here its run counts
//! among those that need a person.

use std::collections::HashMap;

use tern_core::waits_on_background_work;
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::shell::{ShellThreadStatus, ThreadShell, WorkflowOrigin};

use super::state::{Standing, Workflows};
use super::steps::StepState;
use super::{Filter, Group, Listed, State, in_group};

/// How many of the runs that ended it lists beside the pinned ones. The
/// Workflows page has them all.
pub const RECENT: usize = 10;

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
#[derive(Debug, Default)]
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

/// The runs that need a person, those under way, then the last [`RECENT`] that
/// ended and every pinned one that did, in each the pinned ones first, then the
/// last to change. `threads` are all of the server's.
pub fn runs<'a>(workflows: &'a Workflows, threads: &'a [ThreadShell]) -> Vec<SidebarRun<'a>> {
    let mut runs: Vec<_> = with_threads(workflows, threads).collect();
    runs.sort_by(|one, other| {
        let groups = one.group().cmp(&other.group());
        groups.then_with(|| in_group(one.listed.run, other.listed.run))
    });
    let stay = runs
        .iter()
        .filter(|run| run.group() != Group::Ended || run.listed.run.pinned_at.is_some());
    runs.truncate(stay.count() + RECENT);
    runs
}

/// How many of the runs go on now. None on a server that did not say so on this
/// connection.
pub fn live(workflows: &Workflows, threads: &[ThreadShell]) -> Live {
    if *workflows.standing() != Standing::Loaded {
        return Live::default();
    }
    let mut live = Live::default();
    for run in runs(workflows, threads) {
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

/// Those of `threads` that work for a run of this server, each with the run.
fn step_threads<'a>(
    workflows: &Workflows,
    threads: &'a [ThreadShell],
) -> impl Iterator<Item = (&'a WorkflowOrigin, StepThread<'a>)> {
    let here = |origin: &WorkflowOrigin| {
        let environment = workflows.environment();
        environment.is_none_or(|here| here == origin.environment_id)
    };
    threads.iter().filter_map(move |thread| {
        let origin = thread.workflow_run.as_ref().filter(|origin| here(origin))?;
        let gone = thread.archived_at.is_some() || thread.deleted_at.is_some();
        let state = state(thread);
        let step = origin.step.as_str();
        (!gone).then_some((
            origin,
            StepThread {
                thread,
                step,
                state,
            },
        ))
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
