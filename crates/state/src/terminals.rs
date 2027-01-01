//! The terminals of a server's threads. They belong to their thread and run on
//! while that, or the server, is off screen.

use std::collections::HashMap;

use tern_core::Unique;
use tern_core::menus::thread_folder;
use tern_core::panel::PanelTab;
use tern_protocol::ids::ThreadId;
use tern_protocol::terminal::MetadataEvent;
use tern_terminal::Sessions;

use super::{Effect, Out, ProjectMoved, Request, Server, ServerId, State};

/// What becomes of the terminals of a server's threads.
pub enum TerminalChange {
    /// The user, or an agent, does this with those of a thread of the server on
    /// screen.
    Act { thread: ThreadId, act: TerminalAct },
    /// The user closed this one, or its shell ended.
    Ended {
        server: ServerId,
        thread: ThreadId,
        terminal: String,
    },
    /// The server says which it runs.
    Listed {
        server: ServerId,
        event: MetadataEvent,
    },
}

pub enum TerminalAct {
    /// Shows the drawer, or puts it away.
    Toggle,
    /// Starts another in the drawer.
    New,
    /// Shows one in the drawer that a command can run in.
    ForCommand,
    /// Shows this one of the drawer.
    Select(String),
    /// Shows the one of the drawer so many tabs away.
    Step(isize),
    /// Shows this one as a tab of the panel, or else the last one there, or a new
    /// one if there is none or a `fresh` one is asked for.
    ToPanel {
        terminal: Option<String>,
        fresh: bool,
    },
    /// Moves this one from the panel to the drawer.
    ToDrawer(String),
}

/// What the user asks of the terminals of the thread on screen.
pub enum TerminalAsk {
    Act(TerminalAct),
    /// To end this one.
    Close(String),
}

/// Where the keys go as a terminal opens, moves or ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refocus {
    /// To the terminal that shows in the drawer, or to the conversation once the
    /// drawer is closed.
    Drawer,
    /// To the terminal that shows in the panel, or to the conversation if the panel
    /// shows something else.
    Panel,
    /// To this terminal of the panel, whose tab comes forward.
    Tab(String),
}

/// A terminal that showed in the window, from then until it ends. One that ended
/// and another that took its name are two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TerminalId(Unique);

/// The thread a terminal is of, and its name there.
pub type TerminalKey = (ThreadId, String);

/// Which terminal a [`TerminalId`] is, and what its shell starts with.
pub struct Terminal<'a> {
    pub server: ServerId,
    pub key: &'a TerminalKey,
    pub folder: &'a str,
    pub worktree: Option<&'a str>,
}

/// Those of one server.
pub(super) struct Terminals {
    sessions: Sessions,
    /// Those that showed, which are all in [`Self::sessions`].
    shown: HashMap<TerminalKey, Shown>,
}

struct Shown {
    id: TerminalId,
    /// Where the thread worked as the terminal first showed, which is where its
    /// shell starts. It goes along with a project that is in another folder now, and
    /// stays when the thread goes on in another worktree.
    folder: String,
    worktree: Option<String>,
}

impl Terminals {
    pub(super) fn new() -> Self {
        Self {
            sessions: Sessions::default(),
            shown: HashMap::new(),
        }
    }

    pub(super) fn sessions(&self) -> &Sessions {
        &self.sessions
    }

