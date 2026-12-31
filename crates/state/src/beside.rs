//! The conversation beside the one on screen, in the panel: that of a side chat, of a
//! subagent, or of a new subagent that its first message starts.

use tern_composer::command::Settings;
use tern_core::panel::PanelTab;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ThreadShell;
use tern_providers::controls::Controls;

use super::{Effect, Out, PlaceId, State};

/// What shows beside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Beside {
    Nothing,
    /// That of this thread.
    Thread(ThreadId),
    /// That of the new subagent of this thread, which is the one on screen.
    NewSubagent(ThreadId),
}

impl Beside {
    /// The thread whose items the server streams for it.
    pub(super) fn thread(&self) -> Option<&ThreadId> {
        match self {
            Self::Thread(thread) => Some(thread),
            Self::Nothing | Self::NewSubagent(_) => None,
        }
    }
}

/// What the conversation beside is given besides the items of its thread.
#[derive(Debug, PartialEq)]
pub struct BesideConversation {
    pub shows: Beside,
    /// The thread it is of, or the one that a new subagent starts from, while the server
    /// lists that.
    pub row: Option<ThreadShell>,
    /// The folder it works in, which is that of the thread on screen for one that is not
    /// listed.
    pub folder: Option<String>,
}

/// What the controls of a composer change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Thread(ThreadId),
    /// The new thread that is about to start in this project.
    Draft(ProjectId),
    /// The new subagent that is about to start from this thread.
    NewSubagent(ThreadId),
}

impl State {
    /// The tab of the panel on screen whose conversation shows beside the thread.
    pub fn beside_tab(&self) -> Option<PanelTab> {
        let tabs = self.panel().tabs();
        match self.on_screen.beside() {
            Beside::Nothing => None,
            Beside::Thread(thread) => {
                let mut open = tabs.tabs().iter();
                open.find(|tab| tab.thread() == Some(thread)).cloned()
            }
            Beside::NewSubagent(parent) => {
                let is_here = self.selected() == Some(parent);
                let tab = PanelTab::NewSubagent;
                (is_here && tabs.contains(&tab)).then_some(tab)
            }
        }
    }

    /// Has the conversation beside be that of the tab that shows one. Behind another tab it
    /// stays, so it is as the user left it when they come back.
    pub(super) fn follow_beside(&mut self, out: &mut Out) {
        let tab = self.panel().tabs().beside(self.beside_tab().as_ref());
        let shows = match &tab {
            // It is named after the thread it starts from.
            Some(PanelTab::NewSubagent) => self
                .selected_thread()
                .map(|parent| Beside::NewSubagent(parent.id.clone())),
            Some(tab) => tab.thread().cloned().map(Beside::Thread),
            None => None,
        };
        self.show_beside(shows.unwrap_or(Beside::Nothing), out);
    }

    /// Notes what shows beside, and has the window follow at once: an item that comes next
    /// goes to the conversation of its thread.
    pub(super) fn show_beside(&mut self, shows: Beside, out: &mut Out) {
        if *self.on_screen.beside() != shows {
            *self.on_screen.beside_mut() = shows;
            out.effects.push(Effect::BesideMoved);
        }
    }

    /// What the conversation beside is given now.
    pub fn beside(&self) -> BesideConversation {
        let shows = self.on_screen.beside().clone();
        let of = match &shows {
            Beside::Nothing => None,
            Beside::Thread(thread) | Beside::NewSubagent(thread) => Some(thread),
        };
        let folder = shows.thread().and_then(|thread| self.folder_of(thread));
        let folder = folder.or_else(|| self.selected_folder()).map(str::to_owned);
        BesideConversation {
            row: of.and_then(|thread| self.row(thread)).cloned(),
            shows,
            folder,
        }
    }

    /// What the controls of the composer beside change. A side chat keeps what it was
    /// forked with.
    pub fn beside_target(&self) -> Option<Target> {
        match (self.on_screen.beside(), self.beside_tab()?) {
            (Beside::Thread(child), PanelTab::Subagent(_)) => Some(Target::Thread(child.clone())),
            (Beside::NewSubagent(parent), _) => Some(Target::NewSubagent(parent.clone())),
            (Beside::Thread(_) | Beside::Nothing, _) => None,
        }
    }

    /// What those controls show, and the place that is of.
    pub(super) fn beside_controls(&self) -> Option<(PlaceId, Target, Controls)> {
        let target = self.beside_target()?;
        let is_new = match target {
            Target::Thread(_) => false,
            Target::Draft(_) | Target::NewSubagent(_) => true,
        };
        let controls = self.controls_of(self.settings_for(&target).as_ref(), is_new);
        Some((self.place(), target, controls))
    }

    /// What `target` runs on, or starts on: a new subagent as a new thread in the project of
    /// its parent would.
    pub fn settings_for(&self, target: &Target) -> Option<Settings> {
        match target {
            Target::Thread(thread) => self.settings_of(thread),
            Target::Draft(project) => self.settings_of_new(project, self.chosen()?),
            Target::NewSubagent(parent) => {
                let project = &self.row(parent)?.project_id;
                let chosen = self.window.subagents().chosen_for(parent);
                self.settings_of_new(project, &chosen.cloned().unwrap_or_default())
            }
        }
    }
}
