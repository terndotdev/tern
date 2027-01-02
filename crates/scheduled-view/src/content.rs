//! What the scheduled tasks and the forms of the workflows show of the window: the tasks of
//! the server on screen, and what it offers for one.

use gpui_kit::{App, Context, Entity, EventEmitter};
use tern_protocol::ids::{ScheduledTaskId, ThreadId};
use tern_protocol::shell::ModelSelection;
use tern_providers_interface::ModelChoice;
use tern_scheduled::server::{ScheduledState, ScheduledTaskCall};
use tern_ui::Sends;
use tokio::sync::oneshot;

use crate::host::{Ask, OfServer, ServerId, TaskChoices};

/// Picks a model in place of the one a task has now, with the options that the user last
/// chose for it, as the app's model picker does.
pub type PickModel = fn(&ModelChoice, Option<&ModelSelection>, &App) -> ModelSelection;

/// The app keeps one for as long as the window is there. So the dialogs, which can outlast the
/// page they were opened from, read here what is so by now.
pub struct Content {
    pick_model: PickModel,
    tasks: Option<ScheduledState>,
    /// Empty without a server.
    server: OfServer,
}

/// Which part is another now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Changed {
    Tasks,
    /// What the server offers, or which one it is.
    Server,
}

impl EventEmitter<Changed> for Content {}

impl Content {
    /// Nothing yet.
    pub fn new(pick_model: PickModel) -> Self {
        Self {
            pick_model,
            tasks: None,
            server: OfServer::default(),
        }
    }

    /// Shows the tasks of the server on screen, `None` without one.
    pub fn show_tasks(&mut self, tasks: Option<ScheduledState>, cx: &mut Context<Self>) {
        self.tasks = tasks;
        self.changed(Changed::Tasks, cx);
    }

    /// Shows what the server on screen offers, and nothing without one. Returns whether that
    /// is anything else than before.
    pub fn show_server(&mut self, server: Option<OfServer>, cx: &mut Context<Self>) -> bool {
        let before = std::mem::replace(&mut self.server, server.unwrap_or_default());
        let differs = !self.server.shows_the_same(&before);
        if differs {
            self.changed(Changed::Server, cx);
        }
        differs
    }

    fn changed(&self, changed: Changed, cx: &mut Context<Self>) {
        cx.emit(changed);
        cx.notify();
    }

    /// `None` with no server.
    pub fn tasks(&self) -> Option<&ScheduledState> {
        self.tasks.as_ref()
    }

    /// The title of a task, for the mark of a message that it sent.
    pub fn title(&self, task: &ScheduledTaskId) -> Option<String> {
        let Some(ScheduledState::Loaded(list)) = &self.tasks else {
            return None;
        };
        let task = list.tasks.iter().find(|candidate| candidate.id == *task);
        task.map(|task| task.title.clone())
    }

    /// Which server is on screen, for a menu or a dialog about something of it. It
    /// asks [`Self::is_on_screen`] before it acts, as another can be there by then.
    pub fn server(&self) -> Option<&ServerId> {
        self.server.id.as_ref()
    }

    /// Whether `server`, which was on screen before, is so now. Another one can have a
    /// task of the same id, when one of the two took in a backup of the other.
    pub fn is_on_screen(&self, server: Option<&ServerId>) -> bool {
        match (server, self.server()) {
            (Some(server), Some(now)) => server.is(now),
            (None, None) => true,
            _ => false,
        }
    }

    pub fn choices(&self) -> &TaskChoices {
        &self.server.choices
    }

    /// The thread that the latest run of `task` went to, if it is listed.
    pub fn latest_run(&self, task: &ScheduledTaskId) -> Option<&ThreadId> {
        self.server.latest_runs.get(task)
    }

    fn asks(&self) -> Option<Sends<Ask>> {
        self.server.id.as_ref().map(|_| self.server.asks.clone())
    }
}

/// The selection that picks `choice` for a task in place of `current`.
pub(crate) fn pick_model(
    content: &Entity<Content>,
    choice: &ModelChoice,
    current: Option<&ModelSelection>,
    cx: &App,
) -> ModelSelection {
    (content.read(cx).pick_model)(choice, current, cx)
}

/// Sends a change to a task to the server on screen. `None` without one.
pub(crate) fn call(
    content: &Entity<Content>,
    call: ScheduledTaskCall,
    cx: &mut App,
) -> Option<impl Future<Output = Result<(), String>> + use<>> {
    let asks = content.read(cx).asks()?;
    let (reply, answer) = oneshot::channel();
    asks.send(Ask::Call(call, reply), cx);
    Some(async move {
        let closed = |_| Err("the connection closed".to_owned());
        answer.await.unwrap_or_else(closed)
    })
}

/// Finds the branch that the runs in `cwd` branch from on the server on screen, and whether
/// it is in a repository. A folder whose branches could not be listed has no branch and
/// counts as one.
pub(crate) fn find_base(
    content: &Entity<Content>,
    cwd: String,
    cx: &mut App,
) -> Option<impl Future<Output = (Option<String>, bool)> + use<>> {
    let asks = content.read(cx).asks()?;
    let (reply, answer) = oneshot::channel();
    asks.send(Ask::FindBase(cwd, reply), cx);
    Some(async move { answer.await.unwrap_or((None, true)) })
}

/// Leaves the settings for `thread`.
pub(crate) fn open_thread(content: &Entity<Content>, thread: ThreadId, cx: &mut App) {
    if let Some(asks) = content.read(cx).asks() {
        asks.send(Ask::OpenThread(thread), cx);
    }
}
