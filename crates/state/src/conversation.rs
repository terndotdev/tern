//! What the main conversation and the controls of its composer are given of what the window
//! knows.

use tern_composer::composer_menu::{self, Catalog};
use tern_core::Unique;
use tern_providers::controls::{Controls, Refresh};
use tern_providers::models::Models;

use super::{Pane, PlaceId, Server, State, Target};

/// The items of its thread are not here: they go from the server straight to the view.
#[derive(Debug, PartialEq)]
pub struct Conversation {
    /// Whether the user can go back to an earlier message.
    pub can_rewind: bool,
    /// Whether the server forks side chats, once it said.
    pub forks_side_chats: Option<bool>,
    /// Whether a new thread can start without its project.
    pub offers_no_project: bool,
}

/// What the controls of a composer show and change.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownControls {
    /// Another place has others, though they show the same.
    pub place: PlaceId,
    pub target: Target,
    pub controls: Controls,
}

/// Which commands and skills the menu of a composer offers: those of a provider in a folder, as
/// of a config of its server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandsOf {
    config: Unique,
    instance: String,
    folder: Option<String>,
}

impl State {
    pub(super) fn conversation(&self) -> Conversation {
        let server = self.servers.active();
        Conversation {
            can_rewind: self.can_rewind(),
            forks_side_chats: server.and_then(Server::forks_side_chats),
            offers_no_project: server.is_some_and(Server::offers_no_project),
        }
    }

    /// What the controls of the composer in `pane` change, where it has any.
    pub fn target(&self, pane: Pane) -> Option<Target> {
        match pane {
            Pane::Main => {
                let draft = self.draft().cloned().map(Target::Draft);
                draft.or_else(|| self.selected().cloned().map(Target::Thread))
            }
            Pane::Beside => self.beside_target(),
        }
    }

    /// What those controls show.
    pub fn controls(&self, pane: Pane) -> Option<Controls> {
        Some(self.controls_for(&self.target(pane)?))
    }

    /// Those of both composers.
    pub(super) fn shown_controls(&self) -> [Option<ShownControls>; 2] {
        [Pane::Main, Pane::Beside].map(|pane| {
            let target = self.target(pane)?;
            Some(ShownControls {
                place: self.place(),
                controls: self.controls_for(&target),
                target,
            })
        })
    }

    fn controls_for(&self, target: &Target) -> Controls {
        let settings = self.settings_for(target);
        let is_new = match target {
            Target::Thread(_) => false,
            Target::Draft(_) | Target::NewSubagent(_) => true,
        };
        let refresh = match (self.servers.active(), self.checks_providers()) {
            (None, _) => Refresh::Disconnected,
            (Some(_), true) => Refresh::Checking,
            (Some(_), false) => Refresh::Ready,
        };
        let models = self.servers.active().and_then(Server::models);
        match models {
            Some(models) => models.controls(settings.as_ref(), is_new, refresh),
            None => Models::default().controls(settings.as_ref(), is_new, refresh),
        }
    }

    /// The folder of the thread on screen, or of the project that the new thread there is for.
    pub fn composer_folder(&self) -> Option<&str> {
        self.selected_folder().or_else(|| self.draft_root())
    }

    /// What the menus of both composers offer, whose controls show this. A side chat has no
    /// controls, and goes on with the provider of its thread.
    pub(super) fn commands(
        &self,
        controls: &[Option<ShownControls>; 2],
    ) -> [Option<CommandsOf>; 2] {
        let [main, beside] = controls;
        [main.as_ref(), beside.as_ref().or(main.as_ref())].map(|shown| {
            Some(CommandsOf {
                config: self.servers.active()?.config_as_of(),
                instance: shown?.controls.instance()?.to_owned(),
                folder: self.composer_folder().map(str::to_owned),
            })
        })
    }

    /// The commands and skills that `of` names, while the server lists the provider.
    pub fn catalog(&self, of: &CommandsOf) -> Option<Catalog<'_>> {
        let mut providers = self.servers.active()?.config()?.providers.iter();
        let provider = providers.find(|provider| provider.instance_id == of.instance)?;
        Some(composer_menu::catalog(provider, of.folder.as_deref()))
    }

    /// Only a provider that says so cannot.
    fn can_rewind(&self) -> bool {
        let models = self.servers.active().and_then(Server::models);
        let shown = self.selected_thread().zip(models);
        shown.is_none_or(|(thread, models)| models.can_rewind(&thread.model_selection))
    }
}
