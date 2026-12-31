//! The terminal drawer docks beside or below the conversation. It shows
//! the thread's terminal tabs and the active terminal under them.
//!
//! Terminals belong to their thread and keep running while another thread
//! shows, so switching back shows them as they were.
//!
//! A terminal can also show as a tab of the panel beside the conversation,
//! as upstream's right panel terminal surface, and move between the two.
//! Its view is the same wherever it shows, so its shell, its screen and its
//! find bar go with it.
//!
//! The drawer's tabs and a panel terminal's header are
//! `tern_terminal_view::surfaces`. Which terminals there are and where each
//! shows is in the state, their views in the stage; this is what the controls
//! on them do, and where the keys go.

use std::rc::Rc;

use tern_core::panel::PanelTab;
use tern_panel_view::docks;
use tern_panel_view::placement::{Dock, PanelMode, Surface};
use tern_protocol::terminal::AttachEvent;
use tern_terminal::Sessions;

use super::stage::Refocus;
use super::*;
use crate::state::{TerminalAct, TerminalChange, TerminalId};
use tern_terminal_view::surfaces::{self, Host, Side};
use tern_terminal_view::{TerminalEvent, TerminalView};

#[cfg(test)]
mod tests;

impl Workspace {
    /// The terminals of the server on screen.
    pub(super) fn terminals(&self) -> Option<&Sessions> {
        self.servers().active().map(state::Server::terminals)
    }

    pub(super) fn drawer_is_open(&self) -> bool {
        let shown = self.state.selected().zip(self.terminals());
        shown.is_some_and(|(thread, terminals)| terminals.is_open(thread))
    }

    /// The thread on screen, if a shell can start in its folder.
    fn thread_for_a_shell(&self) -> Option<ThreadId> {
        self.thread_folder()?;
        self.state.selected().cloned()
    }

    fn act_on_terminals(&mut self, thread: ThreadId, act: TerminalAct, cx: &mut Context<Self>) {
        let act = TerminalChange::Act { thread, act };
        self.take(Input::Terminals(act), cx);
    }

