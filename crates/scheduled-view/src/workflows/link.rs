//! What the page was given last, and how it asks the app for something. Its parts, its
//! menus and its dialogs share one [`Link`], and so does the bar over a step.

use std::rc::Rc;

use gpui_kit::*;
use tern_core::{Shared, Shell};
use tern_protocol::ids::{
    ProjectId, ThreadId, WorkflowQuestionId, WorkflowRunId, WorkflowTriggerId,
};
use tern_protocol::server::WorkflowAutonomy;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::WorkflowThread;
use tern_providers_interface::ModelChoice;
use tern_scheduled::coordination::Coordination;
use tern_scheduled::workflows::doing::{Act, Doing, FormAnswer, FormAsks};
use tern_scheduled::workflows::launch::{Startable, Unready};
use tern_scheduled::workflows::shown::{ShownWorkflows, WorkflowsOf};
use tern_scheduled::workflows::sidebar::{Fold, Folds};
use tern_scheduled::workflows::state::agents::AgentEditing;
use tern_scheduled::workflows::state::library::Browsing;
use tern_scheduled::workflows::state::{CommandId, Workflows};
use tern_scheduled::workflows::{Command, Done, Failure};
use tern_ui::Sends;
use tokio::sync::oneshot;

use crate::content::{self, Content as Tasks};
use crate::host::{ServerId, TaskChoices};

/// A server tern follows, as the page's menu names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerChoice {
    /// Names it to [`PageAsk::ShowServer`].
    pub key: String,
    pub name: SharedString,
    /// Whether the page shows its workflows.
    pub active: bool,
}

/// A project of the thread list, which lists some that belong together as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// Names it as the thread list does.
    pub key: String,
    pub name: SharedString,
    /// Whether it is the one of the threads without a project, whose mark is another.
    pub is_none: bool,
    /// The projects that it stands for. The first is the one new threads start
    /// in.
    pub ids: Vec<ProjectId>,
}

/// Where the page's list is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ListPlace {
    /// On the page, beside what is open: the app's sidebar has no place for it.
    #[default]
    Page,
    /// In the app's sidebar ([`super::WorkflowsPage::aside`]).
    Sidebar,
    /// Nowhere until the user shows the app's sidebar again, which it is hidden
    /// with. What is open has the whole page.
    Hidden,
}

/// What else of the app the page goes by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Around {
    /// Whether the server on screen runs on this computer, which has its folders.
    pub is_local: bool,
    /// The servers tern follows, in their order.
    pub servers: Vec<ServerChoice>,
    pub list_place: ListPlace,
    /// The projects of that server as the thread list has them, in its order.
    pub projects: Vec<Project>,
    /// The project the user came to the page from, if one was open.
    pub current_project: Option<ProjectId>,
}

/// What the page shows. The app keeps it, also while there is no page.
#[derive(Default)]
pub struct Content {
    shown: Option<ShownWorkflows>,
    around: Around,
}

impl Content {
    /// `None` without a server.
    pub fn show(&mut self, shown: Option<ShownWorkflows>, cx: &mut Context<Self>) {
        self.shown = shown;
        cx.notify();
    }

    /// Draws nothing again: the app says this as it draws the page.
    pub fn surround(&mut self, around: Around) {
        self.around = around;
    }
}

/// What the page asks of the app.
pub enum PageAsk {
    Do(Doing),
    /// For a form, which waits for what comes of it.
    Form {
        asks: FormAsks,
        answer: oneshot::Sender<FormAnswer>,
    },
    /// To open the app's model picker for the picked step, or to close it.
    OpenAgentPicker(bool),
    /// To tell nothing of the run, or again.
    ToggleMute(WorkflowRunId),
    /// To show what is in this fold of the list, or to hide it.
    Fold {
        fold: Fold,
        open: bool,
    },
    /// To leave the page for the thread a step works in, or one that a coordinator has.
    OpenThread(WorkflowThread),
    /// To make this server the active one, by [`ServerChoice::key`].
    ShowServer(String),
    /// To open the settings where workflows are turned on.
    OpenSetting,
    /// To show the page again where a thread that its list led to has its place.
    ShowPage,
    /// To go back to the view the page replaced.
    Close,
}

