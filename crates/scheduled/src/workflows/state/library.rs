//! The workflows a server has to start runs from: tern's own, and the
//! definitions that people and agents keep there as files
//! (`docs/workflow-definitions.md`).
//!
//! - A person approves what they read, by its hash. So what is on screen never
//!   makes way for another draft by itself: it can no longer be approved then,
//!   and stays until the person asks for the latest.
//! - What opens is read once, and again when the server says that only its
//!   approval changed. A file edited by hand shows once the definitions are
//!   asked for again ([`server::follow_definitions`]).
//!
//! [`server::follow_definitions`]: crate::workflows::server::follow_definitions

use serde_json::{Map, Value, json};
use tern_backend::ConnectionStatus;
use tern_protocol::ids::ProjectId;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowApproveInput, WorkflowDefinition, WorkflowDefinitionContent, WorkflowDefinitionDetail,
    WorkflowDefinitionRef, WorkflowDefinitionStatus, WorkflowDefinitionsSnapshot,
    WorkflowErrorReason, WorkflowInputKind, WorkflowPlan, WorkflowRunsSnapshot, WorkflowStartKind,
    WorkflowStepKind, WorkflowTemplate, supersedes,
};

use super::{Command, Failure, Sent, Standing, Workflows};
use crate::workflows::launch::Unready;

/// What a plan is asked with for an input that is text, before there is any.
const NO_TEXT_YET: &str = "?";

/// A workflow in the library.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Entry<'a> {
    Definition(&'a WorkflowDefinition),
    /// One of tern's own, in its latest version.
    BuiltIn(&'a WorkflowTemplate),
}

impl<'a> Entry<'a> {
    /// What a start names it by.
    pub fn workflow(&self) -> &'a str {
        match self {
            Self::Definition(definition) => &definition.workflow,
            Self::BuiltIn(template) => &template.name,
        }
    }
}

/// Where a definition is on its way to an approval, as one word says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DefinitionState {
    /// No one approved it yet.
    Draft,
    Approved,
    /// It was approved, and its file holds something else since. The version
    /// approved last is in use.
    Changed,
    /// No run can follow what its file holds.
    Invalid,
    /// Its file is gone. The version approved last is in use.
    Missing,
    /// A status a newer server added.
    Unknown,
}

impl DefinitionState {
    pub fn of(definition: &WorkflowDefinition) -> Self {
        match definition.status {
            WorkflowDefinitionStatus::Draft if definition.approved.is_some() => Self::Changed,
            WorkflowDefinitionStatus::Draft => Self::Draft,
            WorkflowDefinitionStatus::Approved => Self::Approved,
            WorkflowDefinitionStatus::Invalid => Self::Invalid,
            WorkflowDefinitionStatus::Missing => Self::Missing,
            WorkflowDefinitionStatus::Unknown => Self::Unknown,
        }
    }
}

/// What agents may do in the steps of a plan that let them do the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permission<'a> {
    /// The access mode, by its id. `None` when an earlier step decides it.
    pub mode: Option<&'a str>,
    /// Whether they work in a worktree of the run, or else in the project's own
    /// folder.
    pub in_worktree: bool,
    /// Whether they may send something where others see it without asking.
    pub publishes: bool,
    /// By name, in the order of the plan.
    pub steps: Vec<&'a str>,
}

/// What the agents of `plan` may do, the first steps first. Without what the
/// plan does not say, as an older server's.
pub fn permissions(plan: &WorkflowPlan) -> Vec<Permission<'_>> {
    let mut permissions: Vec<Permission<'_>> = Vec::new();
    let steps = plan.steps.iter();
    for step in steps.filter(|step| step.kind == WorkflowStepKind::Agent) {
        let Some(access) = &step.access else { continue };
        let of_step = Permission {
            mode: access.runtime_mode.as_deref(),
            in_worktree: access.worktree.is_some(),
            publishes: access.publishes,
            steps: vec![&step.name],
        };
        let known = permissions.iter_mut().find(|known| {
            let same = (known.mode, known.in_worktree, known.publishes);
            same == (of_step.mode, of_step.in_worktree, of_step.publishes)
        });
        match known {
            Some(known) => known.steps.push(&step.name),
            None => permissions.push(of_step),
        }
    }
    permissions
}