    pub(super) fn id(&self, key: &TerminalKey) -> Option<TerminalId> {
        self.shown.get(key).map(|shown| shown.id)
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = TerminalId> {
        self.shown.values().map(|shown| shown.id)
    }

    fn act(&mut self, thread: &ThreadId, act: TerminalAct) {
        match act {
            TerminalAct::Toggle => {
                self.sessions.toggle(thread);
            }
            TerminalAct::New => {
                self.sessions.open_new(thread);
            }
            TerminalAct::ForCommand => {
                self.sessions.open_for_command(thread);
            }
            TerminalAct::Select(terminal) => {
                self.sessions.select(thread, &terminal);
            }
            TerminalAct::Step(delta) => self.sessions.step(thread, delta),
            TerminalAct::ToPanel { terminal, fresh } => {
                let terminal = terminal.as_deref();
                self.sessions.show_in_panel(thread, terminal, fresh);
            }
            TerminalAct::ToDrawer(terminal) => {
                self.sessions.move_to_drawer(thread, &terminal);
            }
        }
    }

    fn end(&mut self, key: &TerminalKey) {
        let (thread, terminal) = key;
        self.sessions.close(thread, terminal);
        self.shown.remove(key);
    }

    /// Takes in what the server says of its terminals, and gives those that showed
    /// here and are gone there.
    fn list(&mut self, event: &MetadataEvent) -> Vec<TerminalKey> {
        self.sessions.apply(event);
        let sessions = &self.sessions;
        let is_gone = |(thread, terminal): &TerminalKey, _: &mut Shown| {
            sessions.tab(thread, terminal).is_none()
        };
        self.shown.extract_if(is_gone).map(|(key, _)| key).collect()
    }

    pub(super) fn folders(&self) -> impl Iterator<Item = (TerminalId, &str)> {
        let shown = self.shown.values();
        shown.map(|shown| (shown.id, shown.folder.as_str()))
    }

    /// Takes the terminals that start in the folder of a project along to where that
    /// is now.
    pub(super) fn follow(&mut self, moved: &[ProjectMoved]) {
        for ProjectMoved { old, new, .. } in moved {
            for shown in self.shown.values_mut() {
                if shown.folder == *old {
                    shown.folder.clone_from(new);
                }
            }
        }
    }

    fn show(&mut self, key: TerminalKey, folder: String, worktree: Option<String>) {
        let (thread, terminal) = &key;
        if self.sessions.tab(thread, terminal).is_some() {
            self.shown.entry(key).or_insert_with(|| Shown {
                id: TerminalId(Unique::fresh()),
                folder,
                worktree,
            });
        }
    }
}

impl State {
    pub(super) fn change_terminals(&mut self, change: TerminalChange) -> Out {
        let mut out = Out::nothing();
        match change {
            TerminalChange::Act { thread, act } => {
                if let Some(server) = self.servers.active().map(|server| server.id()) {
                    let act = |terminals: &mut Terminals| terminals.act(&thread, act);
                    self.change_drawer(server, &thread, act, &mut out);
                }
            }
            TerminalChange::Ended {
                server,
                thread,
                terminal,
            } => {
                let key = (thread.clone(), terminal.clone());
                let end = |terminals: &mut Terminals| terminals.end(&key);
                out.requests.push(Request::CloseTerminal {
                    server,
                    thread: thread.clone(),
                    terminal,
                });
                self.change_drawer(server, &thread, end, &mut out);
            }
            TerminalChange::Listed { server: id, event } => {
                let server = self.server_mut(id);
                let gone =
                    server.map_or_else(Vec::new, |server| server.terminals_mut().list(&event));
                // So that the next connection does not follow them again.
                let close = |(thread, terminal)| Request::CloseTerminal {
                    server: id,
                    thread,
                    terminal,
                };
                out.requests.extend(gone.into_iter().map(close));
            }
        }
        out
    }

    /// Does what the user asks of the terminals of the thread on screen, and says
    /// where the keys go then.
    pub(super) fn ask_of_terminals(&mut self, ask: TerminalAsk) -> Out {
        let (Some(thread), Some(server)) = (self.selected().cloned(), self.servers.active()) else {
            return Out::nothing();
        };
        let terminals = server.terminals();
        if !self.can_do(&ask, &thread, terminals) {
            return Out::nothing();
        }
        let (change, keys) = match ask {
            TerminalAsk::Close(terminal) => {
                let keys = match terminals.in_panel(&thread, &terminal) {
                    true => Refocus::Panel,
                    false => Refocus::Drawer,
                };
                let (server, thread) = (server.id(), thread.clone());
                let ended = TerminalChange::Ended {
                    server,
                    thread,
                    terminal,
                };
                (ended, Some(keys))
            }
            TerminalAsk::Act(act) => {
                let keys = match &act {
                    TerminalAct::ToPanel { terminal, .. } => terminal.clone().map(Refocus::Tab),
                    TerminalAct::Toggle
                    | TerminalAct::New
                    | TerminalAct::ForCommand
                    | TerminalAct::Select(_)
                    | TerminalAct::Step(_)
                    | TerminalAct::ToDrawer(_) => Some(Refocus::Drawer),
                };
                let thread = thread.clone();
                (TerminalChange::Act { thread, act }, keys)
            }
        };
        let mut out = self.change_terminals(change);
        let terminals = self.servers.active().map(Server::terminals);
        // One that started in the panel is the last there.
        let started = || terminals?.panel(&thread).last().cloned().map(Refocus::Tab);
        out.effects
            .extend(keys.or_else(started).map(Effect::Refocus));
        out
    }

