use std::time::Instant;

use tern_composer::command::Setting;
use tern_composer::new_thread::Overrides;
use tern_core::Unique;
use tern_protocol::command::Command;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ThreadShell;
use tern_sidebar::command;
use tern_sidebar::visits::{Visit, VisitTracker};
use tern_thread_panel::agents::{Fold, SubagentsFold};

/// Where the window is on the server on screen. What lasts as long as that is in
/// it, and goes with it as a whole once the window goes elsewhere.
pub(super) enum Place {
    /// No thread is selected and no new one begun.
    Nothing,
    Thread(OnThread),
    Draft(Draft),
}

/// One stay of the window at a place. It gets another each time it goes somewhere,
/// also back to the same thread, so what a view asks of the place it was drawn for
/// reaches no other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaceId(Unique);

impl PlaceId {
    pub(super) fn fresh() -> Self {
        Self(Unique::fresh())
    }
}

/// Which place that is, to tell later whether the window is there.
#[derive(PartialEq, Eq)]
pub(super) enum Where {
    Nothing,
    Thread(ThreadId),
    Draft(ProjectId),
}

impl Place {
    pub(super) fn name(&self) -> Where {
        match self {
            Self::Nothing => Where::Nothing,
            Self::Thread(on) => Where::Thread(on.id.clone()),
            Self::Draft(draft) => Where::Draft(draft.project.clone()),
        }
    }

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
    /// Which of its changes the server heard that the user saw.
    visits: VisitTracker,
    /// When to look again whether the user sees it, for a visit the throttle held
    /// back.
    visit_due: Option<Instant>,
    /// How much of its subagents the thread panel shows.
    agents_fold: SubagentsFold,
}

impl OnThread {
    pub(super) fn new(id: ThreadId) -> Self {
        Self {
            id,
            unlisted: None,
            visits: VisitTracker::default(),
            visit_due: None,
            agents_fold: SubagentsFold::default(),
        }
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

    /// Takes in that the user sees the thread as its `row` says it is, and gives
    /// what tells the server, if that is due. `query` is what found the thread in
    /// the palette, which goes with the first visit.
    pub(super) fn see(
        &mut self,
        row: &ThreadShell,
        query: Option<String>,
        now: Instant,
    ) -> Option<Command> {
        match self.visits.on_row(row, now) {
            Visit::Send { visited_at, opened } => {
                self.visit_due = None;
                let query = query.filter(|_| opened);
                Some(command::visit(row.id.clone(), visited_at, opened, query))
            }
            Visit::Wait(delay) => {
                self.visit_due = Some(now + delay);
                None
            }
            // One that is held back still goes at its time.
            Visit::Nothing => None,
        }
    }

    pub(super) fn fold_agents(&mut self, fold: Fold) {
        self.agents_fold.take(fold);
    }

    pub(super) fn agents_fold(&self) -> &SubagentsFold {
        &self.agents_fold
    }

    pub(super) fn visit_due(&self) -> Option<Instant> {
        self.visit_due
    }

    /// Whether the time to look again came by `now`. It is over then.
    pub(super) fn end_wait(&mut self, now: Instant) -> bool {
        self.visit_due.take_if(|due| *due <= now).is_some()
    }
}

/// What lasts while a new thread is on screen that no message has started yet.
pub(super) struct Draft {
    /// Where it would start.
    project: ProjectId,
    /// What it starts on, where the user picked that.
    chosen: Overrides,
}

impl Draft {
    pub(super) fn new(project: ProjectId, chosen: Overrides) -> Self {
        Self { project, chosen }
    }

    pub(super) fn project(&self) -> &ProjectId {
        &self.project
    }

    pub(super) fn chosen(&self) -> &Overrides {
        &self.chosen
    }

    pub(super) fn set(&mut self, setting: Setting) {
        self.chosen.set(setting);
    }
}
