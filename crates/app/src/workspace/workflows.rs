//! The Workflows page, which `tern-scheduled-view` draws in place of the
//! conversation, over the active server's workflow runs, the threads its agents
//! started, the library of workflows it has to start and the schedules that
//! start them. It opens from the button over the sidebar, the Go menu, the command
//! palette, from the thread of a run's step, and from an alert about a run. Its
//! list is in the sidebar and hidden with it, or on the page
//! ([`Workspace::workflow_list_place`]).

use std::rc::Rc;

use tern_notifications_view::mutes;
use tern_protocol::ids::{
    ProjectId, ThreadId, WorkflowQuestionId, WorkflowRunId, WorkflowTriggerId,
};
use tern_protocol::server::{ServerSettings, WorkflowAutonomy};
use tern_protocol::shell::WorkflowOrigin;
use tern_protocol::workflow::WorkflowThread;
use tern_scheduled::coordination::{self, Coordination};
use tern_scheduled::workflows::launch::{Startable, Unready};
use tern_scheduled::workflows::older::OlderPage;
use tern_scheduled::workflows::sidebar::{Fold, Folds};
use tern_scheduled::workflows::state::agents::AgentEditing;
use tern_scheduled::workflows::state::library::{Browsing, Reading, Sample};
use tern_scheduled::workflows::state::{CommandId, OpenRun, Workflows};
use tern_scheduled::workflows::{Command, Done, Failure, names, server, step_of};
use tern_scheduled_view::workflows::{
    Host, ListPlace, Project, ServerChoice, WorkflowsPage, failure_note,
};
use tern_scheduled_view::{step_bar, thread_panel};
use tern_sidebar_view::footer::Shown;