/// Draws the app's model picker, unless there is nothing to pick for.
type AgentPicker = Box<dyn Fn(&App) -> Option<AnyElement>>;

/// What the app draws in the page.
pub struct Drawn {
    /// Its model picker, as the button that opens it. It is on `Workflows::picked_agent`,
    /// and disabled unless `Workflows::can_pick_agent`.
    pub agent_picker: AgentPicker,
    /// The mark of a project of the list.
    pub badge: fn(&Project, &App) -> Option<AnyElement>,
}

/// The way of the page to what it shows of one server, and to the app. Menus and dialogs
/// can outlast that server's time on screen: then there is nothing to show through theirs,
/// until it is back, and the app does nothing that is asked through it.
pub struct Link {
    of: Option<WorkflowsOf>,
    content: Entity<Content>,
    tasks: Entity<Tasks>,
    asks: Sends<PageAsk>,
    drawn: Rc<Drawn>,
}

impl Link {
    /// `asks` is to drop what comes once the server on screen is not the one `of` names, but
    /// for a form, which hears that ([`FormAsks::offline`]). `tasks` has what the forms
    /// offer.
    pub fn new(
        of: Option<WorkflowsOf>,
        content: Entity<Content>,
        tasks: Entity<Tasks>,
        asks: Sends<PageAsk>,
        drawn: Rc<Drawn>,
    ) -> Self {
        Self {
            of,
            content,
            tasks,
            asks,
            drawn,
        }
    }

    pub fn of(&self) -> Option<&WorkflowsOf> {
        self.of.as_ref()
    }

    pub(super) fn content(&self) -> &Entity<Content> {
        &self.content
    }