/// What the definition says under `field`, in words, of what the agent of
/// `step` does, such as its `prompt`.
pub fn agent_words<'a>(
    content: &'a WorkflowDefinitionContent,
    step: &str,
    field: &str,
) -> Option<&'a str> {
    let mut steps = content.content.get("steps")?.as_array()?.iter();
    let step = steps.find(|known| known["id"] == step)?;
    step["agent"][field].as_str()
}

/// What the user does in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Browsing {
    /// Opens a workflow, by what a start names it by.
    Open(String),
    Leave,
    /// Picks a step of the open one by name, or none.
    PickStep(Option<String>),
    Show(Side),
    /// Reads the open one again, in place of what is on screen.
    Refresh,
}

/// Which content of a definition shows, when its draft and the version
/// approved last are not the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Draft,
    Approved,
}

/// What the plan of one of tern's own workflows is asked with, which takes a
/// project and models also before anyone starts it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub project: ProjectId,
    /// At least one. Where there are enough, each input that names an agent
    /// gets another, so that the plan tells which steps it does.
    pub models: Vec<ModelSelection>,
}

impl Sample {
    /// What `template` takes, but for what a start can leave out.
    fn input(&self, template: &WorkflowTemplate) -> Map<String, Value> {
        let required = template.inputs.iter().filter(|input| input.required);
        let mut models = self.models.iter().cycle();
        required
            .filter_map(|input| {
                let value = match input.kind {
                    WorkflowInputKind::Project => json!(self.project),
                    WorkflowInputKind::Text => json!(NO_TEXT_YET),
                    WorkflowInputKind::Model | WorkflowInputKind::ProjectModel => {
                        json!(models.next()?)
                    }
                    // The server says what it is missing.
                    WorkflowInputKind::Unknown => return None,
                };
                Some((input.name.clone(), value))
            })
            .collect()
    }
}

/// Names what was read among all that was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadId(u64);

/// What the server is asked for a workflow.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Ask {
    Definition(WorkflowDefinitionRef),
    /// The plan of one of tern's own, with what a start could give it.
    Plan(Box<WorkflowTemplate>, Map<String, Value>),
}

/// What a workflow says.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Said {
    Definition(Box<WorkflowDefinitionDetail>),
    Plan(WorkflowPlan),
}

/// How the server answered an [`Ask`], for [`Workflows::take_read`].
#[derive(Debug)]
pub struct Reading {
    pub(crate) id: ReadId,
    pub(crate) result: Result<Said, Failure>,
}

/// How far the reading of the open workflow is.
#[derive(Debug, Clone, PartialEq)]
enum Read {
    /// Yet to be asked for, as without a connection.
    Wanted,
    /// Not asked for: the server has no project or no model to plan with.
    NoSample,
    Asked(ReadId),
    Done,
    Failed(Failure),
}

/// The workflow on screen.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenEntry {
    workflow: String,
    step: Option<String>,
    side: Side,
    said: Option<Said>,
    read: Read,
    changed: bool,
}

impl OpenEntry {
    fn new(workflow: String) -> Self {
        Self {
            workflow,
            step: None,
            side: Side::Draft,
            said: None,
            read: Read::Wanted,
            changed: false,
        }
    }

    /// What a start names it by.
    pub fn workflow(&self) -> &str {
        &self.workflow
    }

    /// The step that is picked, by name.
    pub fn step(&self) -> Option<&str> {
        self.step.as_deref()
    }

    /// The definition as it was read. `None` for one of tern's own, and until
    /// it came.
    pub fn detail(&self) -> Option<&WorkflowDefinitionDetail> {
        match &self.said {
            Some(Said::Definition(detail)) => Some(detail),
            _ => None,
        }
    }

    /// Which content shows. A definition whose draft is what was approved
    /// shows it as the draft.
    pub fn side(&self) -> Side {
        self.side
    }

