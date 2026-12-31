//! The Workflows page, which `tern-scheduled-view` draws in place of the
//! conversation, over the active server's workflow runs, the threads its agents
//! started, the library of workflows it has to start and the schedules that
//! start them. It opens from the button over the sidebar, the Go menu, the command
//! palette, from the thread of a run's step, and from an alert about a run. Its
//! list is in the sidebar and hidden with it, or on the page
//! ([`Workspace::workflow_list_place`]).

use std::rc::Rc;

use tern_core::Unique;
use tern_notifications_view::mutes;
use tern_protocol::ids::{
    ProjectId, ThreadId, WorkflowQuestionId, WorkflowRunId, WorkflowTriggerId,
};
use tern_protocol::server::{ServerSettings, WorkflowAutonomy};
use tern_protocol::shell::WorkflowOrigin;
use tern_protocol::workflow::WorkflowThread;
use tern_scheduled::coordination::Coordination;
use tern_scheduled::workflows::doing::{Act, Doing, FormAnswer, FormAsks};
use tern_scheduled::workflows::launch::{Startable, Unready};
use tern_scheduled::workflows::sidebar::{Fold, Folds};
use tern_scheduled::workflows::state::agents::AgentEditing;
use tern_scheduled::workflows::state::library::Browsing;
use tern_scheduled::workflows::state::{CommandId, Workflows};
use tern_scheduled::workflows::{Command, Done, Failure, names, step_of};
use tern_scheduled_view::workflows::{
    Host, ListPlace, Project, ServerChoice, WorkflowsPage, failure_note,
};
use tern_scheduled_view::{step_bar, thread_panel};
use tern_sidebar_view::footer::Shown;
use tokio::sync::oneshot;

use super::*;
use crate::state::WorkflowsChange;

pub(super) mod agent_picker;
#[cfg(test)]
mod tests;
mod workers;

/// Whether the active server runs workflows, as its settings say. It does not
/// until it sent them, and an older server's never do. The ways to the page
/// show only while it does, but for those from a run: an alert, and the thread
/// of a step.
pub(crate) fn are_on(cx: &App) -> bool {
    settings(cx).is_some_and(|settings| settings.workflows_enabled)
}

/// The active server's settings, once it sent them.
fn settings(cx: &App) -> Option<&ServerSettings> {
    let shown = cx.try_global::<ServerSettingsShown>();
    shown.and_then(|shown| shown.0.as_ref())
}

/// The title of `thread` in the language the window shows: a workflow's step
/// goes by its name.
pub(super) fn shown_title(thread: &ThreadShell, cx: &App) -> SharedString {
    let title = names::thread_title(thread, tern_ui::text::locale(cx));
    title.into_owned().into()
}

