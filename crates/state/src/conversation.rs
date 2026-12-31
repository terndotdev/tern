//! What the main conversation and the controls of its composer are given of what the window
//! knows.

use tern_composer::command::Settings;
use tern_protocol::shell::{ModelSelection, ThreadShell};
use tern_providers::controls::{Controls, Refresh};
use tern_providers::model_picker::ModelPickerState;
use tern_providers::models::Models;

use super::place::Place;
use super::{Server, State};

/// The items of its thread are not here: they go from the server straight to the view.
#[derive(Debug, PartialEq)]
pub struct Conversation {
    /// The thread as the server lists it, which says when its usage limit resets.
    pub row: Option<ThreadShell>,
    /// Whether the user can go back to an earlier message.
    pub can_rewind: bool,
    /// Whether the server forks side chats, once it said.
    pub forks_side_chats: Option<bool>,
    /// Whether a new thread can start without its project.
    pub offers_no_project: bool,
}

impl State {
    pub(super) fn conversation(&self) -> Conversation {
        let server = self.servers.active();
        Conversation {
            row: self.selected_thread().cloned(),
            can_rewind: self.can_rewind(),
            forks_side_chats: server.and_then(Server::forks_side_chats),
            offers_no_project: server.is_some_and(Server::offers_no_project),
        }
    }

    /// What the controls of the main composer show, where it has anything to send to.
    pub fn controls(&self) -> Option<Controls> {
        let (settings, is_new) = match self.on_screen.place() {
            Place::Nothing => return None,
            Place::Thread(on) => (self.settings_of(on.id()), false),
            Place::Draft(draft) => {
                let settings = self.settings_of_new(draft.project(), draft.chosen());
                (settings, true)
            }
        };
        Some(self.controls_of(settings.as_ref(), is_new))
    }

    /// What the controls of a composer show that sends to a thread with these `settings`,
    /// or to one that starts with its first message.
    pub fn controls_of(&self, settings: Option<&Settings>, is_new: bool) -> Controls {
        let refresh = match (self.servers.active(), self.checks_providers()) {
            (None, _) => Refresh::Disconnected,
            (Some(_), true) => Refresh::Checking,
            (Some(_), false) => Refresh::Ready,
        };
        let models = self.servers.active().and_then(Server::models);
        match models {
            Some(models) => models.controls(settings, is_new, refresh),
            None => Models::default().controls(settings, is_new, refresh),
        }
    }

    /// What a picker of the models of the server on screen shows with `selection` picked.
    pub fn model_picker(&self, selection: Option<ModelSelection>) -> ModelPickerState {
        let models = self.servers.active().and_then(Server::models);
        models.map_or_else(ModelPickerState::default, |models| models.picker(selection))
    }

    /// Only a provider that says so cannot.
    fn can_rewind(&self) -> bool {
        let models = self.servers.active().and_then(Server::models);
        let shown = self.selected_thread().zip(models);
        shown.is_none_or(|(thread, models)| models.can_rewind(&thread.model_selection))
    }
}
