//! The terminals in which an agent is set up on a server: signed in to, or installed. They
//! are no thread's, so they are not among [`super::terminals`].

use tern_connections::servers::ServerKey;
use tern_core::{Instant, Unique};
use tern_protocol::ids::ThreadId;
use tern_providers::claude_add::TERMINAL_THREAD;
use tern_providers::claude_install::InstallClaude;

use super::claude_setup::Installing;
use super::{Out, Request, Server, State};

/// One such terminal, from when it opens until what it is for is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SetupTerminalId(Unique);

/// What it says of its shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupSays {
    /// A command runs in it now, or none does.
    Running(bool),
    /// The shell ended.
    Ended,
}

/// What it starts with.
#[derive(Debug, PartialEq, Eq)]
pub struct SetupTerminal {
    id: SetupTerminalId,
    /// Its server, also once that was paired again.
    pub server: ServerKey,
    /// The provider instance there whose environment it has.
    pub instance: String,
    /// What the server calls it.
    pub name: String,
    pub folder: String,
    /// What it runs, as if the user had typed it.
    pub command: String,
}

impl SetupTerminal {
    pub(super) fn new(
        server: ServerKey,
        instance: String,
        name: String,
        folder: String,
        command: String,
    ) -> Self {
        Self {
            id: SetupTerminalId(Unique::fresh()),
            server,
            instance,
            name,
            folder,
            command,
        }
    }

    pub(super) fn id(&self) -> SetupTerminalId {
        self.id
    }
}

impl State {
    fn setup_terminals(&self) -> impl Iterator<Item = &SetupTerminal> {
        let adding = self.window.claude().adding_terminal();
        let install = self.window.claude_install().map(Installing::terminal);
        adding.into_iter().chain(install)
    }

    pub(super) fn setup_terminal_says(
        &mut self,
        terminal: SetupTerminalId,
        says: SetupSays,
        now: Instant,
    ) -> Out {
        let mut out = Out::nothing();
        match says {
            SetupSays::Running(running) => {
                let step = |install: &mut InstallClaude| install.command_running(running);
                self.step_install(Some(terminal), step, &mut out);
            }
            SetupSays::Ended => {
                self.adding_terminal_ended(terminal, now, &mut out);
                // What ran in it has ended too.
                self.step_install(Some(terminal), InstallClaude::check_again, &mut out);
            }
        }
        out
    }

    pub(super) fn open_setup_terminals(&self) -> Vec<SetupTerminalId> {
        self.setup_terminals().map(SetupTerminal::id).collect()
    }

    /// The one in which the user signs in to an account that is added.
    pub fn adding_terminal(&self) -> Option<SetupTerminalId> {
        let terminal = self.window.claude().adding_terminal();
        terminal.map(SetupTerminal::id)
    }

    pub fn setup_terminal(&self, id: SetupTerminalId) -> Option<&SetupTerminal> {
        self.setup_terminals().find(|terminal| terminal.id == id)
    }

    /// Which one the stream of the terminal `name` of `thread` on `server` is for.
    pub fn setup_terminal_named(
        &self,
        server: &ServerKey,
        thread: &ThreadId,
        name: &str,
    ) -> Option<SetupTerminalId> {
        let is_for_setup = thread.as_str() == TERMINAL_THREAD;
        let mut terminals = self.setup_terminals().filter(|_| is_for_setup);
        let terminal =
            terminals.find(|terminal| terminal.server == *server && terminal.name == name);
        terminal.map(SetupTerminal::id)
    }

    /// Where one on the server on screen starts: the folder that names, else the user's
    /// home, else the root.
    pub(super) fn setup_folder(&self) -> String {
        let config = self.servers.active().and_then(Server::config);
        let named = config.and_then(|config| config.cwd.clone());
        let home = || self.window.claude().user_home().map(str::to_owned);
        named.or_else(home).unwrap_or_else(|| "/".to_owned())
    }

    /// Ends the shell of `terminal`, if its server is still there.
    pub(super) fn close_setup_terminal(&self, terminal: SetupTerminal, out: &mut Out) {
        if let Some(server) = self.servers.get(&terminal.server) {
            out.requests.push(Request::CloseTerminal {
                server: server.id(),
                thread: ThreadId(TERMINAL_THREAD.to_owned()),
                terminal: terminal.name,
            });
        }
    }
}