impl Workspace {
    /// Shows the active server's workflows in place of the conversation and
    /// its panel. The page that a thread has the place of comes back as it was.
    pub(super) fn open_workflows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.open_layer(Layer::Workflows, window, cx) else {
            return;
        };
        // The last page can have gone with it open.
        self.set_step_agent_picker_open(false, window, cx);
        let behind = self.stage.pages.workflows().cloned();
        let page = behind.unwrap_or_else(|| {
            let host = Self::workflows_host(cx);
            cx.new(|cx| WorkflowsPage::new(host, window, cx))
        });
        page.focus_handle(cx).focus(window, cx);
        self.stage.pages.insert(id, PageView::Workflows(page));
    }

    /// Opens the workflows, or goes back from them.
    pub(super) fn toggle_workflows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.layers().last().map(|(layer, _)| layer) == Some(Layer::Workflows) {
            self.close_workflows(window, cx);
        } else {
            self.open_workflows(window, cx);
        }
    }

    /// Goes back from the workflows to the view they replaced, with the threads in
    /// the sidebar.
    pub(super) fn close_workflows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_layer(Layer::Workflows, window, cx) {
            return;
        }
        // A thread can have the page's place.
        if self.state.workflows_page().is_some() {
            self.change_pages(PageChange::Close(Layer::Workflows), cx);
            self.stage.chrome.focus_handle.focus(window, cx);
        }
    }

    /// Opens a run of the active server on the page.
    pub(super) fn open_workflow_run(
        &mut self,
        run: WorkflowRunId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_workflows(window, cx);
        self.change_workflows(WorkflowsChange::User(Doing::OpenRun(Some(run))), cx);
        self.show_workflows_anew(cx);
        // It may have been open, without the keys.
        if let Some(page) = self.open_workflows_page() {
            page.focus_handle(cx).focus(window, cx);
        }
    }

    /// Opens the run of the active server that `step` is of, with that step
    /// picked.
    pub(super) fn open_workflow_step(
        &mut self,
        step: WorkflowOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_workflows(window, cx);
        self.change_workflows(WorkflowsChange::OpenStep(step), cx);
        self.show_workflows_anew(cx);
    }

    pub(super) fn change_workflows(&mut self, change: WorkflowsChange, cx: &mut Context<Self>) {
        self.take(Input::Workflows(change), cx);
    }

    /// What the page, and the menus of what the sidebar and the bar over a
    /// step's thread have of its runs, reach the workspace through.
    #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
    pub(super) fn workflows_host(cx: &Context<Self>) -> Rc<dyn Host> {
        Rc::new(WorkspaceHost(cx.weak_entity()))
    }

    /// Has the active server do what a form asks, or say what it wants to know.
    /// The form waits for the answer until the server or the window is gone.
    fn ask_for_form(
        &mut self,
        asks: FormAsks,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<FormAnswer> {
        let form = Unique::fresh();
        let (answers, answer) = oneshot::channel();
        // What has no answer to wait for is answered at once.
        self.stage.pages.forms.insert(form, answers);
        self.change_workflows(WorkflowsChange::Form { form, asks }, cx);
        answer
    }

    /// Names `run` of the active server among every server's, as what is muted
    /// is kept.
    fn scoped_run(&self, run: &WorkflowRunId) -> Option<ServerRun> {
        let server = self.servers().active_key()?.clone();
        Some(ServerRun::new(server, run.clone()))
    }

    /// Mutes `run` of the active server or unmutes it. What the agents of its
    /// steps ask goes by their threads' keys, not by the run's.
    pub(super) fn toggle_run_mute(&mut self, run: &WorkflowRunId, cx: &mut Context<Self>) {
        if let Some(run) = self.scoped_run(run) {
            mutes::toggle(run.key(), cx);
        }
    }

    /// Says over the window that `command` of `server` came to nothing. Not when the page is
    /// on what it was about, which tells of it there, nor there later once it was said.
    pub(super) fn say_workflow_failure(
        &mut self,
        server: ServerId,
        command: CommandId,
        cx: &mut Context<Self>,
    ) {
        let key = self.state.key_of(server);
        let Some((key, of)) = key.and_then(|key| Some((key, self.servers().get(key)?))) else {
            return;
        };
        let workflows = of.workflows();
        let mut sent = workflows.commands().iter();
        // What failed can be over by itself, as with what else was asked of a run that is gone.
        let Some(sent) = sent.find(|sent| sent.id() == command) else {
            return;
        };
        let active = self.servers().is_active(key);
        let page = self.open_workflows_page();
        let page = page.filter(|_| active && self.shown() == Shown::Workflows);
        if page.is_some_and(|page| page.read(cx).tells_of(sent.command(), workflows, cx)) {
            return;
        }
        let name = (!active).then(|| self.server_name(key)).flatten();
        let Some(note) = failure_note(sent, name.as_deref(), cx) else {
            return;
        };
        self.change_workflows(WorkflowsChange::Dismiss { server, command }, cx);
        // The answer came in through the window, which cannot be updated until that is over.
        let window = self.door.window();
        cx.defer(move |cx| {
            // It may have closed meanwhile.
            #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
            let _ = window.update(cx, |_, window, cx| window.push_notification(note, cx));
        });
    }

    /// The page, which has the rename key for the open run.
    pub(super) fn render_workflows_page(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.open_workflows_page()?.clone();
        let keys = div()
            .size_full()
            .on_action(
                cx.listener(|this, _: &RenameThread, window, cx| this.press_rename(window, cx)),
            )
            .capture_key_down(cx.listener(|this, event, window, cx| {
                this.rename_key_down(event, window, cx);
            }));
        Some(keys.child(page).into_any_element())
    }

    /// Draws the page again, whose content the workspace holds.
    pub(super) fn draw_workflows(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.stage.pages.workflows() {
            App::notify(cx, page.entity_id());
        }
    }

    /// What there is to know of what is open on the page, for the right panel.
    /// The page follows what is open as it is asked.
    pub(super) fn render_workflow_inspector(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let page = self
            .open_workflows_page()
            .filter(|_| !self.state.is_open(Layer::Settings))?;
        let (workflows, coordination) = (self.state.workflows(), self.state.coordination());
        page.update(cx, |page, cx| {
            page.render_inspector(workflows, coordination, window, cx)
        })
    }

    /// Shows on the page what it is to open with: the server that became
    /// active, or the run that was opened from elsewhere.
    pub(super) fn show_workflows_anew(&self, cx: &mut Context<Self>) {
        if let Some(page) = self.open_workflows_page() {
            page.update(cx, WorkflowsPage::arrive);
        }
    }

    /// The step that the thread on screen is the thread of, with the thread and
    /// the server of both. One of a run on another machine has no run here.
    fn shown_step(&self) -> Option<(&Workflows, &ThreadShell, &WorkflowOrigin)> {
        let thread = self.selected_thread()?;
        let step = step_of(thread)?;
        let is_here = self.environment() == Some(&step.environment_id);
        is_here.then_some((self.state.workflows()?, thread, step))
    }

    /// The thread panel's section for the workflow run the thread is a step
    /// of.
    pub(super) fn render_workflows_section(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, String)> {
        let (workflows, _, step) = self.shown_step()?;
        let section = thread_panel::workflows_section(workflows, step.clone(), cx);
        Some(section)
    }

    /// The bar over the conversation of a run's step.
    pub(super) fn render_step_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (workflows, thread, step) = self.shown_step()?;
        let threads = &self.shell().threads;
        let app = Self::workflows_host(cx);
        let bar = step_bar::step_bar(&app, workflows, step, &thread.id, threads, cx);
        Some(bar)
    }
}

