//! What a server said of its workflows, and what the user asked of them.
//!
//! - What a connection brought stays when it is lost, marked stale, until
//!   the next one brings it again. A server that is another one now, or has
//!   no workflows any more, takes it all away.
//! - Of two reads the one with the higher revision counts, whichever came
//!   last (`tern_protocol::workflow::supersedes`).
//! - A command is on its way until the server answers. One that failed stays
//!   until the user sends it again or puts it away, and no command is ever
//!   sent again by itself.
//! - What a person writes for a question, and how the open run's questions
//!   end, are kept in [`decisions`], and the agent they pick for one of its
//!   steps in [`agents`]. What they make of a run itself is in [`edits`]. The
//!   workflows there are to start are in
//!   [`library`], and what starts them by itself in [`schedules`].

use std::collections::{HashMap, HashSet};

use tern_backend::{ConnectionStatus, WorkflowEvent};
use tern_protocol::ids::{WorkflowQuestionId, WorkflowRunId};
use tern_protocol::server::ServerConfig;
use tern_protocol::workflow::{
    WorkflowHistoryCursor, WorkflowQuestion, WorkflowRun, WorkflowRunDetail, WorkflowRunsSnapshot,
    WorkflowStepStatus, WorkflowTemplate, WorkflowTriggersSnapshot, supersedes,
};

use super::older::{Older, OlderPage, PageId};
use super::server::Answer;
use super::{Command, Done, Failure, Filter, Group, Listed, has_ended, in_group};

use agents::{AgentEdit, Missed};
use decisions::{Asked, Draft};
use library::Library;

pub mod agents;
pub mod decisions;
pub mod edits;
pub mod library;
pub mod schedules;

/// Where tern stands with a server's workflows.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Standing {
    /// The runs have not come on this connection yet.
    #[default]
    Loading,
    /// The server has no workflows, as an older one.
    Unsupported,
    Loaded,
    /// There is no connection. The backend keeps trying.
    Disconnected,
    /// The connection is up, but the server did not send its runs, or none
    /// tern can read. [`super::server::reload`] asks again.
    Failed(Failure),
}

impl Standing {
    /// Takes in how the connection to the server is.
    pub(crate) fn follow(&mut self, status: &ConnectionStatus) {
        *self = match status {
            // Trying again after a loss brings nothing back yet. A connection
            // that moved elsewhere comes here without having been lost.
            ConnectionStatus::Connecting if *self == Self::Disconnected => return,
            ConnectionStatus::Connecting | ConnectionStatus::Connected => Self::Loading,
            ConnectionStatus::Disconnected(_)
            | ConnectionStatus::Unauthorized
            | ConnectionStatus::Unencrypted => Self::Disconnected,
        };
    }
}

/// What a server sends whole each time it changes, and where tern stands with
/// it.
#[derive(Debug)]
pub struct Followed<T> {
    standing: Standing,
    held: Option<T>,
}

impl<T> Default for Followed<T> {
    fn default() -> Self {
        Self {
            standing: Standing::default(),
            held: None,
        }
    }
}

impl<T> Followed<T> {
    pub fn standing(&self) -> &Standing {
        &self.standing
    }

    /// What came last, if anything did.
    pub fn held(&self) -> Option<&T> {
        self.held.as_ref()
    }

    /// Whether it is as the server has it now.
    pub fn is_current(&self) -> bool {
        self.standing == Standing::Loaded
    }

    /// Whether there is some from before that may have changed since.
    pub fn is_stale(&self) -> bool {
        self.held.is_some() && !self.is_current()
    }

    fn failed(&mut self, failure: Failure) {
        self.standing = Standing::Failed(failure);
    }

    /// Whether to ask for it again. It stays as it is until it comes.
    fn reload(&mut self) -> bool {
        match self.standing {
            Standing::Failed(_) => self.standing = Standing::Loading,
            Standing::Loaded => {}
            // It comes by itself, or there is no one to ask.
            _ => return false,
        }
        true
    }

    /// Takes in what the server `sent`, unless it read what is held later.
    /// `false` when it did.
    fn receive(&mut self, sent: T, revision: impl Fn(&T) -> u64) -> bool {
        let newer = supersedes(revision(&sent), self.held.as_ref().map(&revision));
        if newer {
            self.standing = Standing::Loaded;
            self.held = Some(sent);
        }
        newer
    }
}