use super::*;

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
        // What covers the whole window makes way for it.
        self.close_usage(window, cx);
        if self.settings.is_some() {
            self.close_settings(window, cx);
        }
        if self.workflows.is_some() {
            return;
        }
        self.error = None;
        let behind = self.take_workflows_list();
        self.focus_before_workflows = self.replace_page(window, cx);
        // The last page can have gone with it open.
        self.set_step_agent_picker_open(false, window, cx);
        let page = behind.unwrap_or_else(|| {
            let host = Self::workflows_host(cx);
            cx.new(|cx| WorkflowsPage::new(host, window, cx))
        });
        page.focus_handle(cx).focus(window, cx);
        self.workflows = Some(page);
        cx.notify();
    }

    /// Opens the workflows, or goes back from them.
    pub(super) fn toggle_workflows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let covered = self.settings.is_some() || self.usage.is_some();
        if self.workflows.is_some() && !covered {
            self.close_workflows(window, cx);
        } else {
            self.open_workflows(window, cx);
        }
    }

    /// Goes back from the workflows to the view they replaced, with the threads in
    /// the sidebar.
    pub(super) fn close_workflows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_behind = self.take_workflows_list().is_some();
        if self.workflows.take().is_none() {
            if was_behind {
                self.focus_handle.focus(window, cx);
                cx.notify();
            }
            return;
        }
        self.leave_workflows();
        match self.focus_before_workflows.take() {
            Some(before) => before.focus(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
        cx.notify();
    }

    /// Opens a run of the active server on the page.
    pub(super) fn open_workflow_run(
        &mut self,
        run: WorkflowRunId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_workflows(window, cx);
        self.follow_workflow_run(Some(run));
        self.show_workflows_anew(cx);
        // It may have been open, without the keys.
        if let Some(page) = &self.workflows {
            page.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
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
        self.follow_workflow_run(Some(step.run_id));
        if let Some(server) = self.servers.active_mut() {
            server.workflows.pick_step(Some(step.step));
        }
        self.show_workflows_anew(cx);
    }

    /// Follows the steps of a run of the active server, or of none, in place of
    /// what was open.
    pub(super) fn follow_workflow_run(&mut self, run: Option<WorkflowRunId>) {
        let Some(server) = self.servers.active_mut() else {
            return;
        };
        server.coordination.open(None);
        if run.is_some() || server.workflows.open_run().is_some() {
            server::open(&mut server.workflows, &server.backend, run);
        }
    }

    /// Lets go of what was open on the page.
    pub(super) fn leave_workflows(&mut self) {
        self.follow_workflow_run(None);
        if let Some(server) = self.servers.active_mut() {
            // Nothing that is left is read.
            drop(server::browse(
                &mut server.workflows,
                &server.backend,
                Browsing::Leave,
                None,
            ));
        }
    }

    /// Takes in what the user does in the active server's library.
    fn browse_workflows(&mut self, browsing: Browsing, cx: &mut Context<Self>) {
        let sample = self.workflow_sample();
        let Some(server) = self.servers.active_mut() else {
            return;
        };
        let (workflows, backend) = (&mut server.workflows, &server.backend);
        let reading = server::browse(workflows, backend, browsing, sample.as_ref());
        self.take_reading(reading, cx);
        self.draw_workflows(cx);
    }

    /// Reads the workflow that is open in the active server's library, unless
    /// it was read. What to ask can depend on anything that the server sent.
    pub(super) fn read_workflow(&mut self, cx: &mut Context<Self>) {
        if self.workflows.is_none() {
            return;
        }
        let sample = self.workflow_sample();
        if let Some(server) = self.servers.active_mut() {
            let (workflows, backend) = (&mut server.workflows, &server.backend);
            let reading = server::read(workflows, backend, sample.as_ref());
            self.take_reading(reading, cx);
        }
    }

    fn take_reading(
        &mut self,
        reading: Option<impl Future<Output = Reading> + 'static>,
        cx: &mut Context<Self>,
    ) {
        let (Some(reading), Some(key)) = (reading, self.servers.active_key().cloned()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let reading = reading.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(server) = this.servers.get_mut(&key) {
                    server.workflows.take_read(reading);
                    this.draw_workflows(cx);
                }
            });
        })
        .detach();
    }

    /// A project of the active server with the models that can run there, which
    /// the plans of tern's own workflows are asked with.
    fn workflow_sample(&self) -> Option<Sample> {
        let projects = self.shell().projects.iter();
        let project = projects
            .filter(|project| project.archived_at.is_none())
            .min_by_key(|project| self.is_no_project_here(project))?;
        let models: Vec<_> = self.models.iter().map(ModelChoice::selection).collect();
        (!models.is_empty()).then(|| Sample {
            project: project.id.clone(),
            models,
        })
    }

    /// Asks the active server for the next page of the runs that ended.
    fn load_older_workflow_runs(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.servers.active_key().cloned() else {
            return;
        };
        if let Some(server) = self.servers.get_mut(&key) {
            let page = server::load_older(&mut server.workflows, &server.backend);
            self.take_older_workflow_runs(key, page, cx);
        }
    }

    /// Asks the server at `key` again for what a person made of the runs that
    /// ended, as it sent its runs (`server::recheck`).
    pub(super) fn recheck_workflows(&mut self, key: &ServerKey, cx: &mut Context<Self>) {
        if let Some(server) = self.servers.get_mut(key) {
            let page = server::recheck(&mut server.workflows, &server.backend);
            self.take_older_workflow_runs(key.clone(), page, cx);
        }
    }

    fn take_older_workflow_runs(
        &mut self,
        key: ServerKey,
        page: Option<impl Future<Output = OlderPage> + 'static>,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = page else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let page = page.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(server) = this.servers.get_mut(&key) {
                    server.workflows.take_older(page);
                    this.draw_workflows(cx);
                }
            });
        })
        .detach();
        self.draw_workflows(cx);
    }

    /// What the page, and the menus of what the sidebar and the bar over a
    /// step's thread have of its runs, reach the workspace through.
    #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
    pub(super) fn workflows_host(cx: &Context<Self>) -> Rc<dyn Host> {
        Rc::new(WorkspaceHost(cx.weak_entity()))
    }

    /// Sends the command `decide` makes of the active server's workflows, if
    /// any, and takes in the answer.
    fn send_workflow_command(
        &mut self,
        decide: impl FnOnce(&mut Workflows) -> Option<Command>,
        cx: &mut Context<Self>,
    ) {
        self.send_workflow_command_then(decide, |_, _, _| {}, cx);
    }

    /// As [`Self::send_workflow_command`], and goes on with `then` on its server
    /// once it is done.
    fn send_workflow_command_then(
        &mut self,
        decide: impl FnOnce(&mut Workflows) -> Option<Command>,
        then: impl FnOnce(&mut Self, &ServerKey, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.servers.active_key().cloned() else {
            return;
        };
        let Some(server) = self.servers.get_mut(&key) else {
            return;
        };
        let sent = decide(&mut server.workflows).and_then(|command| {
            let sent = command.clone();
            let answer = server::send(&mut server.workflows, &server.backend, command)?;
            Some((sent, answer))
        });
        // What was decided shows also when nothing was sent, as a reason that
        // is missing.
        self.draw_workflows(cx);
        let Some((sent, answer)) = sent else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            // The window can have closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                if let Some(server) = this.servers.get_mut(&key) {
                    let done = server.workflows.finish(answer);
                    if done.is_some() {
                        then(this, &key, cx);
                    }
                    this.say_workflow_failure(&key, &sent, cx);
                    this.tell_of_workflows(&key, cx);
                    this.draw_workflows(cx);
                    // The thread panel says how the thread's run stands.
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Deletes `run` of the active server, and `threads` of its steps once it is
    /// gone. The page leaves it.
    fn delete_workflow_run(
        &mut self,
        run: WorkflowRunId,
        threads: Vec<ThreadId>,
        cx: &mut Context<Self>,
    ) {
        let deleted = run.clone();
        let then = move |this: &mut Self, key: &ServerKey, _: &mut Context<Self>| {
            this.workflow_run_deleted(key, &deleted, threads)
        };
        self.send_workflow_command_then(|workflows| workflows.delete(&run), then, cx);
    }

    fn workflow_run_deleted(
        &mut self,
        key: &ServerKey,
        run: &WorkflowRunId,
        threads: Vec<ThreadId>,
    ) {
        let Some(server) = self.servers.get(key) else {
            return;
        };
        for thread in threads {
            server.backend.dispatch(command::delete_thread(thread));
        }
        let open = server.workflows.open_run().map(OpenRun::id);
        if open == Some(run) && self.servers.is_active(key) {
            self.follow_workflow_run(None);
        }
    }

    /// Names `run` of the active server among every server's, as what is muted
    /// is kept.
    fn scoped_run(&self, run: &WorkflowRunId) -> Option<ServerRun> {
        let server = self.servers.active_key()?.clone();
        Some(ServerRun::new(server, run.clone()))
    }

    /// Mutes `run` of the active server or unmutes it. What the agents of its
    /// steps ask goes by their threads' keys, not by the run's.
    pub(super) fn toggle_run_mute(&mut self, run: &WorkflowRunId, cx: &mut App) {
        if let Some(run) = self.scoped_run(run) {
            mutes::toggle(run.key(), cx);
            self.tell_of_steps(&run.server, cx);
        }
    }

    /// Says over the window that `command`, sent to the server at `key`, came to
    /// nothing, if it did. Not when the page is on what it was about, which tells
    /// of it there, nor there later once it was said.
    fn say_workflow_failure(&mut self, key: &ServerKey, command: &Command, cx: &mut Context<Self>) {
        let Some(server) = self.servers.get(key) else {
            return;
        };
        let active = self.servers.is_active(key);
        let page = self.workflows.as_ref();
        let page = page.filter(|_| active && self.shown() == Shown::Workflows);
        if page.is_some_and(|page| page.read(cx).tells_of(command, &server.workflows, cx)) {
            return;
        }
        let name = (!active).then(|| self.server_name(key)).flatten();
        let mut sent = server.workflows.commands().iter();
        let said = sent
            .find(|sent| sent.command() == command)
            .and_then(|sent| Some((sent.id(), failure_note(sent, name.as_deref(), cx)?)));
        let Some((id, note)) = said else {
            return;
        };
        if let Some(server) = self.servers.get_mut(key) {
            server.workflows.dismiss(id);
        }
        // The window goes with the workspace.
        #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
        let _ = self.window.update(cx, |_, window, cx| {
            window.push_notification(note, cx);
        });
    }

    /// Sends `command` to the active server for a form, and answers with what
    /// came of it.
    fn carry_out_workflow_command(
        &mut self,
        command: Command,
        cx: &mut Context<Self>,
    ) -> Task<Result<Done, Failure>> {
        let key = self.servers.active_key().cloned();
        let sent = key.and_then(|key| {
            let server = self.servers.get_mut(&key)?;
            let answer = server::send(&mut server.workflows, &server.backend, command)?;
            Some((key, answer))
        });
        let Some((key, answer)) = sent else {
            return Task::ready(Err(Failure::Offline));
        };
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let done = this.update(cx, |this, cx| {
                let server = this.servers.get_mut(&key)?;
                let done = server.workflows.finish_asked(answer);
                this.draw_workflows(cx);
                Some(done)
            });
            // The window or the server went meanwhile, with the command sent.
            done.ok().flatten().unwrap_or(Err(Failure::Unanswered))
        })
    }

    /// The page, which has the rename key for the open run.
    pub(super) fn render_workflows_page(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.workflows.clone()?;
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
    pub(super) fn draw_workflows(&self, cx: &mut Context<Self>) {
        if let Some(page) = self.workflows_page() {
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
            .workflows
            .as_ref()
            .filter(|_| self.settings.is_none())?;
        let server = self.servers.active();
        let (workflows, coordination) = match server {
            Some(server) => (Some(&server.workflows), Some(&server.coordination)),
            None => (None, None),
        };
        page.update(cx, |page, cx| {
            page.render_inspector(workflows, coordination, window, cx)
        })
    }

    /// Shows on the page what it is to open with: the server that became
    /// active, or the run that was opened from elsewhere.
    pub(super) fn show_workflows_anew(&self, cx: &mut Context<Self>) {
        if let Some(page) = &self.workflows {
            page.update(cx, WorkflowsPage::arrive);
        }
    }

    /// The step that the thread on screen is the thread of, with the thread and
    /// the server of both. One of a run on another machine has no run here.
    fn shown_step(&self) -> Option<(&Server, &ThreadShell, &WorkflowOrigin)> {
        let thread = self.selected_thread().filter(|_| self.draft.is_none())?;
        let step = step_of(thread)?;
        let is_here = self.environment() == Some(&step.environment_id);
        is_here.then_some((self.servers.active()?, thread, step))
    }

    /// The thread panel's section for the workflow run the thread is a step
    /// of.
    pub(super) fn render_workflows_section(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, String)> {
        let (server, _, step) = self.shown_step()?;
        let section = thread_panel::workflows_section(&server.workflows, step.clone(), cx);
        Some(section)
    }

    /// The bar over the conversation of a run's step.
    pub(super) fn render_step_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (server, thread, step) = self.shown_step()?;
        let threads = &server.shell.threads;
        let app = Self::workflows_host(cx);
        let bar = step_bar::step_bar(&app, &server.workflows, step, &thread.id, threads, cx);
        Some(bar)
    }
}