    /// Shows the selected thread's terminals, starting one if it has none,
    /// or puts them away still running.
    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.thread_for_a_shell() {
            self.act_on_terminals(thread, TerminalAct::Toggle, cx);
            self.show_terminal(window, cx);
        }
    }

    /// Starts another terminal where the focused one shows, as upstream's
    /// new terminal chord: beside it in the panel for a panel terminal, else
    /// in the drawer.
    pub(super) fn new_terminal_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.focused_terminal(window, cx) {
            Some((_, Refocus::Panel)) => self.open_terminal_in_panel(window, cx),
            _ => self.new_terminal(window, cx),
        }
    }

    /// Starts another terminal in the selected thread's drawer and shows it.
    pub(super) fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.thread_for_a_shell() {
            self.act_on_terminals(thread, TerminalAct::New, cx);
            self.show_terminal(window, cx);
        }
    }

    /// Runs a code block's shell command in a terminal of the selected
    /// thread, as upstream's run button: an idle terminal it has, or a new
    /// one, shown and focused, with the command typed into it.
    pub(super) fn run_in_terminal(
        &mut self,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.thread_for_a_shell() else {
            return;
        };
        self.act_on_terminals(thread, TerminalAct::ForCommand, cx);
        if let Some(view) = self.ensure_terminal_view(cx) {
            Self::remember_drawer_open(cx);
            view.update(cx, |view, cx| {
                view.type_command(command, cx);
                view.focus(window, cx);
            });
        }
    }

    /// Ends the focused terminal, wherever it shows, else the drawer's on
    /// screen. Focus goes to what takes its place.
    pub(super) fn close_active_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.state.selected().cloned() else {
            return;
        };
        let focused = self.focused_terminal(window, cx);
        let Some((id, place)) = focused.or_else(|| {
            let id = self.terminals()?.active(&thread)?.to_owned();
            Some((id, Refocus::Drawer))
        }) else {
            return;
        };
        self.close_terminal(thread, id, cx);
        self.refocus_terminal(place, window, cx);
    }

    /// Shows the terminal `delta` tabs away from the focused one: among the
    /// panel's terminal tabs for a panel terminal, else among the drawer's.
    pub(super) fn step_terminal(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.state.selected().cloned() else {
            return;
        };
        if let Some((id, Refocus::Panel)) = self.focused_terminal(window, cx) {
            let next = self.terminals().and_then(|terminals| {
                let next = terminals.step_in_panel(&thread, &id, delta);
                next.map(str::to_owned)
            });
            if let Some(next) = next {
                self.show_panel_terminal(&next, window, cx);
            }
            return;
        }
        self.act_on_terminals(thread, TerminalAct::Step(delta), cx);
        self.show_terminal(window, cx);
    }

    fn select_terminal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.thread_with_terminal(id, Refocus::Drawer) {
            self.act_on_terminals(thread, TerminalAct::Select(id.to_owned()), cx);
            self.show_terminal(window, cx);
        }
    }

    /// The thread on screen, if it has the terminal `id` in `place`. It may have
    /// ended or moved since its control was drawn.
    fn thread_with_terminal(&self, id: &str, place: Refocus) -> Option<ThreadId> {
        let thread = self.state.selected()?;
        let terminals = self.terminals()?;
        terminals.tab(thread, id)?;
        let is_there = terminals.in_panel(thread, id) == (place == Refocus::Panel);
        is_there.then(|| thread.clone())
    }

    /// Ends a terminal of a thread of the server on screen.
    fn close_terminal(&mut self, thread: ThreadId, id: String, cx: &mut Context<Self>) {
        if let Some(server) = self.servers().active().map(state::Server::id) {
            self.end_terminal(server, thread, id, cx);
        }
    }

    /// Ends a terminal and takes its tab away.
    fn end_terminal(
        &mut self,
        server: ServerId,
        thread: ThreadId,
        terminal: String,
        cx: &mut Context<Self>,
    ) {
        let ended = TerminalChange::Ended {
            server,
            thread,
            terminal,
        };
        self.take(Input::Terminals(ended), cx);
        self.sync_panel_terminals();
    }

    /// Gives focus to what takes an ended terminal's place: in the drawer
    /// its terminal on screen, in the panel the tab that shows if it is a
    /// terminal; else the conversation's composer.
    pub(super) fn refocus_terminal(
        &mut self,
        place: Refocus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match place {
            Refocus::Drawer => self.show_terminal(window, cx),
            Refocus::Panel => match self.panel.tabs.active().cloned() {
                Some(PanelTab::Terminal(id)) => self.show_panel_terminal(&id, window, cx),
                _ => self
                    .thread_view
                    .update(cx, |view, cx| view.focus_composer(window, cx)),
            },
        }
    }

    /// The selected thread's terminal with focus, and where it shows.
    pub(super) fn focused_terminal(&self, window: &Window, cx: &App) -> Option<(String, Refocus)> {
        let focused = self.stage.terminals.focused(window, cx)?;
        let (thread, id) = self.state.terminal(focused)?.key;
        let shown = self.shown_terminal(id) == Some(focused);
        let place = if self.terminals()?.in_panel(thread, id) {
            Refocus::Panel
        } else {
            Refocus::Drawer
        };
        shown.then(|| (id.clone(), place))
    }

    /// Makes the panel's terminal tabs the selected thread's, as its
    /// terminals in the panel come and go and as another thread shows.
    pub(super) fn sync_panel_terminals(&mut self) {
        let shown = self.state.selected().zip(self.terminals());
        let panel = shown.map_or_else(Vec::new, |(thread, terminals)| {
            terminals.panel(thread).to_vec()
        });
        let empty_launcher = self.panel.tabs.is_empty() && self.panel.tabs.is_shown();
        self.panel.tabs.show_terminals(&panel);
        if empty_launcher && self.panel.tabs.is_empty() {
            self.panel.tabs.toggle_collapsed();
        }
    }

    /// Starts a terminal in the selected thread as a panel tab, as
    /// upstream's "Terminal" in the panel's launcher, and gives it focus.
    pub(super) fn open_terminal_in_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.thread_for_a_shell() else {
            return;
        };
        let act = TerminalAct::ToPanel {
            terminal: None,
            fresh: true,
        };
        self.act_on_terminals(thread.clone(), act, cx);
        self.sync_panel_terminals();
        let started = self.terminals().and_then(|all| all.panel(&thread).last());
        if let Some(id) = started.cloned() {
            self.show_panel_terminal(&id, window, cx);
        }
    }

    /// Shows the selected thread's panel terminal `id` in the panel and
    /// gives it focus.
    pub(super) fn show_panel_terminal(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.panel.tabs.activate(&PanelTab::Terminal(id.to_owned()));
        if let Some(view) = self.terminal_view(id, cx) {
            view.update(cx, |view, cx| view.focus(window, cx));
        }
        cx.notify();
    }

    /// Moves the selected thread's drawer terminal `id` to a panel tab,
    /// shown and focused there, its shell still running.
    pub(super) fn move_terminal_to_panel(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.thread_with_terminal(id, Refocus::Drawer) else {
            return;
        };
        let act = TerminalAct::ToPanel {
            terminal: Some(id.to_owned()),
            fresh: false,
        };
        self.act_on_terminals(thread, act, cx);
        self.sync_panel_terminals();
        self.show_panel_terminal(id, window, cx);
    }

    /// Moves the selected thread's panel terminal `id` to the drawer, which
    /// opens on it with focus, its shell still running.
    pub(super) fn move_terminal_to_drawer(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(thread) = self.thread_with_terminal(id, Refocus::Panel) {
            self.act_on_terminals(thread, TerminalAct::ToDrawer(id.to_owned()), cx);
            self.sync_panel_terminals();
            self.show_terminal(window, cx);
        }
    }

    /// Ends the selected thread's panel terminal `id`, as closing its tab
    /// does. When its tab showed, the next frame gives focus to what shows
    /// in its place.
    pub(super) fn close_panel_terminal(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(thread) = self.state.selected().cloned() else {
            return;
        };
        let tab = PanelTab::Terminal(id.to_owned());
        let shown = self.panel.tabs.is_active(&tab);
        self.close_terminal(thread, id.to_owned(), cx);
        if shown {
            self.stage.terminals.refocus = Some(Refocus::Panel);
        }
    }

    /// Gives focus to the drawer's terminal on screen, or to the conversation
    /// while the drawer is closed.
    fn show_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.ensure_terminal_view(cx) {
            Some(view) => {
                Self::remember_drawer_open(cx);
                view.update(cx, |view, cx| view.focus(window, cx));
            }
            None => self.focus_after_collapse(window, cx),
        }
    }

    /// The view of the terminal the selected thread's drawer shows, made the
    /// first time it shows.
    pub(super) fn ensure_terminal_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalView>> {
        let thread = self.state.selected()?;
        let terminals = self.terminals().filter(|all| all.is_open(thread))?;
        let id = terminals.active(thread)?.to_owned();
        self.terminal_view(&id, cx)
    }

    /// The view of the selected thread's terminal `id`, wherever it shows,
    /// made the first time it shows. None when the thread has no such
    /// terminal or no folder to start it in.
    pub(super) fn terminal_view(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalView>> {
        self.thread_folder()?;
        if self.shown_terminal(id).is_none() {
            // It is drawn, or is about to be.
            let shows = TerminalChange::Shows(id.to_owned());
            self.take_quietly(Input::Terminals(shows), cx);
        }
        let shown = self.shown_terminal(id)?;
        self.stage.terminals.view(shown).cloned()
    }

    /// The selected thread's terminal `id`, if it showed.
    fn shown_terminal(&self, id: &str) -> Option<TerminalId> {
        let key = (self.state.selected()?.clone(), id.to_owned());
        self.servers().active()?.shown_terminal(&key)
    }

    /// Has a view for each terminal of `open` and for no other.
    pub(super) fn keep_terminal_views(&mut self, open: Vec<TerminalId>, cx: &mut Context<Self>) {
        for id in self.stage.terminals.keep(open) {
            let Some(terminal) = self.state.terminal(id) else {
                continue;
            };
            let Some(backend) = self.runs.backend(terminal.server) else {
                continue;
            };
            let (thread, name) = terminal.key.clone();
            let (folder, backend) = (terminal.folder.to_owned(), backend.clone());
            let worktree = terminal.worktree.map(str::to_owned);
            let view = cx.new(|cx| TerminalView::new(thread, name, folder, worktree, backend, cx));
            let events = cx.subscribe(&view, move |this, _, event, cx| match event {
                TerminalEvent::Exited => this.terminal_exited(id, cx),
                TerminalEvent::CommandRunning(_) => {}
            });
            self.stage.terminals.insert(id, view, events);
        }
    }

    /// The shell of a terminal ended, on screen or not.
    fn terminal_exited(&mut self, id: TerminalId, cx: &mut Context<Self>) {
        let Some(terminal) = self.state.terminal(id) else {
            return;
        };
        let (server, (thread, name)) = (terminal.server, terminal.key.clone());
        let on_screen = self.shown_terminal(&name) == Some(id);
        let active = self.terminals().and_then(|all| all.active(&thread));
        let in_drawer = on_screen && active == Some(name.as_str());
        let tab = PanelTab::Terminal(name.clone());
        let in_panel = on_screen && self.panel.tabs.is_active(&tab);
        self.end_terminal(server, thread, name, cx);
        // The next frame moves focus on, to the next tab or the composer.
        if in_drawer {
            self.stage.terminals.refocus = Some(Refocus::Drawer);
        } else if in_panel {
            self.stage.terminals.refocus = Some(Refocus::Panel);
        }
    }

    /// Takes an item of a terminal's stream from `from`, whichever server is
    /// on screen, as its shell keeps running.
    pub(super) fn receive_terminal(
        &mut self,
        from: &ServerKey,
        thread: ThreadId,
        terminal: String,
        event: AttachEvent,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self
            .claude_add_terminal(from, &thread, &terminal)
            .or_else(|| self.claude_install_terminal(from, &thread, &terminal))
        {
            view.update(cx, |view, cx| view.receive(event, cx));
            return;
        }
        let server = self.servers().get(from);
        let shown = server.and_then(|server| server.shown_terminal(&(thread, terminal)));
        if let Some(view) = shown.and_then(|id| self.stage.terminals.view(id)) {
            view.update(cx, |view, cx| view.receive(event, cx));
        }
    }

    /// Takes in that a terminal could not start because `folder` is not
    /// there, with what the server says. The folder of a project can be
    /// changed to where the user moved it.
    pub(super) fn terminal_folder_missing(
        &mut self,
        from: &ServerKey,
        thread: ThreadId,
        terminal: String,
        folder: &str,
        message: String,
        cx: &mut Context<Self>,
    ) {
        let key = (thread, terminal);
        if let Some(project) = self.project_in(from, folder)
            && let Some(server) = self.servers().get(from)
            && let Some(shown) = server.shown_terminal(&key)
            && let Some(view) = self.stage.terminals.view(shown)
        {
            let change = cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.change_project_folder(project.clone(), window, cx);
            });
            view.update(cx, |view, cx| view.folder_missing(Rc::new(change), cx));
            return;
        }
        let (thread, terminal) = key;
        self.receive_terminal(from, thread, terminal, AttachEvent::Error { message }, cx);
    }

    /// Tells the terminals of the server at `from` where they start, once a project
    /// of it is in another folder.
    pub(super) fn follow_terminal_folders(&self, from: &ServerKey, cx: &mut App) {
        let Some(server) = self.servers().get(from) else {
            return;
        };
        for (id, folder) in server.terminal_folders() {
            if let Some(view) = self.stage.terminals.view(id) {
                view.update(cx, |view, cx| view.follow_folder(folder, cx));
            }
        }
    }

    /// What follows once the state has the terminals the server on screen runs,
    /// those started before tern launched too.
    pub(super) fn terminals_listed(&mut self, cx: &mut Context<Self>) {
        self.ensure_terminal_view(cx);
        self.sync_panel_terminals();
    }

    fn remember_drawer_open(cx: &mut App) {
        if prefs::get(cx).panels.terminal.mode == PanelMode::Collapsed {
            prefs::update_panels(
                |panels| panels.set_mode(Surface::Terminal, PanelMode::Expanded),
                cx,
            );
        }
    }

    pub(super) fn remember_drawer_closed(cx: &mut App) {
        prefs::update_panels(
            |panels| panels.set_mode(Surface::Terminal, PanelMode::Collapsed),
            cx,
        );
    }

    /// Opens the drawer of the thread on screen as the last quit left it, once
    /// the server's list has a terminal for it.
    pub(super) fn restore_terminal_drawer(&mut self, cx: &mut Context<Self>) {
        if self.state.restores_drawer() {
            // The frame being drawn shows it.
            self.take_quietly(Input::Terminals(TerminalChange::DrawerRestored), cx);
        }
    }

    /// The drawer of the selected thread, while it is open.
    pub(super) fn render_terminal_drawer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.ensure_terminal_view(cx)?;
        let (thread, terminals) = self.state.selected().zip(self.terminals())?;
        let tabs: Vec<_> = terminals.drawer_tabs(thread).into_iter().cloned().collect();
        let active = terminals.active(thread).map(str::to_owned);
        let tools = side(prefs::get(cx).panels.tools.dock);
        let dock_buttons = docks::layout_buttons(self, Surface::Terminal, cx);
        Some(surfaces::render_drawer(
            view,
            &tabs,
            active,
            tools,
            dock_buttons,
            cx,
        ))
    }

    /// The name of the selected thread's terminal `id` on its tab.
    pub(super) fn terminal_label(&self, id: &str, cx: &App) -> SharedString {
        let shown = self.state.selected().zip(self.terminals());
        let tab = shown.and_then(|(thread, terminals)| terminals.tab(thread, id));
        surfaces::label(tab.map(|tab| &tab.label), cx)
    }

    /// The panel tab of the selected thread's terminal `id`: a header with
    /// its folder and its controls, over the terminal.
    pub(super) fn render_panel_terminal(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.terminal_view(id, cx)?;
        let folder = self.thread_folder().unwrap_or_default();
        let drawer = side(prefs::get(cx).panels.terminal.dock);
        let terminal = surfaces::render_panel(id, view, folder, drawer, cx);
        let shown = Self::hear_terminal_commands(div().size_full(), cx).child(terminal);
        Some(shown.into_any_element())
    }
}

/// Where `dock` puts a surface, as the terminal's controls draw it.
fn side(dock: Dock) -> Side {
    match dock {
        Dock::Right => Side::Right,
        Dock::Bottom => Side::Bottom,
    }
}

/// What the drawer's and a panel terminal's controls ask of the workspace.
/// Each calls the workspace's own method of the same name.
impl Host for Workspace {
    fn select_terminal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        Workspace::select_terminal(self, id, window, cx);
    }

    fn close_drawer_terminal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.state.selected().cloned() {
            self.close_terminal(thread, id.to_owned(), cx);
            self.show_terminal(window, cx);
        }
    }

    fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Workspace::new_terminal(self, window, cx);
    }

    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Workspace::toggle_terminal(self, window, cx);
    }

    fn move_terminal_to_panel(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        Workspace::move_terminal_to_panel(self, id, window, cx);
    }

    fn open_terminal_in_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Workspace::open_terminal_in_panel(self, window, cx);
    }

    fn move_terminal_to_drawer(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        Workspace::move_terminal_to_drawer(self, id, window, cx);
    }
}