/// The run on screen.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenRun {
    id: WorkflowRunId,
    /// The step that is picked in it, by name, also before `detail` has it.
    step: Option<String>,
    detail: Option<WorkflowRunDetail>,
    /// Whether `detail` came on the connection that is up.
    fresh: bool,
    failure: Option<Failure>,
    /// What it asked since it was opened, the first asked first.
    asked: Vec<Asked>,
    /// Another agent for `step`, while the user picks one.
    agent_edit: Option<AgentEdit>,
    /// Why `step` kept its agent.
    missed: Option<Missed>,
}

impl OpenRun {
    fn new(id: WorkflowRunId) -> Self {
        Self {
            id,
            step: None,
            detail: None,
            fresh: false,
            failure: None,
            asked: Vec::new(),
            agent_edit: None,
            missed: None,
        }
    }

    pub fn id(&self) -> &WorkflowRunId {
        &self.id
    }

    /// The step that is picked, by name.
    pub fn step(&self) -> Option<&str> {
        self.step.as_deref()
    }

    /// Its plan and steps, once the server sent them.
    pub fn detail(&self) -> Option<&WorkflowRunDetail> {
        self.detail.as_ref()
    }

    /// Whether the run may have changed since [`Self::detail`]. One that has
    /// ended can too: a person removes the worktrees it left.
    pub fn is_stale(&self) -> bool {
        self.detail.is_some() && !self.fresh
    }

    /// Why the server does not send it, while the connection is up.
    /// Opening it again asks again.
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }
}

/// Names a command among those of its server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CommandId(u64);

/// A command that is on its way, or that failed.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    id: CommandId,
    command: Command,
    failure: Option<Failure>,
}

impl Sent {
    pub fn id(&self) -> CommandId {
        self.id
    }

    pub fn command(&self) -> &Command {
        &self.command
    }

    /// Why it was not done, or may not have been. `None` while the server
    /// has not answered.
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }
}

/// One server's workflows.
#[derive(Debug, Default)]
pub struct Workflows {
    standing: Standing,
    /// The environment all of this is from.
    environment: Option<String>,
    /// Whether the server can pin, rename and delete runs.
    edits_runs: bool,
    runs: Option<WorkflowRunsSnapshot>,
    /// The runs that ended before those of `runs`.
    older: Older,
    open: Option<OpenRun>,
    /// Whether to ask for the open run again, which a person may have changed or
    /// deleted once it had ended.
    recheck_open: bool,
    /// `None` on a server that keeps no definitions.
    library: Option<Library>,
    /// The schedules that start workflows, on a server that keeps definitions.
    schedules: Option<Followed<WorkflowTriggersSnapshot>>,
    /// The questions the server said are decided, while `runs` still has
    /// them.
    settled: HashSet<WorkflowQuestionId>,
    /// What the user writes for the questions that are open.
    drafts: HashMap<WorkflowQuestionId, Draft>,
    commands: Vec<Sent>,
    /// The number of the last command.
    last_command: u64,
}

impl Workflows {
    /// Takes in how the connection to the server is.
    pub fn status(&mut self, status: &ConnectionStatus) {
        self.standing.follow(status);
        if let Some(library) = &mut self.library {
            library.status(status);
        }
        if let Some(schedules) = &mut self.schedules {
            schedules.standing.follow(status);
        }
        if let Some(open) = &mut self.open {
            open.fresh = false;
            open.failure = None;
        }
        if *status != ConnectionStatus::Connected {
            // Their answers can no longer come. One that did come and is
            // still to be taken in replaces this.
            for sent in &mut self.commands {
                sent.failure.get_or_insert(Failure::Unanswered);
            }
        }
    }

    /// Takes in what the server is and can do, as it says on each
    /// connection.
    pub fn config(&mut self, config: &ServerConfig) {
        let environment = config
            .environment
            .as_ref()
            .map(|environment| &environment.environment_id);
        if self.environment.is_some() && self.environment.as_ref() != environment {
            self.forget();
        }
        self.environment = environment.cloned();
        self.edits_runs = config.supports_workflow_run_editing();
        if !config.supports_workflows() {
            self.forget();
            self.standing = Standing::Unsupported;
        }
        if config.supports_workflow_definitions() {
            self.library.get_or_insert_default();
            self.schedules.get_or_insert_default();
        } else {
            self.library = None;
            self.schedules = None;
        }
    }

    /// Lets go of what a server said and was asked. The run that is open
    /// stays so, and the server says whether it has it.
    fn forget(&mut self) {
        self.runs = None;
        self.older.forget();
        self.settled.clear();
        self.drafts.clear();
        self.commands.clear();
        self.library = None;
        self.schedules = None;
        if let Some(open) = &mut self.open {
            *open = OpenRun {
                step: open.step.take(),
                ..OpenRun::new(open.id.clone())
            };
        }
    }