    /// Whether there is what `ask` names, as it may have ended or moved since its
    /// control was drawn, and for one that starts, a folder for its shell.
    fn can_do(&self, ask: &TerminalAsk, thread: &ThreadId, terminals: &Sessions) -> bool {
        let is_there = |terminal: &str| terminals.tab(thread, terminal).is_some();
        let in_panel = |terminal: &str| terminals.in_panel(thread, terminal);
        let has_folder = || {
            let row = self.selected_thread().zip(self.servers.active());
            row.is_some_and(|(row, server)| thread_folder(row, &server.shell().projects).is_some())
        };
        match ask {
            TerminalAsk::Close(terminal) => is_there(terminal),
            TerminalAsk::Act(act) => match act {
                TerminalAct::Toggle
                | TerminalAct::New
                | TerminalAct::ForCommand
                | TerminalAct::ToPanel { terminal: None, .. } => has_folder(),
                TerminalAct::Select(terminal)
                | TerminalAct::ToPanel {
                    terminal: Some(terminal),
                    ..
                } => is_there(terminal) && !in_panel(terminal),
                TerminalAct::ToDrawer(terminal) => in_panel(terminal),
                TerminalAct::Step(_) => true,
            },
        }
    }

    /// Does `change` to the terminals of `thread`, which may open its drawer or put
    /// it away.
    fn change_drawer(
        &mut self,
        id: ServerId,
        thread: &ThreadId,
        change: impl FnOnce(&mut Terminals),
        out: &mut Out,
    ) {
        let active = self.servers.active().map(|server| server.id());
        let on_screen = active == Some(id) && self.selected() == Some(thread);
        let Some(server) = self.server_mut(id) else {
            return;
        };
        let terminals = server.terminals_mut();
        let was_open = terminals.sessions.is_open(thread);
        change(terminals);
        if terminals.sessions.is_open(thread) {
            self.window.drawer_opened();
        } else if was_open && on_screen {
            out.effects.push(Effect::DrawerClosed);
        }
        if on_screen {
            // At once, so that the keys can go to it.
            self.show_drawer_terminal();
        }
    }

    /// Has the panel on screen have a tab for each terminal that the thread there has in
    /// it, and for no other.
    pub(super) fn follow_panel_terminals(&mut self) {
        let shown = self.selected().zip(self.servers.active());
        let terminals = shown.map_or(&[][..], |(thread, server)| server.terminals().panel(thread));
        let tabs = self.panel().tabs().tabs().iter();
        let tabs = || {
            tabs.clone().filter_map(|tab| {
                let PanelTab::Terminal(terminal) = tab else {
                    return None;
                };
                Some(terminal)
            })
        };
        let lags = tabs().any(|tab| !terminals.contains(tab))
            || terminals
                .iter()
                .any(|terminal| !tabs().any(|tab| tab == terminal));
        if lags {
            let terminals = terminals.to_vec();
            let panel = self.on_screen.panels_mut().shown_mut();
            panel.show_terminals(&terminals);
        }
    }

