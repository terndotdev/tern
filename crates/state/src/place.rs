use tern_protocol::ids::{ProjectId, ThreadId};

/// Where the window is on the server on screen. What lasts as long as that is in
/// it, and goes with it as a whole once the window goes elsewhere.
pub(super) enum Place {
    /// No thread is selected and no new one begun.
    Nothing,
    Thread(OnThread),
    Draft(Draft),
}

impl Place {
    pub(super) fn thread(&self) -> Option<&OnThread> {
        match self {
            Self::Thread(thread) => Some(thread),
            Self::Nothing | Self::Draft(_) => None,
        }
    }

    pub(super) fn thread_mut(&mut self) -> Option<&mut OnThread> {
        match self {
            Self::Thread(thread) => Some(thread),
            Self::Nothing | Self::Draft(_) => None,
        }
    }

    pub(super) fn draft(&self) -> Option<&Draft> {
        match self {
            Self::Draft(draft) => Some(draft),
            Self::Nothing | Self::Thread(_) => None,
        }
    }

    /// Whether this is where selecting `thread`, or no thread, leads.
    pub(super) fn is_at(&self, thread: Option<&ThreadId>) -> bool {
        match self {
            Self::Nothing => thread.is_none(),
            Self::Thread(on) => thread == Some(&on.id),
            Self::Draft(_) => false,
        }
    }
}

/// What lasts while a thread is selected.
pub(super) struct OnThread {
    id: ThreadId,
    /// Its title, for one opened though the thread lists may leave it out, as a
    /// subagent can be. That such a one is not listed does not mean it is gone.
    unlisted: Option<String>,
}

impl OnThread {
    pub(super) fn new(id: ThreadId) -> Self {
        Self { id, unlisted: None }
    }

    pub(super) fn id(&self) -> &ThreadId {
        &self.id
    }

    pub(super) fn call(&mut self, title: String) {
        self.unlisted = Some(title);
    }

    pub(super) fn unlisted_title(&self) -> Option<&str> {
        self.unlisted.as_deref()
    }
}

/// What lasts while a new thread is on screen that no message has started yet.
pub(super) struct Draft {
    /// Where it would start.
    project: ProjectId,
}

impl Draft {
    pub(super) fn new(project: ProjectId) -> Self {
        Self { project }
    }

    pub(super) fn project(&self) -> &ProjectId {
        &self.project
    }
}
