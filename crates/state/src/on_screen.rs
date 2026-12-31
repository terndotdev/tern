use tern_connections::servers::ServerProject;
use tern_protocol::command::Command;
use tern_protocol::ids::CommandId;
use tern_sidebar::awaited::{Awaited, Leaving, Origin};

use super::openings::Openings;
use super::place::Place;
use super::{Effect, Failure, Out};

/// What lasts until the window works on another server.
pub(super) struct OnScreen {
    place: Place,
    openings: Openings,
    /// The actions on its threads that it has not answered yet.
    awaited: Awaited,
    /// What failed last. It is here also when it is no server's, as when a file
    /// was not saved: going to another server puts either away.
    failure: Option<Failure>,
    /// Whether it is checking its providers, for the notice above a composer.
    checks_providers: bool,
}

impl OnScreen {
    pub(super) fn new() -> Self {
        Self {
            place: Place::Nothing,
            openings: Openings::none(),
            awaited: Awaited::none(),
            failure: None,
            checks_providers: false,
        }
    }

    pub(super) fn place(&self) -> &Place {
        &self.place
    }

    pub(super) fn place_mut(&mut self) -> &mut Place {
        &mut self.place
    }

    pub(super) fn openings(&self) -> &Openings {
        &self.openings
    }

    pub(super) fn openings_mut(&mut self) -> &mut Openings {
        &mut self.openings
    }

    /// Goes to `place`, where the user stays: what would have opened after the
    /// thread they left does not.
    pub(super) fn go(&mut self, place: Place) {
        self.stay();
        self.place = place;
    }

    pub(super) fn send(&mut self, command: Command, origin: Origin) {
        self.awaited.send(command, origin);
    }

    pub(super) fn leave(&mut self, leaving: Leaving) {
        self.awaited.leave(leaving);
    }

    pub(super) fn stay(&mut self) {
        self.awaited.stay();
    }

    /// Ends the wait for `command`, and says what comes of its answer, which
    /// only what waited still knows.
    pub(super) fn answer(&mut self, command: &CommandId, taken: bool) -> Out {
        let mut out = Out::nothing();
        if taken {
            let deleted = self.awaited.deleted_by(command).cloned();
            out.effects.extend(deleted.map(Effect::ThreadDeleted));
            let leaving = self.awaited.leaving_with(command).cloned();
            let open = leaving.map(|leaving| Effect::OpenAfter(Box::new(leaving)));
            out.effects.extend(open);
        } else {
            out.refused = self.awaited.origin_of(command);
        }
        self.awaited.answer(command, taken);
        out
    }

    pub(super) fn fail(&mut self, failure: Option<Failure>) {
        self.failure = failure;
    }

    /// Puts away that the folder of `project` is not there, once it has another.
    pub(super) fn folder_changed(&mut self, project: &ServerProject) {
        self.failure
            .take_if(|failure| failure.without_folder.as_ref() == Some(project));
    }

    pub(super) fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    pub(super) fn check_providers(&mut self, on: bool) {
        self.checks_providers = on;
    }

    pub(super) fn checks_providers(&self) -> bool {
        self.checks_providers
    }

    pub(super) fn awaited(&self) -> &Awaited {
        &self.awaited
    }
}
