//! How the page asks the app for something, and what it reads of it. Its parts, its menus
//! and its dialogs share one [`Link`], and so does the bar over a step.

use std::rc::Rc;

use gpui_kit::*;
use tern_core::Shell;
use tern_protocol::ids::{
    ProjectId, ThreadId, WorkflowQuestionId, WorkflowRunId, WorkflowTriggerId,
};
use tern_protocol::server::WorkflowAutonomy;
use tern_protocol::workflow::WorkflowThread;
use tern_scheduled::coordination::Coordination;
use tern_scheduled::workflows::doing::{Act, Doing, FormAnswer, FormAsks};
use tern_scheduled::workflows::launch::{Startable, Unready};
use tern_scheduled::workflows::shown::WorkflowsOf;
use tern_scheduled::workflows::sidebar::{Fold, Folds};
use tern_scheduled::workflows::state::agents::AgentEditing;
use tern_scheduled::workflows::state::library::Browsing;
use tern_scheduled::workflows::state::{CommandId, Workflows};
use tern_scheduled::workflows::{Command, Done, Failure};
use tern_ui::Sends;
use tokio::sync::oneshot;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListPlace {
    /// On the page, beside what is open: the app's sidebar has no place for it.
    Page,
    /// In the app's sidebar ([`super::WorkflowsPage::aside`]).
    Sidebar,
    /// Nowhere until the user shows the app's sidebar again, which it is hidden
    /// with. What is open has the whole page.
    Hidden,
}

/// What the page reads from the app, which draws it again after each change.
pub trait Host {
    /// Which server is on screen. `None` without one.
    fn of(&self, cx: &App) -> Option<WorkflowsOf>;
    /// Its workflows. `None` without a server.
    fn workflows<'a>(&self, cx: &'a App) -> Option<&'a Workflows>;
    /// Its threads and their projects. `None` without a server.
    fn shell<'a>(&self, cx: &'a App) -> Option<&'a Shell>;
    /// Whether it runs on this computer, which has its folders.
    fn is_local(&self, cx: &App) -> bool;
    /// Whether it starts runs and goes on with them, which is its setting
    /// ([`super::setting`]).
    fn is_on(&self, cx: &App) -> bool;
    /// What its workflows do without a person, which are its settings too. As little as
    /// there is where the server does not say.
    fn autonomy(&self, cx: &App) -> WorkflowAutonomy;
    /// The servers tern follows, in their order.
    fn servers(&self, cx: &App) -> Vec<ServerChoice>;
    /// Where the page's list is.
    fn list_place(&self, cx: &App) -> ListPlace;
    /// What of the list the user folded, which outlasts the page.
    fn folds<'a>(&self, cx: &'a App) -> Option<&'a Folds>;
    /// The projects of the server as the thread list has them, in its order.
    fn projects(&self, cx: &App) -> Vec<Project>;
    /// The mark of one of them.
    fn badge(&self, project: &Project, cx: &App) -> Option<AnyElement>;
    /// The thread on screen, or under the page.
    fn shown_thread<'a>(&self, cx: &'a App) -> Option<&'a ThreadId>;
    /// The server's coordinators with their workers. `None` without a server.
    fn coordination<'a>(&self, cx: &'a App) -> Option<&'a Coordination>;
    /// Whether the app tells nothing of `run`.
    fn is_muted(&self, run: &WorkflowRunId, cx: &App) -> bool;
    /// The app's model picker, as the button that opens it. It is on
    /// `Workflows::picked_agent`, and disabled unless `Workflows::can_pick_agent`.
    fn agent_picker(&self, cx: &App) -> Option<AnyElement>;
    /// The project the user came to the page from, if one was open.
    fn current_project(&self, cx: &App) -> Option<ProjectId>;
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

/// The way of the page to what it shows of one server, and to the app. Menus and dialogs
/// can outlast that server's time on screen: then there is nothing to show through theirs,
/// until it is back, and the app does nothing that is asked through it.
pub struct Link {
    of: Option<WorkflowsOf>,
    host: Rc<dyn Host>,
    asks: Sends<PageAsk>,
}

impl Link {
    /// `asks` is to drop what comes once the server on screen is not the one `of` names, but
    /// for a form, which hears that ([`FormAsks::offline`]).
    pub fn new(of: Option<WorkflowsOf>, host: Rc<dyn Host>, asks: Sends<PageAsk>) -> Self {
        Self { of, host, asks }
    }

    pub fn of(&self) -> Option<&WorkflowsOf> {
        self.of.as_ref()
    }

    /// Whether its server is still the one on screen.
    pub(crate) fn is_shown(&self, cx: &App) -> bool {
        self.of.is_some() && self.host.of(cx) == self.of
    }

    fn shown(&self, cx: &App) -> Option<&dyn Host> {
        self.is_shown(cx).then_some(&*self.host)
    }

    pub(crate) fn workflows<'a>(&self, cx: &'a App) -> Option<&'a Workflows> {
        self.shown(cx)?.workflows(cx)
    }

    pub(super) fn coordination<'a>(&self, cx: &'a App) -> Option<&'a Coordination> {
        self.shown(cx)?.coordination(cx)
    }

    pub(super) fn steps<'a>(&self, cx: &'a App) -> Option<&'a Shell> {
        self.shown(cx)?.shell(cx)
    }

    pub(super) fn is_on(&self, cx: &App) -> bool {
        self.host.is_on(cx)
    }

    pub(super) fn autonomy(&self, cx: &App) -> WorkflowAutonomy {
        self.host.autonomy(cx)
    }

    pub(super) fn folds<'a>(&self, cx: &'a App) -> Option<&'a Folds> {
        self.host.folds(cx)
    }

    pub(super) fn shown_thread<'a>(&self, cx: &'a App) -> Option<&'a ThreadId> {
        self.host.shown_thread(cx)
    }

    pub(super) fn is_muted(&self, run: &WorkflowRunId, cx: &App) -> bool {
        self.host.is_muted(run, cx)
    }

    pub(super) fn is_local(&self, cx: &App) -> bool {
        self.host.is_local(cx)
    }

    pub(super) fn servers(&self, cx: &App) -> Vec<ServerChoice> {
        self.host.servers(cx)
    }

    pub(super) fn list_place(&self, cx: &App) -> ListPlace {
        self.host.list_place(cx)
    }

    pub(super) fn projects(&self, cx: &App) -> Vec<Project> {
        self.host.projects(cx)
    }

    pub(super) fn current_project(&self, cx: &App) -> Option<ProjectId> {
        self.host.current_project(cx)
    }

    pub(super) fn agent_picker(&self, cx: &App) -> Option<AnyElement> {
        self.host.agent_picker(cx)
    }

    pub(super) fn badge(&self, project: &Project, cx: &App) -> Option<AnyElement> {
        self.host.badge(project, cx)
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