    fn shown<'a>(&self, cx: &'a App) -> Option<&'a ShownWorkflows> {
        let shown = self.content.read(cx).shown.as_ref();
        shown.filter(|shown| Some(&shown.of) == self.of.as_ref())
    }

    /// Whether its server is still the one on screen.
    pub(crate) fn is_shown(&self, cx: &App) -> bool {
        self.shown(cx).is_some()
    }

    pub(crate) fn workflows<'a>(&self, cx: &'a App) -> Option<&'a Workflows> {
        self.shown(cx).map(|shown| &*shown.workflows)
    }

    pub(super) fn coordination<'a>(&self, cx: &'a App) -> Option<&'a Coordination> {
        self.shown(cx).map(|shown| &*shown.coordination)
    }

    /// The two, for whoever changes something of the page meanwhile.
    pub(super) fn held(&self, cx: &App) -> Option<(Shared<Workflows>, Shared<Coordination>)> {
        let shown = self.shown(cx)?;
        Some((shown.workflows.clone(), shown.coordination.clone()))
    }

    /// The threads of the steps, with every project of their server.
    pub(super) fn steps<'a>(&self, cx: &'a App) -> Option<&'a Shell> {
        self.shown(cx).map(|shown| &*shown.steps)
    }

    pub(super) fn is_on(&self, cx: &App) -> bool {
        self.shown(cx).is_some_and(|shown| shown.is_on)
    }

    pub(super) fn autonomy(&self, cx: &App) -> WorkflowAutonomy {
        self.shown(cx)
            .map_or_else(WorkflowAutonomy::default, |shown| shown.autonomy)
    }

    pub(super) fn folds<'a>(&self, cx: &'a App) -> Option<&'a Folds> {
        self.shown(cx).map(|shown| &shown.folds)
    }

    pub(super) fn shown_thread<'a>(&self, cx: &'a App) -> Option<&'a ThreadId> {
        self.shown(cx)?.thread.as_ref()
    }

    pub(super) fn is_muted(&self, run: &WorkflowRunId, cx: &App) -> bool {
        self.shown(cx)
            .is_some_and(|shown| shown.muted.contains(run))
    }

    fn around<'a>(&self, cx: &'a App) -> &'a Around {
        &self.content.read(cx).around
    }

    pub(super) fn is_local(&self, cx: &App) -> bool {
        self.around(cx).is_local
    }

    pub(super) fn servers<'a>(&self, cx: &'a App) -> &'a [ServerChoice] {
        &self.around(cx).servers
    }

    pub(super) fn list_place(&self, cx: &App) -> ListPlace {
        self.around(cx).list_place
    }

    pub(super) fn projects<'a>(&self, cx: &'a App) -> &'a [Project] {
        &self.around(cx).projects
    }

    pub(super) fn current_project(&self, cx: &App) -> Option<ProjectId> {
        self.around(cx).current_project.clone()
    }

    /// The projects and the models of the server on screen.
    pub(super) fn choices<'a>(&self, cx: &'a App) -> &'a TaskChoices {
        self.tasks.read(cx).choices()
    }

    /// Which server is on screen, for a form that asks [`Self::is_on_screen`] before it goes
    /// on, as another can be there by then.
    pub(super) fn server(&self, cx: &App) -> Option<ServerId> {
        self.tasks.read(cx).server().cloned()
    }

    pub(super) fn is_on_screen(&self, server: Option<&ServerId>, cx: &App) -> bool {
        self.tasks.read(cx).is_on_screen(server)
    }

    /// The selection that picks `choice` in place of `current`.
    pub(super) fn pick_model(
        &self,
        choice: &ModelChoice,
        current: Option<&ModelSelection>,
        cx: &App,
    ) -> ModelSelection {
        content::pick_model(&self.tasks, choice, current, cx)
    }

    pub(super) fn agent_picker(&self, cx: &App) -> Option<AnyElement> {
        (self.drawn.agent_picker)(cx)
    }

    pub(super) fn badge(&self, project: &Project, cx: &App) -> Option<AnyElement> {
        (self.drawn.badge)(project, cx)
    }

    fn ask(&self, ask: PageAsk, cx: &mut App) {
        self.asks.send(ask, cx);
    }

    fn act(&self, act: Act, cx: &mut App) {
        self.ask(PageAsk::Do(Doing::Act(act)), cx);
    }

    pub fn open_run(&self, run: Option<WorkflowRunId>, cx: &mut App) {
        self.ask(PageAsk::Do(Doing::OpenRun(run)), cx);
    }

    /// Opens a coordinator in place of what is open.
    pub fn open_graph(&self, coordinator: ThreadId, cx: &mut App) {
        self.ask(PageAsk::Do(Doing::OpenWorkers(coordinator)), cx);
    }

    pub fn pick_step(&self, step: Option<String>, cx: &mut App) {
        self.ask(PageAsk::Do(Doing::PickStep(step)), cx);
    }

    pub(super) fn reload(&self, cx: &mut App) {
        self.ask(PageAsk::Do(Doing::Reload), cx);
    }

    pub(super) fn load_older(&self, cx: &mut App) {
        self.ask(PageAsk::Do(Doing::LoadOlder), cx);
    }

    pub(super) fn follow_definitions(&self, cx: &mut App) {
        self.ask(PageAsk::Do(Doing::FollowDefinitions), cx);
    }

    pub(super) fn follow_schedules(&self, cx: &mut App) {
        self.ask(PageAsk::Do(Doing::FollowSchedules), cx);
    }

    pub(super) fn browse(&self, browsing: Browsing, cx: &mut App) {
        self.ask(PageAsk::Do(Doing::Browse(browsing)), cx);
    }

    pub fn write_reason(&self, question: &WorkflowQuestionId, reason: String, cx: &mut App) {
        let question = question.clone();
        self.ask(PageAsk::Do(Doing::WriteReason { question, reason }), cx);
    }

    pub fn answer(&self, question: &WorkflowQuestionId, choice: &str, cx: &mut App) {
        let (question, choice) = (question.clone(), choice.to_owned());
        self.act(Act::Answer { question, choice }, cx);
    }

    pub fn resume(&self, run: &WorkflowRunId, cx: &mut App) {
        self.act(Act::Resume(run.clone()), cx);
    }

    pub(super) fn pause(&self, run: &WorkflowRunId, cx: &mut App) {
        self.act(Act::Pause(run.clone()), cx);
    }

    pub(super) fn cancel(&self, run: &WorkflowRunId, cx: &mut App) {
        self.act(Act::Cancel(run.clone()), cx);
    }

    pub(super) fn pin(&self, run: &WorkflowRunId, pinned: bool, cx: &mut App) {
        let run = run.clone();
        self.act(Act::Pin { run, pinned }, cx);
    }

    pub(super) fn rename(&self, run: &WorkflowRunId, title: &str, cx: &mut App) {
        let (run, title) = (run.clone(), title.to_owned());
        self.act(Act::Rename { run, title }, cx);
    }

    pub(super) fn delete(&self, run: &WorkflowRunId, threads: Vec<ThreadId>, cx: &mut App) {
        let run = run.clone();
        self.act(Act::Delete { run, threads }, cx);
    }

    pub fn change_agents(&self, cx: &mut App) {
        self.act(Act::ChangeAgents, cx);
    }

    pub(super) fn approve(&self, hash: &str, cx: &mut App) {
        self.act(Act::Approve(hash.to_owned()), cx);
    }

    pub(super) fn remove_definition(&self, name: &str, cx: &mut App) {
        self.act(Act::RemoveDefinition(name.to_owned()), cx);
    }

    pub(super) fn switch_schedule(&self, trigger: &WorkflowTriggerId, on: bool, cx: &mut App) {
        let trigger = trigger.clone();
        self.act(Act::SwitchSchedule { trigger, on }, cx);
    }

    pub(super) fn delete_schedule(&self, trigger: &WorkflowTriggerId, cx: &mut App) {
        self.act(Act::DeleteSchedule(trigger.clone()), cx);
    }

    pub fn edit_agent(&self, editing: AgentEditing, cx: &mut App) {
        self.ask(PageAsk::Do(Doing::EditAgent(editing)), cx);
    }

    pub(super) fn dismiss(&self, command: CommandId, cx: &mut App) {
        self.ask(PageAsk::Do(Doing::Dismiss(command)), cx);
    }

    pub fn open_agent_picker(&self, open: bool, cx: &mut App) {
        self.ask(PageAsk::OpenAgentPicker(open), cx);
    }

    pub(super) fn toggle_mute(&self, run: &WorkflowRunId, cx: &mut App) {
        self.ask(PageAsk::ToggleMute(run.clone()), cx);
    }

    pub(super) fn fold(&self, fold: Fold, open: bool, cx: &mut App) {
        self.ask(PageAsk::Fold { fold, open }, cx);
    }

    pub fn open_thread(&self, thread: WorkflowThread, cx: &mut App) {
        self.ask(PageAsk::OpenThread(thread), cx);
    }

    pub(super) fn show_server(&self, key: &str, cx: &mut App) {
        self.ask(PageAsk::ShowServer(key.to_owned()), cx);
    }

    pub(super) fn open_setting(&self, cx: &mut App) {
        self.ask(PageAsk::OpenSetting, cx);
    }

    pub(super) fn show_page(&self, cx: &mut App) {
        self.ask(PageAsk::ShowPage, cx);
    }

    pub(super) fn close(&self, cx: &mut App) {
        self.ask(PageAsk::Close, cx);
    }

    fn ask_for_form(&self, asks: FormAsks, cx: &mut App) -> oneshot::Receiver<FormAnswer> {
        let (answer, answered) = oneshot::channel();
        self.ask(PageAsk::Form { asks, answer }, cx);
        answered
    }

    /// What `workflow` takes.
    pub(super) fn startable(
        &self,
        workflow: &str,
        cx: &mut App,
    ) -> Task<Result<Startable, Unready>> {
        let answered = self.ask_for_form(FormAsks::WhatItTakes(workflow.to_owned()), cx);
        cx.spawn(async move |_| match answered.await {
            Ok(FormAnswer::Takes(result)) => result,
            // The window closes.
            Ok(FormAnswer::Done(_)) | Err(_) => Err(Unready::Failed(Failure::Offline)),
        })
    }

    /// Has the server carry out `command` for a form, which shows what came of it.
    pub fn carry_out(&self, command: Command, cx: &mut App) -> Task<Result<Done, Failure>> {
        let answered = self.ask_for_form(FormAsks::Do(Box::new(command)), cx);
        cx.spawn(async move |_| match answered.await {
            Ok(FormAnswer::Done(result)) => result,
            // The window closes, with the command sent.
            Ok(FormAnswer::Takes(_)) | Err(_) => Err(Failure::Unanswered),
        })
    }
}