/// The page's way to the workspace that shows it, which outlives it.
struct WorkspaceHost(WeakEntity<Workspace>);

impl WorkspaceHost {
    fn update(&self, cx: &mut App, change: impl FnOnce(&mut Workspace, &mut Context<Workspace>)) {
        let _ = self.0.update(cx, change);
    }

    /// Changes the active server's workflows, then draws them.
    fn change(&self, cx: &mut App, change: impl FnOnce(&mut Server)) {
        self.update(cx, |workspace, cx| {
            if let Some(server) = workspace.servers.active_mut() {
                change(server);
                workspace.draw_workflows(cx);
            }
        });
    }
}

impl Host for WorkspaceHost {
    fn workflows<'a>(&self, cx: &'a App) -> Option<&'a Workflows> {
        let server = self.0.upgrade()?.read(cx).servers.active()?;
        Some(&server.workflows)
    }

    fn shell<'a>(&self, cx: &'a App) -> Option<&'a Shell> {
        let server = self.0.upgrade()?.read(cx).servers.active()?;
        Some(&server.shell)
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
            if let Some((page, _)) = &workspace.settings {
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
                active: workspace.servers.is_active(&key),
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
            workspace.read(cx).workflow_list_place(cx)
        })
    }

    fn folds<'a>(&self, cx: &'a App) -> Option<&'a Folds> {
        Some(self.0.upgrade()?.read(cx).workflow_folds())
    }

    fn fold(&self, fold: Fold, open: bool, cx: &mut App) {
        self.update(cx, |workspace, cx| workspace.fold_workflows(fold, open, cx));
    }

    fn projects(&self, cx: &App) -> Vec<Project> {
        let workspace = self.0.upgrade();
        workspace.map_or_else(Vec::new, |workspace| workspace.read(cx).listed_projects(cx))
    }

    fn shown_thread<'a>(&self, cx: &'a App) -> Option<&'a ThreadId> {
        self.0.upgrade()?.read(cx).selected.as_ref()
    }

    fn show_page(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |workspace, cx| workspace.open_workflows(window, cx));
    }

    fn coordination<'a>(&self, cx: &'a App) -> Option<&'a Coordination> {
        let server = self.0.upgrade()?.read(cx).servers.active()?;
        Some(&server.coordination)
    }

    fn open_run(&self, run: Option<WorkflowRunId>, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.follow_workflow_run(run);
            workspace.draw_workflows(cx);
            // The alerts about it have been seen.
            cx.notify();
        });
    }

    fn open_graph(&self, coordinator: ThreadId, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.follow_workflow_run(None);
            if let Some(server) = workspace.servers.active_mut() {
                server.coordination.open(Some(coordinator));
                workspace.draw_workflows(cx);
                cx.notify();
            }
        });
    }

    fn pick_step(&self, step: Option<String>, cx: &mut App) {
        self.change(cx, |server| server.workflows.pick_step(step));
    }

    fn reload(&self, cx: &mut App) {
        self.change(cx, |server| {
            server::reload(&mut server.workflows, &server.backend);
            coordination::reload(&mut server.coordination, &server.backend);
        });
    }

    fn load_older(&self, cx: &mut App) {
        self.update(cx, Workspace::load_older_workflow_runs);
    }

    fn open_thread(&self, thread: WorkflowThread, window: &mut Window, cx: &mut App) {
        let link = ThreadLink {
            environment: thread.environment_id,
            thread: thread.thread_id,
        };
        self.update(cx, |workspace, cx| {
            // The thread lists leave some of a coordinator's workers out.
            let here = workspace.servers.active_key().cloned();
            let here = here.filter(|_| link.environment.is_none());
            let worker = here.map(|server| ServerThread::new(server, link.thread.clone()));
            let open = |workspace: &mut Workspace, cx: &mut Context<Workspace>| {
                if worker.is_some_and(|worker| workspace.open_unlisted_worker(worker, cx)) {
                    workspace.focus_handle.focus(window, cx);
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
        self.change(cx, |server| server.workflows.write_reason(question, reason));
    }

    fn answer(&self, question: &WorkflowQuestionId, choice: &str, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.send_workflow_command(|workflows| workflows.answer(question, choice), cx)
        });
    }

    fn resume(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.send_workflow_command(|workflows| workflows.resume(run), cx)
        });
    }

    fn pause(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.send_workflow_command(|workflows| workflows.pause(run), cx)
        });
    }

    fn cancel(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.send_workflow_command(|workflows| workflows.cancel(run), cx)
        });
    }

    fn pin(&self, run: &WorkflowRunId, pinned: bool, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.send_workflow_command(|workflows| workflows.pin(run, pinned), cx)
        });
    }

    fn rename(&self, run: &WorkflowRunId, title: &str, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.send_workflow_command(|workflows| workflows.rename(run, title), cx)
        });
    }

    fn delete(&self, run: &WorkflowRunId, threads: Vec<ThreadId>, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.delete_workflow_run(run.clone(), threads, cx)
        });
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
        self.update(cx, |workspace, cx| workspace.edit_step_agent(editing, cx));
    }

    fn change_agents(&self, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.send_workflow_command(|workflows| workflows.change_agents(), cx)
        });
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
        self.change(cx, |server| server.workflows.dismiss(command));
    }

    fn browse(&self, browsing: Browsing, cx: &mut App) {
        self.update(cx, |workspace, cx| workspace.browse_workflows(browsing, cx));
    }

    fn follow_definitions(&self, cx: &mut App) {
        self.change(cx, |server| {
            server::follow_definitions(&mut server.workflows, &server.backend)
        });
    }

    fn approve(&self, hash: &str, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.send_workflow_command(|workflows| workflows.approve(hash), cx)
        });
    }

    fn remove_definition(&self, name: &str, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.send_workflow_command(|workflows| workflows.remove_definition(name), cx)
        });
    }

    fn current_project(&self, cx: &App) -> Option<ProjectId> {
        let workspace = self.0.upgrade()?;
        let project = workspace.read(cx).screen_project()?;
        Some(project.id.clone())
    }

    fn startable(&self, workflow: &str, cx: &mut App) -> Task<Result<Startable, Unready>> {
        let asked = self.0.upgrade().and_then(|workspace| {
            let workspace = workspace.read(cx);
            let server = workspace.servers.active()?;
            let sample = workspace.workflow_sample();
            let (workflows, backend) = (&server.workflows, &server.backend);
            Some(server::startable(
                workflows,
                backend,
                workflow,
                sample.as_ref(),
            ))
        });
        match asked {
            Some(asked) => cx.spawn(async move |_| asked.await),
            None => Task::ready(Err(Unready::Failed(Failure::Offline))),
        }
    }

    fn switch_schedule(&self, trigger: &WorkflowTriggerId, on: bool, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.send_workflow_command(|workflows| workflows.switch_schedule(trigger, on), cx)
        });
    }

    fn delete_schedule(&self, trigger: &WorkflowTriggerId, cx: &mut App) {
        self.update(cx, |workspace, cx| {
            workspace.send_workflow_command(|workflows| workflows.delete_schedule(trigger), cx)
        });
    }

    fn follow_schedules(&self, cx: &mut App) {
        self.change(cx, |server| {
            server::follow_triggers(&mut server.workflows, &server.backend)
        });
    }

    fn carry_out(&self, command: Command, cx: &mut App) -> Task<Result<Done, Failure>> {
        let sent = self.0.update(cx, |workspace, cx| {
            workspace.carry_out_workflow_command(command, cx)
        });
        sent.unwrap_or_else(|_| Task::ready(Err(Failure::Offline)))
    }
}