    /// Whether the version approved last can be read beside the draft.
    pub fn has_both_sides(&self) -> bool {
        self.detail()
            .is_some_and(|detail| detail.draft.is_some() && detail.approved.is_some())
    }

    /// The content of the definition that shows. `None` too when tern can run
    /// neither what its file holds nor what was approved.
    pub fn content(&self) -> Option<&WorkflowDefinitionContent> {
        let detail = self.detail()?;
        match self.side {
            Side::Draft => detail.draft.as_ref(),
            Side::Approved => detail.approved.as_ref(),
        }
    }

    /// The steps that show.
    pub fn plan(&self) -> Option<&WorkflowPlan> {
        match &self.said {
            Some(Said::Plan(plan)) => Some(plan),
            _ => Some(&self.content()?.plan),
        }
    }

    pub fn is_reading(&self) -> bool {
        matches!(self.read, Read::Wanted | Read::Asked(_))
    }

    /// Whether it needs a project with an agent before its steps can show.
    pub fn needs_project(&self) -> bool {
        self.read == Read::NoSample
    }

    /// Why the server did not send it. [`Browsing::Refresh`] asks again.
    pub fn failure(&self) -> Option<&Failure> {
        match &self.read {
            Read::Failed(failure) => Some(failure),
            _ => None,
        }
    }

    /// Whether the server has another draft than the one on screen.
    pub fn is_outdated(&self) -> bool {
        self.changed
    }

    /// Whether a person can approve what they see: the draft of now, which no
    /// one approved.
    fn is_open_draft(&self) -> bool {
        self.side == Side::Draft
            && !self.changed
            && self.detail().is_some_and(|detail| {
                detail.draft.is_some()
                    && detail.definition.status == WorkflowDefinitionStatus::Draft
            })
    }

    /// Takes in what it says now.
    fn take(&mut self, said: Said) {
        if let Said::Definition(detail) = &said {
            self.side = match self.side {
                Side::Approved if detail.approved.is_some() => Side::Approved,
                // Its file is gone, or holds what no run can follow.
                Side::Draft if detail.draft.is_none() && detail.approved.is_some() => {
                    Side::Approved
                }
                _ => Side::Draft,
            };
        }
        self.said = Some(said);
        self.read = Read::Done;
        self.changed = false;
        self.keep_step();
    }

    /// Lets go of the picked step when what shows has it no more.
    fn keep_step(&mut self) {
        let plan = self.plan();
        let has = |step: &String| plan.is_some_and(|p| p.steps.iter().any(|s| s.name == *step));
        if !self.step.as_ref().is_some_and(has) {
            self.step = None;
        }
    }
}

/// What a server said of its definitions, and the workflow that is open.
#[derive(Debug, Default)]
pub struct Library {
    standing: Standing,
    definitions: Option<WorkflowDefinitionsSnapshot>,
    open: Option<OpenEntry>,
    /// The number of the last read.
    last_read: u64,
}

impl Library {
    /// How the definitions stand. The built-in workflows come with the runs.
    pub fn standing(&self) -> &Standing {
        &self.standing
    }

    /// Whether the server said which definitions it has, if any.
    pub fn has_definitions(&self) -> bool {
        self.definitions.is_some()
    }

    /// Whether there are definitions from before that may have changed since.
    pub fn is_stale(&self) -> bool {
        self.definitions.is_some() && self.standing != Standing::Loaded
    }

    /// By name.
    pub fn definitions(&self) -> &[WorkflowDefinition] {
        let held = self.definitions.as_ref();
        held.map_or(&[], |held| &held.definitions)
    }

    /// The workflow on screen, if one is.
    pub fn open(&self) -> Option<&OpenEntry> {
        self.open.as_ref()
    }

    pub(super) fn status(&mut self, status: &ConnectionStatus) {
        self.standing.follow(status);
        if let Some(open) = &mut self.open
            && let Read::Asked(_) = open.read
        {
            open.read = Read::Wanted;
        }
    }

    pub(super) fn failed(&mut self, failure: Failure) {
        self.standing = Standing::Failed(failure);
    }