    /// Takes in what the server sent.
    pub fn receive(&mut self, event: WorkflowEvent) {
        match event {
            WorkflowEvent::Runs(runs) => self.receive_runs(*runs),
            WorkflowEvent::RunsFailed(error) => {
                self.standing = Standing::Failed(Failure::said(&error));
            }
            WorkflowEvent::Run(detail) => {
                if let Some(open) = self.open_as(&detail.run.run_id)
                    && supersedes(detail.revision, open.detail().map(|held| held.revision))
                {
                    open.detail = Some(*detail);
                    open.fresh = true;
                    open.failure = None;
                    self.follow_workers();
                    self.follow_agents();
                }
            }
            WorkflowEvent::RunFailed(run, error) => {
                if let Some(open) = self.open_as(&run) {
                    let failure = Failure::said(&error);
                    if failure.is_not_found() {
                        // There is nothing left of it to show.
                        open.detail = None;
                    }
                    open.fresh = false;
                    open.failure = Some(failure);
                }
            }
            WorkflowEvent::Definitions(definitions) => self.receive_definitions(*definitions),
            WorkflowEvent::DefinitionsFailed(error) => {
                if let Some(library) = &mut self.library {
                    library.failed(Failure::said(&error));
                }
            }
            WorkflowEvent::Triggers(triggers) => self.receive_triggers(*triggers),
            WorkflowEvent::TriggersFailed(error) => {
                if let Some(schedules) = &mut self.schedules {
                    schedules.failed(Failure::said(&error));
                }
            }
        }
    }

    fn receive_runs(&mut self, runs: WorkflowRunsSnapshot) {
        if !supersedes(runs.revision, self.runs.as_ref().map(|held| held.revision)) {
            return;
        }
        self.settled.retain(|settled| {
            runs.questions
                .iter()
                .any(|question| question.question_id == *settled)
        });
        self.older.follow(self.runs.as_ref(), &runs);
        self.recheck_open |= self.may_have_changed_open(&runs);
        self.runs = Some(runs);
        self.standing = Standing::Loaded;
        self.follow_questions();
    }

    /// The open run, if it is `run`. The last one's can still be on the way.
    fn open_as(&mut self, run: &WorkflowRunId) -> Option<&mut OpenRun> {
        self.open.as_mut().filter(|open| open.id == *run)
    }

    pub fn standing(&self) -> &Standing {
        &self.standing
    }

    /// The environment the runs are of, once the server said which it is.
    pub fn environment(&self) -> Option<&str> {
        self.environment.as_deref()
    }

    /// Whether the server said which runs it has, if any.
    pub fn has_runs(&self) -> bool {
        self.runs.is_some()
    }

    /// Whether there are runs from before that may have changed since.
    pub fn is_stale(&self) -> bool {
        self.runs.is_some() && self.standing != Standing::Loaded
    }

    /// The templates a run can be started from.
    pub fn templates(&self) -> &[WorkflowTemplate] {
        self.runs.as_ref().map_or(&[], |runs| &runs.workflows)
    }

    /// The runs that ended before those the server sends by itself.
    pub fn older(&self) -> &Older {
        &self.older
    }