    /// The terminal in front in the panel on screen, if it has no view yet though it can
    /// have one. It gets that with [`Input::UpdateEnded`](super::Input::UpdateEnded): one
    /// that the window passes through does not show.
    fn unseen_panel_terminal(&self) -> Option<&String> {
        let Some(PanelTab::Terminal(terminal)) = self.panel().tabs().active() else {
            return None;
        };
        self.is_unseen(terminal).then_some(terminal)
    }

    /// The same for the one in front in the drawer, while that is open.
    fn unseen_drawer_terminal(&self) -> Option<String> {
        let (thread, server) = self.selected().zip(self.servers.active())?;
        let terminals = server.terminals();
        let active = terminals
            .active(thread)
            .filter(|_| terminals.is_open(thread))?;
        self.is_unseen(active).then(|| active.to_owned())
    }

    /// Whether `terminal` of the thread on screen has no view yet though it can have one.
    fn is_unseen(&self, terminal: &str) -> bool {
        let shown = self.selected_thread().zip(self.servers.active());
        shown.is_some_and(|(row, server)| {
            let key = (row.id.clone(), terminal.to_owned());
            thread_folder(row, &server.shell().projects).is_some()
                && server.terminals().tab(&row.id, terminal).is_some()
                && server.shown_terminal(&key).is_none()
        })
    }

    pub(super) fn panel_terminal_lags(&self) -> bool {
        self.unseen_panel_terminal().is_some()
    }

    pub(super) fn show_panel_terminal(&mut self) {
        if let Some(terminal) = self.unseen_panel_terminal().cloned() {
            self.show_terminal(terminal);
        }
    }

    /// Whether the drawer of the thread that shows has something to draw that it has not yet.
    pub(super) fn drawer_lags(&self) -> bool {
        !self.covers_thread() && (self.restores_drawer() || self.unseen_drawer_terminal().is_some())
    }

    /// Opens the drawer of the thread that shows as the last quit left it, once there is a
    /// terminal for it, and has its terminal in front get a view.
    pub(super) fn show_drawer(&mut self) {
        if self.covers_thread() {
            return;
        }
        if self.restores_drawer()
            && let Some(thread) = self.selected().cloned()
            && let Some(server) = self.servers.active_mut()
        {
            server.terminals_mut().sessions.restore_drawer(&thread);
            self.window.drawer_opened();
        }
        self.show_drawer_terminal();
    }

    fn show_drawer_terminal(&mut self) {
        if let Some(terminal) = self.unseen_drawer_terminal() {
            self.show_terminal(terminal);
        }
    }

    /// Without a folder there is nowhere for its shell to start.
    fn show_terminal(&mut self, terminal: String) {
        let Some(row) = self.selected_thread() else {
            return;
        };
        let Some(server) = self.servers.active() else {
            return;
        };
        let Some(folder) = thread_folder(row, &server.shell().projects) else {
            return;
        };
        let (key, folder) = ((row.id.clone(), terminal), folder.to_owned());
        let worktree = row.worktree_path.clone();
        if let Some(server) = self.servers.active_mut() {
            server.terminals_mut().show(key, folder, worktree);
        }
    }

    /// Whether the drawer of the thread on screen is to open again, as the last quit
    /// left one open. It waits for a terminal of the thread that can show in it, and
    /// opens once in the window. One the user opens stands in for it.
    pub(super) fn restores_drawer(&self) -> bool {
        if !self.window.restores_drawer() {
            return false;
        }
        let (Some(row), Some(server)) = (self.selected_thread(), self.servers.active()) else {
            return false;
        };
        thread_folder(row, &server.shell().projects).is_some()
            && !server.terminals().drawer_tabs(&row.id).is_empty()
    }

    /// `None` for one that ended.
    pub fn terminal(&self, id: TerminalId) -> Option<Terminal<'_>> {
        let mut servers = self.servers.iter();
        servers.find_map(|(_, server)| {
            let mut shown = server.shown_terminals().shown.iter();
            let (key, shown) = shown.find(|(_, shown)| shown.id == id)?;
            Some(Terminal {
                server: server.id(),
                key,
                folder: &shown.folder,
                worktree: shown.worktree.as_deref(),
            })
        })
    }
}
