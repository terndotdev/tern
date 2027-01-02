//! The active server's scheduled tasks, as the settings page reaches them.

use super::*;
use tern_git::branches;
use tern_protocol::scheduled_task::ScheduledTask;
use tern_protocol::vcs::ListRefsResult;
use tern_scheduled_view::host::{Host, ServerId, TaskChoices, TaskProject};

impl Workspace {
    /// Shows the active server's scheduled tasks on the settings page.
    pub(super) fn show_scheduled(&self, cx: &mut Context<Self>) {
        let server = self.servers().active();
        let tasks = server.map(|server| server.scheduled().clone());
        cx.set_global(ScheduledTasksShown(tasks));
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
        TaskChoices {
            connected: self.is_connected(),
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

/// Lets the scheduled tasks section reach the active server and the
/// threads.
pub fn install_scheduled(cx: &mut App) {
    cx.set_global(Host {
        server,
        backend,
        task_choices,
        default_task_model,
        task_model,
        latest_run_thread,
        open_thread,
        default_base,
    });
}

/// Which server is active, if there is one.
fn server(cx: &App) -> Option<ServerId> {
    let workspace = workspace(cx)?;
    let workspace = workspace.read(cx);
    Some(ServerId {
        address: workspace.servers().active_key()?.origin().to_owned(),
        environment: workspace.environment().map(str::to_owned),
    })
}

/// The active server's backend, if there is one.
fn backend(cx: &App) -> Option<tern_backend::Backend> {
    workspace(cx)?.read(cx).backend().cloned()
}

/// The branch a project's runs branch from, and whether its folder is in a
/// repository.
fn default_base(found: ListRefsResult) -> (Option<String>, bool) {
    let refs = branches::Refs::from(found);
    let base = branches::default_base(&refs.refs).map(str::to_owned);
    (base, refs.is_repo)
}

/// The projects and models a task can use on the active server.
fn task_choices(cx: &App) -> TaskChoices {
    workspace(cx).map_or_else(TaskChoices::default, |workspace| {
        workspace.read(cx).task_choices()
    })
}

/// The model a new task in `project` starts with, as a new thread there
/// would.
fn default_task_model(project: &ProjectId, cx: &App) -> Option<ModelSelection> {
    let workspace = workspace(cx)?;
    let workspace = workspace.read(cx);
    workspace
        .state
        .settings_of_new(project, &new_thread::Overrides::default())
        .map(|(model, _, _)| model)
}

/// The selection that picks `choice` for a task in place of `current`, with
/// the options the user last chose for it, as the model picker brings them.
fn task_model(choice: &ModelChoice, current: Option<&ModelSelection>, cx: &App) -> ModelSelection {
    prefs::get(cx).model_options.selection(choice, current)
}

/// The thread `task`'s latest run went to, if it is listed.
fn latest_run_thread(task: &ScheduledTask, cx: &App) -> Option<ThreadId> {
    let workspace = workspace(cx)?;
    let threads = &workspace.read(cx).shell().threads;
    tern_scheduled::schedule::latest_run_thread(task, threads).cloned()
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