    /// Whether to ask for the definitions again.
    pub(super) fn reload(&mut self) -> bool {
        match self.standing {
            Standing::Failed(_) => self.standing = Standing::Loading,
            Standing::Loaded => {}
            // They come by themselves, or there is no one to ask.
            _ => return false,
        }
        true
    }

    fn receive(&mut self, definitions: WorkflowDefinitionsSnapshot) {
        let held = self.definitions.as_ref().map(|held| held.revision);
        if !supersedes(definitions.revision, held) {
            return;
        }
        self.standing = Standing::Loaded;
        let read = self.open.as_ref().and_then(OpenEntry::detail);
        // A file edited by hand raises no revision, so of two reads at the same
        // one the last counts.
        let newer = read.is_none_or(|read| definitions.revision >= read.revision);
        self.definitions = Some(definitions);
        if newer {
            self.compare();
        }
    }

    /// Checks what is on screen against the definitions, which were read later.
    fn compare(&mut self) {
        let Some(open) = &mut self.open else { return };
        let listed = self.definitions.iter().flat_map(|held| &held.definitions);
        let listed = listed
            .into_iter()
            .find(|listed| listed.workflow == open.workflow);
        let (Some(listed), Some(Said::Definition(shown))) = (listed, &open.said) else {
            return;
        };
        if listed.hash != shown.definition.hash && shown.draft.is_some() {
            open.changed = true;
        } else if *listed != shown.definition && !matches!(open.read, Read::Asked(_)) {
            // The draft is the one on screen, or there was none to read, so
            // reading it again takes nothing from under anyone.
            open.read = Read::Wanted;
        }
    }

    /// Takes in what the open workflow says.
    fn take(&mut self, said: Said) {
        let Some(open) = &mut self.open else { return };
        let read = match &said {
            Said::Definition(detail) => Some((detail.revision, detail.definition.clone())),
            Said::Plan(_) => None,
        };
        open.take(said);
        let (Some((revision, definition)), Some(held)) = (read, &mut self.definitions) else {
            return;
        };
        if revision < held.revision {
            return self.compare();
        }
        // It was read last, so the list says the same of it.
        let mut listed = held.definitions.iter_mut();
        if let Some(listed) = listed.find(|listed| listed.name == definition.name) {
            *listed = definition;
        }
    }

    /// Whether the open workflow is the definition `name`.
    fn has_open(&self, name: &str) -> bool {
        let open = self.open.as_ref().and_then(OpenEntry::detail);
        open.is_some_and(|open| open.definition.name == name)
    }
}

/// tern's own workflows among those of `runs`, each in its latest version.
fn built_in(runs: Option<&WorkflowRunsSnapshot>) -> Vec<&WorkflowTemplate> {
    let templates = runs.into_iter().flat_map(|runs| &runs.workflows);
    let mut latest: Vec<&WorkflowTemplate> = Vec::new();
    for template in templates.filter(|template| template.definition_hash.is_none()) {
        match latest.iter_mut().find(|known| known.name == template.name) {
            Some(known) if known.version < template.version => *known = template,
            Some(_) => {}
            None => latest.push(template),
        }
    }
    latest
}

impl Workflows {
    /// The workflows there are to start runs from. `None` on a server that
    /// keeps no definitions, as an older one, and until it says so.
    pub fn library(&self) -> Option<&Library> {
        self.library.as_ref()
    }

