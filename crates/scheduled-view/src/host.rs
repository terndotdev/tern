//! What the scheduled tasks section reads from the app and asks of it: the
//! active server's tasks, the projects and models a task can use, and the
//! threads its runs went to. The app sets [`ScheduledTasksShown`] as the
//! tasks change and puts its functions in [`Host`].

use gpui_kit::{App, Global, Window};
use tern_backend::Backend;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::scheduled_task::{ScheduledTask, ScheduledTaskList};
use tern_protocol::shell::ModelSelection;
use tern_protocol::vcs::ListRefsResult;
use tern_providers_interface::ModelChoice;
use tern_scheduled::server::{self, ScheduledTaskCall};

/// Where a server's scheduled tasks are.
#[derive(Debug, Clone, Default)]
pub enum ScheduledState {
    #[default]
    Loading,
    /// The server has none to offer, as an older one.
    Unavailable,
    Loaded(ScheduledTaskList),
}

/// The active server's scheduled tasks, where the settings page and the
/// conversation read them. `None` with no server.
#[derive(Default)]
pub struct ScheduledTasksShown(pub Option<ScheduledState>);

impl Global for ScheduledTasksShown {}

/// A project a task can run in.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskProject {
    pub id: ProjectId,
    pub title: String,
    /// Its folder, where its branches are listed.
    pub root: String,
}

/// What the task form offers on the active server.
#[derive(Debug, Clone, Default)]
pub struct TaskChoices {
    /// Whether the server is connected, so a change can reach it.
    pub connected: bool,
    pub projects: Vec<TaskProject>,
    /// The models of the providers that can run now.
    pub models: Vec<ModelChoice>,
}

/// Tells a server from the others tern follows, through every connection to
/// it.
#[derive(Debug, Clone)]
pub struct ServerId {
    /// Where tern reaches it.
    pub address: String,
    /// The id it gives itself, once it said so.
    pub environment: Option<String>,
}

impl ServerId {
    /// Whether both are one server. Another one can come to answer at the same
    /// address, which their own ids tell once both are known.
    fn is(&self, other: &Self) -> bool {
        let own = self.environment.as_ref().zip(other.environment.as_ref());
        self.address == other.address && own.is_none_or(|(one, other)| one == other)
    }
}

/// How the section reaches the active server and the threads, which the
/// app puts in place.
#[derive(Clone, Copy)]
pub struct Host {
    /// Which server is active, if there is one.
    pub server: fn(&App) -> Option<ServerId>,
    /// The active server's backend, if there is one.
    pub backend: fn(&App) -> Option<Backend>,
    /// The projects and models a task can use on the active server.
    pub task_choices: fn(&App) -> TaskChoices,
    /// The model a new task in a project starts with, as a new thread there
    /// would.
    pub default_task_model: fn(&ProjectId, &App) -> Option<ModelSelection>,
    /// The selection that picks a model in place of the task's current one,
    /// with the options the user last chose for it, as the model picker
    /// brings them.
    pub task_model: fn(&ModelChoice, Option<&ModelSelection>, &App) -> ModelSelection,
    /// The thread a task's latest run went to, if it is listed.
    pub latest_run_thread: fn(&ScheduledTask, &App) -> Option<ThreadId>,
    /// Leaves the settings for a thread.
    pub open_thread: fn(ThreadId, &mut Window, &mut App),
    /// The branch a project's runs branch from, and whether its folder is
    /// in a repository, from its branches.
    pub default_base: fn(ListRefsResult) -> (Option<String>, bool),
}

impl Global for Host {}

fn host(cx: &App) -> Option<Host> {
    cx.try_global::<Host>().copied()
}

/// Which server is active, for a menu or a dialog about something of it. It
/// asks [`is_active`] before it acts, as another can be active by then.
pub fn active_server(cx: &App) -> Option<ServerId> {
    (host(cx)?.server)(cx)
}

/// Whether `server`, which was active before, is so now. Another one can have a
/// task of the same id, when one of the two took in a backup of the other.
pub fn is_active(server: Option<&ServerId>, cx: &App) -> bool {
    match (server, active_server(cx)) {
        (Some(server), Some(active)) => server.is(&active),
        (None, None) => true,
        _ => false,
    }
}

/// The projects and models a task can use on the active server.
pub fn task_choices(cx: &App) -> TaskChoices {
    host(cx).map_or_else(TaskChoices::default, |host| (host.task_choices)(cx))
}

/// The model a new task in `project` starts with, as a new thread there
/// would.
pub fn default_task_model(project: &ProjectId, cx: &App) -> Option<ModelSelection> {
    (host(cx)?.default_task_model)(project, cx)
}

/// The selection that picks `choice` for a task in place of `current`, with
/// the options the user last chose for it.
pub fn task_model(
    choice: &ModelChoice,
    current: Option<&ModelSelection>,
    cx: &App,
) -> ModelSelection {
    host(cx).map_or_else(
        || choice.selection(),
        |host| (host.task_model)(choice, current, cx),
    )
}

/// The thread `task`'s latest run went to, if it is listed.
pub fn latest_run_thread(task: &ScheduledTask, cx: &App) -> Option<ThreadId> {
    (host(cx)?.latest_run_thread)(task, cx)
}

/// Sends a change to a scheduled task to the active server. `None` when
/// there is no server to send it to.
pub fn call_scheduled(
    call: ScheduledTaskCall,
    cx: &App,
) -> Option<impl Future<Output = Result<(), String>> + use<>> {
    let backend = (host(cx)?.backend)(cx)?;
    Some(server::call(&backend, call))
}

/// Lists the branches of `cwd` on the active server, and answers with the
/// branch its runs branch from and whether it is in a repository. A folder
/// whose branches could not be listed has no branch and counts as one.
pub fn find_base(
    cwd: String,
    cx: &App,
) -> Option<impl Future<Output = (Option<String>, bool)> + use<>> {
    let host = host(cx)?;
    let answer = (host.backend)(cx)?.find_refs(cwd);
    Some(async move {
        let found = answer.await.ok().and_then(Result::ok);
        found.map_or((None, true), host.default_base)
    })
}

/// Leaves the settings for `thread`.
pub fn open_thread(thread: ThreadId, window: &mut Window, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.open_thread)(thread, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_known_again_through_another_connection() {
        let server = |address: &str, environment: Option<&str>| ServerId {
            address: address.into(),
            environment: environment.map(str::to_owned),
        };
        let home = server("ws://home", Some("home"));
        assert!(home.is(&home));
        // Paired again, it is yet to say which it is.
        assert!(home.is(&server("ws://home", None)));
        assert!(server("ws://home", None).is(&home));
        for other in [
            server("ws://there", Some("there")),
            server("ws://there", None),
            // Another one took the address.
            server("ws://home", Some("there")),
        ] {
            assert!(!home.is(&other), "{other:?}");
        }
    }
}
