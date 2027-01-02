//! The active server's scheduled tasks, as the settings page reaches them.

use std::collections::HashMap;

use super::*;
use tern_git::branches;
use tern_protocol::scheduled_task::ScheduledTask;
use tern_protocol::vcs::ListRefsResult;
use tern_scheduled::schedule::latest_run_thread;
use tern_scheduled_view::host::{Ask, OfServer, ServerId, TaskChoices, TaskProject};

impl Workspace {
    /// Shows the active server's scheduled tasks in the settings and in the conversations.
    pub(super) fn show_scheduled(&self, cx: &mut Context<Self>) {
        let server = self.servers().active();
        let tasks = server.map(|server| server.scheduled().clone());
        let content = &self.stage.pages.tasks;
        content.update(cx, |content, cx| content.show_tasks(tasks, cx));
    }

    /// Gives the forms what a task on the active server can be made of.
    pub(super) fn show_task_choices(&self, cx: &mut Context<Self>) {
        let server = self.tasks_of_server(cx);
        let content = &self.stage.pages.tasks;
        if content.update(cx, |content, cx| content.show_server(server, cx)) {
            // The dialogs are drawn with the window.
            cx.notify();
        }
    }

    /// `None` without a server.
    fn tasks_of_server(&self, cx: &Context<Self>) -> Option<OfServer> {
        let server = self.servers().active()?;
        let id = ServerId {
            address: self.servers().active_key()?.origin().to_owned(),
            environment: self.environment().map(str::to_owned),
        };
        let latest_run = |task: &ScheduledTask| {
            let thread = latest_run_thread(task, &self.shell().threads)?;
            Some((task.id.clone(), thread.clone()))
        };
        let latest_runs = match server.scheduled() {
            ScheduledState::Loaded(list) => list.tasks.iter().filter_map(latest_run).collect(),
            ScheduledState::Loading | ScheduledState::Unavailable => HashMap::new(),
        };
        let of = server.id();
        let named = move |ask| (of, ask);
        Some(OfServer {
            id: Some(id),
            choices: self.task_choices(),
            latest_runs,
            asks: self.sending(named, Self::take_task_ask, cx),
        })
    }

    /// Does what the user asked of the tasks while `server` was on screen.
    fn take_task_ask(
        &mut self,
        (server, ask): (state::ServerId, Ask),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ask {
            Ask::Call(call, reply) => {
                if let Some(backend) = self.runs.backend(server) {
                    let answer = tern_scheduled::server::call(backend, call);
                    Self::pass_on(async { Some(answer.await) }, reply, cx);
                }
            }
            Ask::FindBase(cwd, reply) => {
                if let Some(backend) = self.runs.backend(server) {
                    let found = backend.find_refs(cwd);
                    let base = async { found.await.ok()?.ok().map(default_base) };
                    Self::pass_on(base, reply, cx);
                }
            }
            Ask::OpenThread(thread) => self.open_run_thread(thread, window, cx),
        }
    }

    fn task_choices(&self) -> TaskChoices {
        let mut projects: Vec<_> = self
            .shell()
            .projects
            .iter()
            .filter(|project| project.archived_at.is_none())
            .collect();
        // A new task starts with the first, which is a project if there is one.
        projects.sort_by_key(|project| self.is_no_project_here(project));
        let defaults = projects.iter().filter_map(|project| {
            let new = new_thread::Overrides::default();
            let (model, _, _) = self.state.settings_of_new(&project.id, &new)?;
            Some((project.id.clone(), model))
        });
        TaskChoices {
            connected: self.is_connected(),
            defaults: defaults.collect(),
            projects: projects
                .into_iter()
                .map(|project| TaskProject {
                    id: project.id.clone(),
                    title: project.title.clone(),
                    root: project.workspace_root.clone(),
                })
                .collect(),
            models: self.state.models().to_vec(),
        }
    }

    /// Opens the settings at the scheduled tasks, and the form for a new one
    /// when `new` says so.
    pub fn open_scheduled_tasks(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some(page) = self.stage.pages.settings() {
            page.update(cx, |page, cx| page.show_scheduled_tasks(new, window, cx));
        }
    }

    /// Leaves the settings for `thread`, if it is still listed.
    fn open_run_thread(&mut self, thread: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.shell().threads.iter().any(|row| row.id == thread) {
            return;
        }
        self.change_pages(PageChange::Close(Layer::Settings), cx);
        self.stage.chrome.focus_handle.focus(window, cx);
        self.select(Some(thread), cx);
    }
}

fn workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
}

/// The branch a project's runs branch from, and whether its folder is in a
/// repository.
fn default_base(found: ListRefsResult) -> (Option<String>, bool) {
    let refs = branches::Refs::from(found);
    let base = branches::default_base(&refs.refs).map(str::to_owned);
    (base, refs.is_repo)
}

/// The selection that picks `choice` for a task in place of `current`, with
/// the options the user last chose for it, as the model picker brings them.
pub(super) fn pick_model(
    choice: &ModelChoice,
    current: Option<&ModelSelection>,
    cx: &App,
) -> ModelSelection {
    prefs::get(cx).model_options.selection(choice, current)
}

/// The title of `thread` on the server on screen, when the sidebar holds it.
pub fn thread_title(thread: &ThreadId, cx: &App) -> Option<String> {
    workspace(cx)?.read(cx).title_of(thread, cx)
}

impl Workspace {
    /// The same, for the window itself.
    fn title_of(&self, thread: &ThreadId, cx: &App) -> Option<String> {
        let row = self.servers().active()?.thread(thread)?;
        let title = workflows::shown_title(row, cx).trim().to_owned();
        (!title.is_empty()).then_some(title)
    }

    /// Has the conversations drawn again that name a thread whose title is another by now. A
    /// title goes by the server's row and by the language, and for another one of that they are
    /// drawn again anyway. So none is looked up while the rows are the same.
    pub(super) fn follow_titles(&self, cx: &mut Context<Self>) {
        let Some(rows) = self.servers().active().map(state::Server::rows_revision) else {
            return;
        };
        for view in self.stage.conversations.views() {
            let conversation = view.read(cx).conversation().clone();
            let named = conversation.read(cx).named_threads(rows);
            let titles: Vec<_> = named.map(|thread| self.title_of(thread, cx)).collect();
            if !titles.is_empty() {
                conversation.update(cx, |conversation, cx| {
                    conversation.titles_are(titles, rows, cx);
                });
            }
        }
    }
}

/// Leaves the settings for `thread`.
pub fn open_thread(thread: ThreadId, window: &mut Window, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |workspace, cx| {
            workspace.open_run_thread(thread, window, cx)
        });
    }
}

#[cfg(test)]
mod tests;