    /// The definitions, then tern's own workflows.
    pub fn entries(&self) -> Vec<Entry<'_>> {
        let definitions = self.library.iter().flat_map(Library::definitions);
        let built_in = built_in(self.runs.as_ref()).into_iter();
        definitions
            .map(Entry::Definition)
            .chain(built_in.map(Entry::BuiltIn))
            .collect()
    }

    /// The one of [`Self::entries`] that a start names `workflow`.
    pub fn entry(&self, workflow: &str) -> Option<Entry<'_>> {
        let mut entries = self.entries().into_iter();
        entries.find(|entry| entry.workflow() == workflow)
    }

    /// Takes in what the user does in the library.
    pub(crate) fn browse(&mut self, browsing: Browsing) {
        let Some(library) = &mut self.library else {
            return;
        };
        let open = match browsing {
            Browsing::Open(workflow) => {
                let same = library.open.as_ref().map(OpenEntry::workflow) == Some(&workflow);
                if !same {
                    library.open = Some(OpenEntry::new(workflow));
                }
                return;
            }
            Browsing::Leave => return library.open = None,
            _ => &mut library.open,
        };
        let Some(open) = open else { return };
        match browsing {
            Browsing::PickStep(step) => open.step = step,
            Browsing::Show(side) if open.has_both_sides() => {
                open.side = side;
                open.keep_step();
            }
            Browsing::Refresh => {
                open.side = Side::Draft;
                open.read = Read::Wanted;
            }
            _ => {}
        }
    }

    /// The version of `workflow` a start names now: of a definition, the one
    /// approved last.
    pub fn offered(&self, workflow: &str) -> Option<&WorkflowTemplate> {
        let templates = self.templates().iter();
        let versions = templates.filter(|template| template.name == workflow);
        versions.max_by_key(|template| template.version)
    }

    /// Whether `workflow` can start now in the way `start` says.
    pub fn can_start(&self, workflow: &str, start: WorkflowStartKind) -> bool {
        self.standing == Standing::Loaded
            && self
                .offered(workflow)
                .is_some_and(|template| template.starts.contains(&start))
    }

    /// What to ask the server for `workflow`. `None` before the server said that
    /// it has it on this connection, which can be another server's.
    pub(crate) fn ask(
        &self,
        workflow: &str,
        sample: Option<&Sample>,
    ) -> Option<Result<Ask, Unready>> {
        let library = self.library.as_ref()?;
        let loaded = library.standing == Standing::Loaded;
        let mut definitions = library.definitions().iter().filter(|_| loaded);
        if let Some(definition) = definitions.find(|known| known.workflow == workflow) {
            let name = definition.name.clone();
            return Some(Ok(Ask::Definition(WorkflowDefinitionRef { name })));
        }
        let runs = self.runs.as_ref();
        let runs = runs.filter(|_| self.standing == Standing::Loaded);
        let mut templates = built_in(runs).into_iter();
        let template = templates.find(|template| template.name == workflow)?;
        let Some(sample) = sample else {
            return Some(Err(Unready::NeedsProject));
        };
        let input = sample.input(template);
        Some(Ok(Ask::Plan(Box::new(template.clone()), input)))
    }

    /// Takes the open workflow as being read and says what to ask for it.
    /// `None` when there is nothing to ask.
    pub(crate) fn begin_read(&mut self, sample: Option<&Sample>) -> Option<(ReadId, Ask)> {
        let open = self.library.as_ref()?.open.as_ref()?;
        if !matches!(open.read, Read::Wanted | Read::NoSample) {
            return None;
        }
        let ask = self.ask(&open.workflow, sample)?;
        let library = self.library.as_mut()?;
        let open = library.open.as_mut()?;
        let Ok(ask) = ask else {
            open.read = Read::NoSample;
            return None;
        };
        library.last_read += 1;
        let id = ReadId(library.last_read);
        open.read = Read::Asked(id);
        Some((id, ask))
    }

    /// Takes in how the server answered for the open workflow. What was asked
    /// for another one comes to nothing.
    pub fn take_read(&mut self, reading: Reading) {
        let Some(library) = &mut self.library else {
            return;
        };
        let asked = Read::Asked(reading.id);
        let Some(open) = library.open.as_mut().filter(|open| open.read == asked) else {
            return;
        };
        match reading.result {
            Ok(said) => {
                library.take(said);
                self.forget_stale_approvals();
            }
            // Asked again once the connection is back.
            Err(Failure::Offline) => open.read = Read::Wanted,
            Err(failure) => open.read = Read::Failed(failure),
        }
    }

    pub(super) fn receive_definitions(&mut self, definitions: WorkflowDefinitionsSnapshot) {
        let Some(library) = &mut self.library else {
            return;
        };
        library.receive(definitions);
        // One whose answer got lost was carried out after all.
        let definitions = library.definitions();
        self.commands.retain(|sent| {
            sent.failure.is_none()
                || match &sent.command {
                    Command::Approve(input) => !definitions.iter().any(|definition| {
                        let approved = definition.approved.as_ref();
                        definition.name == input.name
                            && approved.is_some_and(|approved| approved.hash == input.hash)
                    }),
                    Command::RemoveDefinition(input) => {
                        let mut names = definitions.iter().map(|definition| &definition.name);
                        names.any(|name| *name == input.name)
                    }
                    _ => true,
                }
        });
    }

    /// Whether the user can approve what they see of the open definition now.
    pub fn can_approve(&self) -> bool {
        self.library.as_ref().is_some_and(|library| {
            library.standing == Standing::Loaded
                && library.open().is_some_and(OpenEntry::is_open_draft)
        })
    }

    /// Approves the open definition with the `hash` that was on screen as the
    /// user did, and nothing else: the server too refuses once its file holds
    /// something else.
    pub fn approve(&self, hash: &str) -> Option<Command> {
        let open = self.library()?.open().filter(|_| self.can_approve())?;
        let definition = &open.detail()?.definition;
        let hash = definition.hash.clone().filter(|read| read == hash)?;
        Some(Command::Approve(WorkflowApproveInput {
            name: definition.name.clone(),
            hash,
        }))
    }

    /// Whether the server can remove a definition now.
    pub fn can_remove(&self) -> bool {
        let library = self.library.as_ref();
        library.is_some_and(|library| library.standing == Standing::Loaded)
    }

    /// Whether the server said on this connection all that it has to start.
    pub(crate) fn has_offers(&self) -> bool {
        self.standing == Standing::Loaded && self.can_remove()
    }

    /// Removes the definition `name`: its file and every approval.
    pub fn remove_definition(&self, name: &str) -> Option<Command> {
        let library = self.library().filter(|_| self.can_remove())?;
        let mut definitions = library.definitions().iter();
        let definition = definitions.find(|definition| definition.name == name)?;
        Some(Command::RemoveDefinition(WorkflowDefinitionRef {
            name: definition.name.clone(),
        }))
    }

    /// The command about the definition `name` that is on its way or failed.
    pub fn command_on_definition(&self, name: &str) -> Option<&Sent> {
        let mut commands = self.commands.iter();
        commands.find(|sent| sent.command.definition() == Some(name))
    }

    /// Takes in what an approval left of the definition.
    pub(super) fn approved(&mut self, detail: Box<WorkflowDefinitionDetail>) {
        if let Some(library) = &mut self.library
            && library.has_open(&detail.definition.name)
        {
            library.take(Said::Definition(detail));
        }
    }

    pub(super) fn removed(&mut self, name: &str) {
        if let Some(library) = &mut self.library
            && library.has_open(name)
        {
            library.open = None;
        }
    }

    /// Takes in why `command` was refused, when that says that the draft on
    /// screen is no longer the one the server has.
    pub(super) fn follow_refusal(&mut self, command: &Command, failure: &Failure) {
        let Command::Approve(input) = command else {
            return;
        };
        if failure.refusal() == Some(WorkflowErrorReason::Stale)
            && let Some(library) = &mut self.library
            && library.has_open(&input.name)
            && let Some(open) = &mut library.open
        {
            open.changed = true;
        }
    }

    /// Puts away why a draft was not approved, once it is not the one on screen,
    /// or was refused as changed and what it holds was read since.
    fn forget_stale_approvals(&mut self) {
        let open = self.library.as_ref().and_then(Library::open);
        let Some(detail) = open.and_then(OpenEntry::detail) else {
            return;
        };
        let definition = &detail.definition;
        self.commands
            .retain(|sent| match (&sent.command, &sent.failure) {
                (Command::Approve(input), Some(failure)) if input.name == definition.name => {
                    failure.refusal() != Some(WorkflowErrorReason::Stale)
                        && Some(&input.hash) == definition.hash.as_ref()
                }
                _ => true,
            });
    }
}

#[cfg(test)]
mod tests;
