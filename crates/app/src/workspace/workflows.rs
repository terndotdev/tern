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
use tern_protocol::ids::{ProjectId, ThreadId, WorkflowRunId};
use tern_protocol::server::{ServerSettings, WorkflowAutonomy};
use tern_protocol::shell::WorkflowOrigin;
use tern_protocol::workflow::WorkflowThread;
use tern_scheduled::coordination::Coordination;
use tern_scheduled::workflows::doing::Doing;
use tern_scheduled::workflows::shown::WorkflowsOf;
use tern_scheduled::workflows::sidebar::Folds;
use tern_scheduled::workflows::state::{CommandId, Workflows};
use tern_scheduled::workflows::{names, step_of};
use tern_scheduled_view::workflows::{
    Host, Link, ListPlace, PageAsk, Project, ServerChoice, WorkflowsPage, failure_note,
};
use tern_scheduled_view::{step_bar, thread_panel};
use tern_sidebar_view::card::{Badge, project_badge};
use tern_sidebar_view::footer::Shown;

use super::*;
use crate::state::WorkflowsChange;

pub(super) mod agent_picker;
#[cfg(test)]
pub(super) mod tests;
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
            let link = self.workflows_link(cx);
            cx.new(|cx| WorkflowsPage::new(link, window, cx))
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

    /// The way of the page to the server on screen, which it and the bar over a step have
    /// until another one is there.
    fn workflows_link(&mut self, cx: &mut Context<Self>) -> Rc<Link> {
        let of = self.state.workflows_of();
        let last = self.stage.pages.workflows_link.as_ref();
        if let Some(link) = last.filter(|link| link.of() == of.as_ref()) {
            return link.clone();
        }
        let named = of.clone();
        let asks = self.sending(move |ask| (named.clone(), ask), Self::on_workflows_page, cx);
        let host = Rc::new(WorkspaceHost::new(cx));
        let link = Rc::new(Link::new(of, host, asks));
        self.stage.pages.workflows_link = Some(link.clone());
        link
    }

    /// Draws the page again for what it shows now, which can be of another server.
    pub(super) fn show_workflows(&mut self, cx: &mut Context<Self>) {
        let link = self.workflows_link(cx);
        if let Some(page) = self.stage.pages.workflows() {
            page.update(cx, |page, cx| page.ask_by(&link, cx));
        }
    }

    /// Does what was asked on the page, or by the bar over a step, while the server `of` was
    /// on screen.
    fn on_workflows_page(
        &mut self,
        (of, ask): (Option<WorkflowsOf>, PageAsk),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if of != self.state.workflows_of() {
            // Another server can have the same runs and workflows.
            if let PageAsk::Form { asks, answer } = ask {
                // The form can have closed.
                let _ = answer.send(asks.offline());
            }
            return;
        }
        match ask {
            PageAsk::Do(doing) => self.change_workflows(WorkflowsChange::User(doing), cx),
            PageAsk::Form { asks, answer } => {
                let form = Unique::fresh();
                // What has no answer to wait for is answered at once.
                self.stage.pages.forms.insert(form, answer);
                self.change_workflows(WorkflowsChange::Form { form, asks }, cx);
            }
            PageAsk::OpenAgentPicker(open) => self.set_step_agent_picker_open(open, window, cx),
            PageAsk::ToggleMute(run) => self.toggle_run_mute(&run, cx),
            PageAsk::Fold { fold, open } => {
                self.change_pages(PageChange::Fold { fold, open }, cx);
                self.draw_workflows(cx);
            }
            PageAsk::OpenThread(thread) => self.open_workflow_thread(thread, window, cx),
            PageAsk::ShowServer(key) => self.switch_server(ServerKey(key), |_, _| {}, cx),
            PageAsk::OpenSetting => {
                self.open_settings(window, cx);
                if let Some(page) = self.stage.pages.settings() {
                    page.update(cx, |page, cx| page.show_labs(window, cx));
                }
            }
            PageAsk::ShowPage => self.open_workflows(window, cx),
            PageAsk::Close => self.close_workflows(window, cx),
        }
    }

    /// Leaves the page for the thread a step works in, or one that a coordinator has.
    fn open_workflow_thread(
        &mut self,
        thread: WorkflowThread,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let link = ThreadLink {
            environment: thread.environment_id,
            thread: thread.thread_id,
        };
        // The thread lists leave some of a coordinator's workers out.
        let here = self.servers().active_key().cloned();
        let here = here.filter(|_| link.environment.is_none());
        let worker = here.map(|server| ServerThread::new(server, link.thread.clone()));
        let open = |this: &mut Self, cx: &mut Context<Self>| {
            if worker.is_some_and(|worker| this.open_unlisted_worker(worker, cx)) {
                this.stage.chrome.focus_handle.focus(window, cx);
            } else {
                this.open_thread_link(link, window, cx);
            }
        };
        self.open_beside_workflows(open, cx);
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
        let link = self.stage.pages.workflows_link.as_ref()?;
        let bar = step_bar::step_bar(link, workflows, step, &thread.id, threads, cx);
        Some(bar)
    }
}

/// What the page reads of the workspace that shows it, which outlives it.
struct WorkspaceHost(WeakEntity<Workspace>);

impl WorkspaceHost {
    #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
    fn new(cx: &Context<Workspace>) -> Self {
        Self(cx.weak_entity())
    }
}

impl Host for WorkspaceHost {
    fn of(&self, cx: &App) -> Option<WorkflowsOf> {
        self.0.upgrade()?.read(cx).state.workflows_of()
    }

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

    fn list_place(&self, cx: &App) -> ListPlace {
        let workspace = self.0.upgrade();
        workspace.map_or(ListPlace::Page, |workspace| {
            workspace.read(cx).workflow_list_place()
        })
    }

    fn folds<'a>(&self, cx: &'a App) -> Option<&'a Folds> {
        Some(self.0.upgrade()?.read(cx).state.workflow_folds())
    }

    fn projects(&self, cx: &App) -> Vec<Project> {
        let workspace = self.0.upgrade();
        workspace.map_or_else(Vec::new, |workspace| workspace.read(cx).listed_projects(cx))
    }

    fn badge(&self, project: &Project, cx: &App) -> Option<AnyElement> {
        let badge = match project.is_none {
            true => Badge::NoProject,
            false => Badge::Project(&project.name),
        };
        Some(project_badge(badge, cx).into_any_element())
    }

    fn shown_thread<'a>(&self, cx: &'a App) -> Option<&'a ThreadId> {
        self.0.upgrade()?.read(cx).state.selected()
    }

    fn coordination<'a>(&self, cx: &'a App) -> Option<&'a Coordination> {
        self.0.upgrade()?.read(cx).state.coordination()
    }

    fn is_muted(&self, run: &WorkflowRunId, cx: &App) -> bool {
        let workspace = self.0.upgrade();
        let run = workspace.and_then(|workspace| workspace.read(cx).scoped_run(run));
        run.is_some_and(|run| mutes::is_muted(&run.key(), cx))
    }

    fn agent_picker(&self, cx: &App) -> Option<AnyElement> {
        self.0.upgrade()?.read(cx).render_step_agent_picker(cx)
    }

    fn current_project(&self, cx: &App) -> Option<ProjectId> {
        let workspace = self.0.upgrade()?;
        let project = workspace.read(cx).screen_project()?;
        Some(project.id.clone())
    }
}