    /// The runs as the server sent them last, for a fake one to go on from.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn sent_runs(&self) -> Option<&WorkflowRunsSnapshot> {
        self.runs.as_ref()
    }

    /// Every run tern has, those of the server before the older ones.
    fn runs(&self) -> impl Iterator<Item = &WorkflowRun> {
        self.runs
            .iter()
            .flat_map(|runs| &runs.runs)
            .chain(self.older.runs())
    }

    /// The run on screen, if one is.
    pub fn open_run(&self) -> Option<&OpenRun> {
        self.open.as_ref()
    }

    fn open_id(&self) -> Option<&WorkflowRunId> {
        self.open.as_ref().map(OpenRun::id)
    }

    /// The detail of the open run, if it was read after the runs were.
    fn newer_detail(&self) -> Option<&WorkflowRunDetail> {
        let runs = self.runs.as_ref().map(|runs| runs.revision);
        let detail = self.open.as_ref()?.detail()?;
        (Some(detail.revision) > runs).then_some(detail)
    }

    /// `run` as it was read last: among the runs, or with its steps.
    pub fn run(&self, run: &WorkflowRunId) -> Option<&WorkflowRun> {
        match self.runs().find(|listed| listed.run_id == *run) {
            Some(listed) => Some(self.latest(listed)),
            None => {
                let detail = self.open.as_ref()?.detail()?;
                (detail.run.run_id == *run).then_some(&detail.run)
            }
        }
    }

    /// One of the runs as it was read last.
    fn latest<'a>(&'a self, listed: &'a WorkflowRun) -> &'a WorkflowRun {
        self.newer_detail()
            .map(|detail| &detail.run)
            .filter(|run| run.run_id == listed.run_id)
            .unwrap_or(listed)
    }

    /// `run` as it was read last, with the questions open on it.
    pub fn listed(&self, run: &WorkflowRunId) -> Option<Listed<'_>> {
        let run = self.run(run)?;
        let asked = self.questions();
        Some(Listed {
            run,
            questions: asked.filter(|asked| asked.run_id == run.run_id).collect(),
        })
    }

    /// The runs `filter` shows: those that need a person, those under way,
    /// then those that ended, in each the pinned ones first, then the last to
    /// change.
    pub fn list(&self, filter: Filter) -> Vec<Listed<'_>> {
        let questions: Vec<&WorkflowQuestion> = self.questions().collect();
        let mut listed: Vec<(Group, Listed<'_>)> = self
            .runs()
            .map(|run| {
                let run = self.latest(run);
                let asked = questions.iter().copied();
                let listed = Listed {
                    run,
                    questions: asked.filter(|asked| asked.run_id == run.run_id).collect(),
                };
                (listed.group(), listed)
            })
            .filter(|(group, _)| filter.shows(*group))
            .collect();
        listed.sort_by(|(group, a), (other, b)| {
            group.cmp(other).then_with(|| in_group(a.run, b.run))
        });
        listed.into_iter().map(|(_, listed)| listed).collect()
    }

    /// The filter a list opens with, as upstream's: what needs a person, else
    /// what is under way, else every run. With a run open, the first of those
    /// that shows it.
    pub fn opening_filter(&self) -> Filter {
        let opening = |filter: &Filter| match &self.open {
            Some(open) => self
                .listed(&open.id)
                .is_some_and(|listed| filter.shows(listed.group())),
            None => !self.list(*filter).is_empty(),
        };
        [Filter::NeedsYou, Filter::Running]
            .into_iter()
            .find(opening)
            .unwrap_or(Filter::All)
    }

    /// The questions still open on all runs, the first asked first.
    pub fn questions(&self) -> impl Iterator<Item = &WorkflowQuestion> {
        self.runs
            .iter()
            .flat_map(|runs| &runs.questions)
            .filter(|question| !self.is_decided(question))
    }

    /// Whether `question` is decided, though the runs still have it: the
    /// server said so in an answer, or in a later read of the open run.
    fn is_decided(&self, question: &WorkflowQuestion) -> bool {
        self.settled.contains(&question.question_id)
            || self.newer_detail().is_some_and(|detail| {
                detail.run.run_id == question.run_id
                    && (has_ended(&detail.run)
                        || detail.steps.iter().any(|step| {
                            step.name == question.name
                                && step.status == WorkflowStepStatus::Completed
                        }))
            })
    }

    /// The commands on their way and those that failed, the oldest first.
    pub fn commands(&self) -> &[Sent] {
        &self.commands
    }

    /// Those of [`Self::commands`] that are about `run`.
    pub fn commands_on(&self, run: &WorkflowRunId) -> impl Iterator<Item = &Sent> {
        self.commands
            .iter()
            .filter(move |sent| sent.command.run() == Some(run))
    }

    /// Whether a decision on `question` is on its way.
    pub fn is_deciding(&self, question: &WorkflowQuestionId) -> bool {
        self.commands
            .iter()
            .any(|sent| sent.failure.is_none() && sent.command.question() == Some(question))
    }

    /// Puts a command that failed away. One on its way stays.
    pub fn dismiss(&mut self, command: CommandId) {
        self.commands
            .retain(|sent| sent.id != command || sent.failure.is_none());
    }

    /// Takes in how the server answered a command, and says what it did.
    /// `None` when it failed, or was forgotten with its server.
    pub fn finish(&mut self, answer: Answer) -> Option<Done> {
        let index = self
            .commands
            .iter()
            .position(|sent| sent.id == answer.command)?;
        match answer.result {
            Ok(done) => {
                let sent = self.commands.remove(index);
                self.settle(&sent.command, done == Done::Cancelled);
                match &done {
                    Done::Decided(decision) => self.record(&sent.command, decision, true),
                    Done::AgentsChanged => self.agents_changed(&sent.command),
                    Done::Approved(detail) => self.approved(detail.clone()),
                    Done::Removed => {
                        if let Some(name) = sent.command.definition() {
                            self.removed(name);
                        }
                    }
                    Done::Scheduled(trigger) => self.scheduled(trigger.clone()),
                    Done::Unscheduled => {
                        if let Some(trigger) = sent.command.trigger() {
                            self.unscheduled(trigger);
                        }
                    }
                    Done::Deleted => self.deleted(&sent.command),
                    _ => {}
                }
                Some(done)
            }
            Err(failure) => {
                if failure.settles() {
                    let command = self.commands[index].command.clone();
                    self.settle(&command, false);
                    if let Some(decision) = failure.decision() {
                        self.record(&command, decision, false);
                    }
                }
                let command = self.commands[index].command.clone();
                self.follow_refusal(&command, &failure);
                if !self.missed_change(index, &failure) {
                    self.commands[index].failure = Some(failure);
                    self.follow_agents();
                }
                None
            }
        }
    }

    /// Takes in how the server answered a command, for the one that asked and
    /// shows what came of it. So one that failed is not kept.
    pub fn finish_asked(&mut self, answer: Answer) -> Result<Done, Failure> {
        let command = answer.command;
        let failure = answer.result.as_ref().err().cloned();
        self.finish(answer).ok_or_else(|| {
            self.dismiss(command);
            // Without one it was done by a server that is another one now.
            failure.unwrap_or(Failure::Unanswered)
        })
    }

    /// Takes the question `command` was about off those that are open, and
    /// all of its run's when that is `cancelled`. The runs still have them
    /// until the server sends them again.
    fn settle(&mut self, command: &Command, cancelled: bool) {
        let asked = self.runs.iter().flat_map(|runs| &runs.questions);
        self.settled.extend(
            asked
                .filter(|asked| {
                    command.question() == Some(&asked.question_id)
                        || cancelled && command.run() == Some(&asked.run_id)
                })
                .map(|asked| asked.question_id.clone()),
        );
    }

    /// Puts `run` on screen, or no run.
    pub(crate) fn open(&mut self, run: Option<WorkflowRunId>) {
        if self.open_id() != run.as_ref() {
            self.put_told_away();
        }
        let held = self.open.take();
        self.open = run.map(|run| {
            // Asked for again, it keeps what it has until the server sends it.
            let mut open = held
                .filter(|held| held.id == run)
                .unwrap_or_else(|| OpenRun::new(run));
            open.fresh = false;
            open.failure = None;
            open
        });
        self.follow_questions();
    }

    /// Picks a step of the open run, by name, or none. The one the user came
    /// for can be picked before the server sent the run.
    pub fn pick_step(&mut self, step: Option<String>) {
        if self.open.as_ref().is_some_and(|open| open.step != step) {
            self.forget_failed_change();
            self.leave_agent();
        }
        if let Some(open) = &mut self.open {
            open.step = step;
        }
    }

    /// Takes in a page of older runs, or why it did not come.
    pub fn take_older(&mut self, page: OlderPage) {
        self.older.finish(page, self.runs.as_ref());
    }

    /// Takes the next page of older runs as on its way and says where it goes
    /// on. `None` when there is nothing to ask for, and before the runs came
    /// on this connection, which can be another server's.
    pub(crate) fn begin_older(&mut self) -> Option<(PageId, WorkflowHistoryCursor)> {
        if self.standing != Standing::Loaded {
            return None;
        }
        self.older.begin()
    }

    /// Whether to ask for the definitions again. They stay as they are until
    /// they come.
    pub(super) fn reload_definitions(&mut self) -> bool {
        self.library.as_mut().is_some_and(Library::reload)
    }

    /// Whether to ask for the runs again, which are then on their way.
    pub(super) fn reload(&mut self) -> bool {
        let failed = matches!(self.standing, Standing::Failed(_));
        if failed {
            self.standing = Standing::Loading;
        }
        failed
    }

    /// Takes `command` as on its way, in place of an earlier try that
    /// failed. `None` while one that acts on the same is on its way.
    pub(crate) fn begin(&mut self, command: Command) -> Option<CommandId> {
        let same = |sent: &Sent| sent.command.target() == command.target();
        if self
            .commands
            .iter()
            .any(|sent| sent.failure.is_none() && same(sent))
        {
            return None;
        }
        self.commands.retain(|sent| !same(sent));
        self.last_command += 1;
        let id = CommandId(self.last_command);
        self.commands.push(Sent {
            id,
            command,
            failure: None,
        });
        Some(id)
    }
}

#[cfg(test)]
mod tests;