/// The page's way to the workspace that shows it, which outlives it.
struct WorkspaceHost(WeakEntity<Workspace>);

impl WorkspaceHost {
    fn update(&self, cx: &mut App, change: impl FnOnce(&mut Workspace, &mut Context<Workspace>)) {
        let _ = self.0.update(cx, change);
    }

    fn change(&self, change: WorkflowsChange, cx: &mut App) {
        self.update(cx, |workspace, cx| workspace.change_workflows(change, cx));
    }

    /// Has the active server do this.
    fn act(&self, act: Act, cx: &mut App) {
        self.change(WorkflowsChange::User(Doing::Act(act)), cx);
    }
}

impl Host for WorkspaceHost {
    fn workflows<'a>(&self, cx: &'a App) -> Option<&'a Workflows> {
        self.0.upgrade()?.read(cx).state.workflows()
    }

    fn shell<'a>(&self, cx: &'a App) -> Option<&'a Shell> {
        let server = self.0.upgrade()?.read(cx).servers().active()?;
        Some(server.shell())
    }

    fn is_local(&self, cx: &App) -> bool {
        let workspace = self.0.upgrade();
        workspace.is_some_and(|workspace| workspace.read(cx).on_this_mac())
    }

    fn is_on(&self, cx: &App) -> bool {
        are_on(cx)
    }

    fn autonomy(&self, cx: &App) -> WorkflowAutonomy {
        let settings = settings(cx);
        let autonomy = settings.and_then(|settings| settings.workflow_autonomy);
        autonomy.unwrap_or_default()
    }

    fn open_setting(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.open_settings(window, cx);
            if let Some(page) = workspace.stage.pages.settings() {
                page.update(cx, |page, cx| page.show_labs(window, cx));
            }
        });
    }

    fn servers(&self, cx: &App) -> Vec<ServerChoice> {
        let Some(workspace) = self.0.upgrade() else {
            return Vec::new();
        };
        let workspace = workspace.read(cx);
        workspace
            .server_names()
            .into_iter()
            .map(|(key, name)| ServerChoice {
                active: workspace.servers().is_active(&key),
                key: key.0,
                name: name.into(),
            })
            .collect()
    }

    fn show_server(&self, key: &str, _: &mut Window, cx: &mut App) {
        let key = ServerKey(key.to_owned());
        self.update(cx, |workspace, cx| {
            workspace.switch_server(key, |_, _| {}, cx)
        });
    }

    fn list_place(&self, cx: &App) -> ListPlace {
        let workspace = self.0.upgrade();
        workspace.map_or(ListPlace::Page, |workspace| {
            workspace.read(cx).workflow_list_place()
        })
    }

    fn folds<'a>(&self, cx: &'a App) -> Option<&'a Folds> {
        Some(self.0.upgrade()?.read(cx).state.workflow_folds())
    }

    fn fold(&self, fold: Fold, open: bool, cx: &mut App) {
        self.update(cx, |workspace, cx| workspace.fold_workflows(fold, open, cx));
    }

    fn projects(&self, cx: &App) -> Vec<Project> {
        let workspace = self.0.upgrade();
        workspace.map_or_else(Vec::new, |workspace| workspace.read(cx).listed_projects(cx))
    }

    fn shown_thread<'a>(&self, cx: &'a App) -> Option<&'a ThreadId> {
        self.0.upgrade()?.read(cx).state.selected()
    }

    fn show_page(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |workspace, cx| workspace.open_workflows(window, cx));
    }

    fn coordination<'a>(&self, cx: &'a App) -> Option<&'a Coordination> {
        self.0.upgrade()?.read(cx).state.coordination()
    }

    fn open_run(&self, run: Option<WorkflowRunId>, cx: &mut App) {
        self.change(WorkflowsChange::User(Doing::OpenRun(run)), cx);
    }

    fn open_graph(&self, coordinator: ThreadId, cx: &mut App) {
        self.change(WorkflowsChange::User(Doing::OpenWorkers(coordinator)), cx);
    }

    fn pick_step(&self, step: Option<String>, cx: &mut App) {
        self.change(WorkflowsChange::User(Doing::PickStep(step)), cx);
    }

    fn reload(&self, cx: &mut App) {
        self.change(WorkflowsChange::User(Doing::Reload), cx);
    }

    fn load_older(&self, cx: &mut App) {
        self.change(WorkflowsChange::User(Doing::LoadOlder), cx);
    }

    fn open_thread(&self, thread: WorkflowThread, window: &mut Window, cx: &mut App) {
        let link = ThreadLink {
            environment: thread.environment_id,
            thread: thread.thread_id,
        };
        self.update(cx, |workspace, cx| {
            // The thread lists leave some of a coordinator's workers out.
            let here = workspace.servers().active_key().cloned();
            let here = here.filter(|_| link.environment.is_none());
            let worker = here.map(|server| ServerThread::new(server, link.thread.clone()));
            let open = |workspace: &mut Workspace, cx: &mut Context<Workspace>| {
                if worker.is_some_and(|worker| workspace.open_unlisted_worker(worker, cx)) {
                    workspace.stage.chrome.focus_handle.focus(window, cx);
                } else {
                    workspace.open_thread_link(link, window, cx);
                }
            };
            workspace.open_beside_workflows(open, cx);
        });
    }

    fn close(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |workspace, cx| workspace.close_workflows(window, cx));
    }

    fn write_reason(&self, question: &WorkflowQuestionId, reason: String, cx: &mut App) {
        let question = question.clone();
        self.change(
            WorkflowsChange::User(Doing::WriteReason { question, reason }),
            cx,
        );
    }

    fn answer(&self, question: &WorkflowQuestionId, choice: &str, cx: &mut App) {
        let (question, choice) = (question.clone(), choice.to_owned());
        self.act(Act::Answer { question, choice }, cx);
    }

    fn resume(&self, run: &WorkflowRunId, cx: &mut App) {
        self.act(Act::Resume(run.clone()), cx);
    }

    fn pause(&self, run: &WorkflowRunId, cx: &mut App) {
        self.act(Act::Pause(run.clone()), cx);
    }

    fn cancel(&self, run: &WorkflowRunId, cx: &mut App) {
        self.act(Act::Cancel(run.clone()), cx);
    }

    fn pin(&self, run: &WorkflowRunId, pinned: bool, cx: &mut App) {
        let run = run.clone();
        self.act(Act::Pin { run, pinned }, cx);
    }

    fn rename(&self, run: &WorkflowRunId, title: &str, cx: &mut App) {
        let (run, title) = (run.clone(), title.to_owned());
        self.act(Act::Rename { run, title }, cx);
    }

    fn delete(&self, run: &WorkflowRunId, threads: Vec<ThreadId>, cx: &mut App) {
        let run = run.clone();
        self.act(Act::Delete { run, threads }, cx);
    }

    fn is_muted(&self, run: &WorkflowRunId, cx: &App) -> bool {
        let workspace = self.0.upgrade();
        let run = workspace.and_then(|workspace| workspace.read(cx).scoped_run(run));
        run.is_some_and(|run| mutes::is_muted(&run.key(), cx))
    }

    fn toggle_mute(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |workspace, cx| workspace.toggle_run_mute(run, cx));
    }

    fn edit_agent(&self, editing: AgentEditing, cx: &mut App) {
        self.change(WorkflowsChange::User(Doing::EditAgent(editing)), cx);
    }

    fn change_agents(&self, cx: &mut App) {
        self.act(Act::ChangeAgents, cx);
    }

    fn agent_picker(&self, cx: &App) -> Option<AnyElement> {
        self.0.upgrade()?.read(cx).render_step_agent_picker(cx)
    }

    fn open_agent_picker(&self, open: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.set_step_agent_picker_open(open, window, cx)
        });
    }

    fn dismiss(&self, command: CommandId, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            if let Some(server) = workspace.servers().active().map(state::Server::id) {
                workspace.change_workflows(WorkflowsChange::Dismiss { server, command }, cx);
            }
        });
    }

    fn browse(&self, browsing: Browsing, cx: &mut App) {
        self.change(WorkflowsChange::User(Doing::Browse(browsing)), cx);
    }

    fn follow_definitions(&self, cx: &mut App) {
        self.change(WorkflowsChange::User(Doing::FollowDefinitions), cx);
    }

    fn approve(&self, hash: &str, cx: &mut App) {
        self.act(Act::Approve(hash.to_owned()), cx);
    }

    fn remove_definition(&self, name: &str, cx: &mut App) {
        self.act(Act::RemoveDefinition(name.to_owned()), cx);
    }

    fn current_project(&self, cx: &App) -> Option<ProjectId> {
        let workspace = self.0.upgrade()?;
        let project = workspace.read(cx).screen_project()?;
        Some(project.id.clone())
    }

    fn startable(&self, workflow: &str, cx: &mut App) -> Task<Result<Startable, Unready>> {
        let asks = FormAsks::WhatItTakes(workflow.to_owned());
        let asked = self
            .0
            .update(cx, |workspace, cx| workspace.ask_for_form(asks, cx));
        cx.spawn(async move |_| {
            let answer = match asked {
                Ok(answer) => answer.await.ok(),
                Err(_) => None,
            };
            match answer {
                Some(FormAnswer::Takes(result)) => result,
                // The server went meanwhile.
                Some(FormAnswer::Done(_)) | None => Err(Unready::Failed(Failure::Offline)),
            }
        })
    }

    fn switch_schedule(&self, trigger: &WorkflowTriggerId, on: bool, cx: &mut App) {
        let trigger = trigger.clone();
        self.act(Act::SwitchSchedule { trigger, on }, cx);
    }

    fn delete_schedule(&self, trigger: &WorkflowTriggerId, cx: &mut App) {
        self.act(Act::DeleteSchedule(trigger.clone()), cx);
    }

    fn follow_schedules(&self, cx: &mut App) {
        self.change(WorkflowsChange::User(Doing::FollowSchedules), cx);
    }

    fn carry_out(&self, command: Command, cx: &mut App) -> Task<Result<Done, Failure>> {
        let asks = FormAsks::Do(Box::new(command));
        let sent = self
            .0
            .update(cx, |workspace, cx| workspace.ask_for_form(asks, cx));
        cx.spawn(async move |_| {
            let Ok(answer) = sent else {
                return Err(Failure::Offline);
            };
            match answer.await {
                Ok(FormAnswer::Done(result)) => result,
                // The window or the server went meanwhile, with the command sent.
                Ok(FormAnswer::Takes(_)) | Err(_) => Err(Failure::Unanswered),
            }
        })
    }
}
