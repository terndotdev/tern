//! What the threads of the server on screen run on and in which modes, and what the user
//! picks of that.

use tern_composer::command::{self, Setting, Settings};
use tern_composer::new_thread::{self, Overrides};
use tern_protocol::ids::{ProjectId, ThreadId};

use super::place::Place;
use super::{Out, Request, Server, State};

impl State {
    /// Has the new thread on screen start on `setting`. A thread that is there in its
    /// place by then keeps what it has.
    pub(super) fn start_on(&mut self, setting: Setting) {
        match self.on_screen.place_mut() {
            Place::Draft(draft) => draft.set(setting),
            Place::Nothing | Place::Thread(_) => return,
        }
        self.on_screen.fail(None);
    }

    /// Has `thread` go on with `setting`. That shows once the server says so.
    pub(super) fn set_of(&mut self, thread: ThreadId, setting: Setting) -> Out {
        let mut out = Out::nothing();
        self.on_screen.fail(None);
        let current = self.settings_of(&thread);
        let command = current.and_then(|current| command::set(thread, &current, setting));
        if let (Some(command), Some(server)) = (command, self.servers.active()) {
            let (server, command) = (server.id(), Box::new(command));
            out.requests.push(Request::Dispatch { server, command });
        }
        out
    }

    /// What `thread` runs on, while the server on screen lists it.
    pub fn settings_of(&self, thread: &ThreadId) -> Option<Settings> {
        let mut rows = self.servers.active()?.shell().threads.iter();
        let row = rows.find(|row| &row.id == thread)?;
        Some((
            row.model_selection.clone(),
            row.runtime_mode.clone(),
            row.interaction_mode.clone(),
        ))
    }

    /// What a new thread in `project` starts on when the user `chose` that for it.
    pub fn settings_of_new(&self, project: &ProjectId, chose: &Overrides) -> Option<Settings> {
        let server = self.servers.active();
        let restore = |model| self.window.model_options().restore(model, self.models());
        let config = server.and_then(Server::config);
        new_thread::resolve(server?.shell(), project, chose, config, restore)
    }

    /// What the user chose for the new thread on screen.
    pub fn chosen(&self) -> Option<&Overrides> {
        Some(self.on_screen.place().draft()?.chosen())
    }
}
