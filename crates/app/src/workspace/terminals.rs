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
//! `tern_terminal_view::surfaces`; this keeps the thread's terminals and
//! their views, and what the controls on them do.

use std::collections::HashMap;
use std::rc::Rc;

use tern_core::panel::PanelTab;
use tern_panel_view::docks;
use tern_panel_view::placement::{Dock, PanelMode, Surface};
use tern_protocol::terminal::{AttachEvent, MetadataEvent};
use tern_terminal::{Sessions, Toggled};

use super::*;
use tern_terminal_view::surfaces::{self, Host, Side};
use tern_terminal_view::{TerminalEvent, TerminalView};

#[cfg(test)]
mod tests;

/// A server's terminals: which each thread has, and the views of those
/// shown so far.
#[derive(Default)]
pub(super) struct ServerTerminals {
    pub(super) sessions: Sessions,
    views: HashMap<(ThreadId, String), (Entity<TerminalView>, Subscription)>,
}

impl ServerTerminals {
    /// How many of the thread's terminals run a process.
    pub(super) fn running(&self, thread: &ThreadId) -> usize {
        self.sessions.running(thread)
    }

    /// Takes in that the project in the folder `old` is in `new` now, where
    /// the terminals that did not find the old one start.
    pub(super) fn follow_folder(&self, old: &str, new: &str, cx: &mut App) {
        for (view, _) in self.views.values() {
            view.update(cx, |view, cx| view.follow_folder(old, new, cx));
        }
    }
}

/// Where a terminal that ended showed, so the next frame gives focus to
/// what took its place there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refocus {
    Drawer,
    Panel,
}

impl Workspace {
    pub(super) fn drawer_is_open(&self) -> bool {
        self.state.draft().is_none()
            && self
                .state
                .selected()
                .zip(self.active_run())
                .is_some_and(|(thread, run)| run.old.terminals.is_open(thread))
    }

    fn terminals_mut(&mut self) -> Option<&mut ServerTerminals> {
        self.active_run_mut().map(|run| &mut run.old.terminals)
    }

    /// Shows the selected thread's terminals, starting one if it has none,
    /// or puts them away still running.
    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.state.selected().cloned() else {
            return;
        };
        if self.state.draft().is_some() || self.thread_folder().is_none() {
            return;
        }
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        match terminals.sessions.toggle(&thread) {
            Toggled::Opened { .. } => self.show_terminal(window, cx),
            Toggled::Closed => {
                self.remember_drawer_closed(cx);
                self.focus_after_collapse(window, cx);
            }
        }
        cx.notify();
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
        let Some(thread) = self.state.selected().cloned() else {
            return;
        };
        if self.state.draft().is_some() || self.thread_folder().is_none() {
            return;
        }
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        terminals.sessions.open_new(&thread);
        self.show_terminal(window, cx);
        cx.notify();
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
        let Some(thread) = self.state.selected().cloned() else {
            return;
        };
        if self.state.draft().is_some() || self.thread_folder().is_none() {
            return;
        }
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        terminals.sessions.open_for_command(&thread);
        if let Some(view) = self.ensure_terminal_view(cx) {
            self.remember_drawer_open(cx);
            view.update(cx, |view, cx| {
                view.type_command(command, cx);
                view.focus(window, cx);
            });
        }
        cx.notify();
    }

    /// Ends the focused terminal, wherever it shows, else the drawer's on
    /// screen. Focus goes to what takes its place.
    pub(super) fn close_active_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(thread), Some(key)) = (
            self.state.selected().cloned(),
            self.servers().active_key().cloned(),
        ) else {
            return;
        };
        let (id, place) = match self.focused_terminal(window, cx) {
            Some(focused) => focused,
            None => {
                let Some(id) = self
                    .active_run()
                    .and_then(|run| run.old.terminals.sessions.active(&thread))
                    .map(str::to_owned)
                else {
                    return;
                };
                (id, Refocus::Drawer)
            }
        };
        self.close_terminal(&key, &thread, &id, cx);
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
            let next = self.active_run().and_then(|run| {
                let sessions = &run.old.terminals.sessions;
                sessions
                    .step_in_panel(&thread, &id, delta)
                    .map(str::to_owned)
            });
            if let Some(next) = next {
                self.show_panel_terminal(&next, window, cx);
            }
            return;
        }
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        terminals.sessions.step(&thread, delta);
        self.show_terminal(window, cx);
        cx.notify();
    }

    fn select_terminal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.state.selected().cloned() else {
            return;
        };
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        if terminals.sessions.select(&thread, id) {
            self.show_terminal(window, cx);
            cx.notify();
        }
    }

    /// Ends a terminal of a thread on `server` and takes its tab away. The
    /// conversation takes focus back when the drawer closes with it.
    fn close_terminal(
        &mut self,
        server: &ServerKey,
        thread: &ThreadId,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.run_mut(server) else {
            return;
        };
        let terminals = &mut run.old.terminals;
        let drawer_open = terminals.is_open(thread);
        terminals.sessions.close(thread, id);
        let drawer_closed = drawer_open && !terminals.is_open(thread);
        terminals.views.remove(&(thread.clone(), id.to_owned()));
        tern_terminal::server::close(&run.backend, thread.clone(), id.to_owned());
        if drawer_closed
            && self.state.selected() == Some(thread)
            && self.servers().is_active(server)
        {
            self.remember_drawer_closed(cx);
        }
        self.sync_panel_terminals();
        cx.notify();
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
        let thread = self.state.selected()?;
        let terminals = &self.active_run()?.old.terminals;
        let (_, id) = terminals
            .views
            .iter()
            .find(|((owner, _), (view, _))| {
                owner == thread && view.focus_handle(cx).contains_focused(window, cx)
            })
            .map(|(key, _)| key)?;
        let place = if terminals.sessions.in_panel(thread, id) {
            Refocus::Panel
        } else {
            Refocus::Drawer
        };
        Some((id.clone(), place))
    }

    /// Makes the panel's terminal tabs the selected thread's, as its
    /// terminals in the panel come and go and as another thread shows.
    pub(super) fn sync_panel_terminals(&mut self) {
        let panel = match self.state.selected() {
            Some(thread) => self
                .active_run()
                .map(|run| run.old.terminals.sessions.panel(thread).to_vec())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let empty_launcher = self.panel.tabs.is_empty() && self.panel.tabs.is_shown();
        self.panel.tabs.show_terminals(&panel);
        if empty_launcher && self.panel.tabs.is_empty() {
            self.panel.tabs.toggle_collapsed();
        }
    }

    /// Starts a terminal in the selected thread as a panel tab, as
    /// upstream's "Terminal" in the panel's launcher, and gives it focus.
    pub(super) fn open_terminal_in_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.state.selected().cloned() else {
            return;
        };
        if self.state.draft().is_some() || self.thread_folder().is_none() {
            return;
        }
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        let id = terminals.sessions.open_new_in_panel(&thread);
        self.sync_panel_terminals();
        self.show_panel_terminal(&id, window, cx);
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
        let Some(thread) = self.state.selected().cloned() else {
            return;
        };
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        if !terminals.sessions.move_to_panel(&thread, id) {
            return;
        }
        if !terminals.is_open(&thread) {
            self.remember_drawer_closed(cx);
        }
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
        let Some(thread) = self.state.selected().cloned() else {
            return;
        };
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        if !terminals.sessions.move_to_drawer(&thread, id) {
            return;
        }
        self.sync_panel_terminals();
        self.show_terminal(window, cx);
        cx.notify();
    }

    /// Ends the selected thread's panel terminal `id`, as closing its tab
    /// does. When its tab showed, the next frame gives focus to what shows
    /// in its place.
    pub(super) fn close_panel_terminal(&mut self, id: &str, cx: &mut Context<Self>) {
        let (Some(thread), Some(key)) = (
            self.state.selected().cloned(),
            self.servers().active_key().cloned(),
        ) else {
            return;
        };
        let shown = self
            .panel
            .tabs
            .is_active(&PanelTab::Terminal(id.to_owned()));
        self.close_terminal(&key, &thread, id, cx);
        if shown {
            self.refocus_after_terminal = Some(Refocus::Panel);
        }
    }

    /// Makes the view of the selected thread's terminal on screen, if it
    /// has none yet, and gives it focus.
    fn show_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.ensure_terminal_view(cx) {
            Some(view) => {
                self.remember_drawer_open(cx);
                view.update(cx, |view, cx| view.focus(window, cx));
            }
            None => self.focus_after_collapse(window, cx),
        }
    }

    /// The view of the terminal the selected thread shows, made the first
    /// time it shows.
    pub(super) fn ensure_terminal_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalView>> {
        let thread = self.state.selected().cloned()?;
        let sessions = &self.active_run()?.old.terminals.sessions;
        if !sessions.is_open(&thread) {
            return None;
        }
        let id = sessions.active(&thread)?.to_owned();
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
        let thread = self.state.selected().cloned()?;
        let folder = self.thread_folder()?;
        let worktree = self
            .selected_thread()
            .and_then(|thread| thread.worktree_path.clone());
        let key = self.servers().active_key()?.clone();
        let run = self.active_run_mut()?;
        run.old.terminals.sessions.tab(&thread, id)?;
        let id = id.to_owned();
        if let Some((view, _)) = run.old.terminals.views.get(&(thread.clone(), id.clone())) {
            return Some(view.clone());
        }
        let backend = run.backend.clone();
        let view = cx
            .new(|cx| TerminalView::new(thread.clone(), id.clone(), folder, worktree, backend, cx));
        let (closing_thread, closing_id) = (thread.clone(), id.clone());
        let events = cx.subscribe(&view, move |this, _, event, cx| match event {
            TerminalEvent::Exited => {
                let thread_on_screen = this.servers().is_active(&key)
                    && this.state.selected() == Some(&closing_thread);
                let in_drawer = thread_on_screen
                    && this
                        .active_run()
                        .and_then(|run| run.old.terminals.sessions.active(&closing_thread))
                        == Some(closing_id.as_str());
                let in_panel = thread_on_screen
                    && this
                        .panel
                        .tabs
                        .is_active(&PanelTab::Terminal(closing_id.clone()));
                this.close_terminal(&key, &closing_thread, &closing_id, cx);
                // The next frame moves focus on, to the next tab or the composer.
                if in_drawer {
                    this.refocus_after_terminal = Some(Refocus::Drawer);
                } else if in_panel {
                    this.refocus_after_terminal = Some(Refocus::Panel);
                }
            }
            TerminalEvent::CommandRunning(_) => {}
        });
        self.active_run_mut()?
            .old
            .terminals
            .views
            .insert((thread, id), (view.clone(), events));
        Some(view)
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
        let Some(run) = self.run(from) else {
            return;
        };
        if let Some((view, _)) = run.old.terminals.views.get(&(thread, terminal)) {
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
            && let Some(run) = self.run(from)
            && let Some((view, _)) = run.old.terminals.views.get(&key)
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

    /// Follows the server's list of terminals, so those started before
    /// tern launched get tabs.
    pub(super) fn receive_terminal_metadata(
        &mut self,
        from: &ServerKey,
        event: MetadataEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.run_mut(from) else {
            return;
        };
        let terminals = &mut run.old.terminals;
        terminals.sessions.apply(&event);
        // A terminal the server ended elsewhere goes with its tab, and is
        // not followed again after a reconnect.
        let sessions = &terminals.sessions;
        let gone: Vec<(ThreadId, String)> = terminals
            .views
            .keys()
            .filter(|(thread, id)| !sessions.tabs(thread).iter().any(|tab| &tab.id == id))
            .cloned()
            .collect();
        for (thread, id) in gone {
            terminals.views.remove(&(thread.clone(), id.clone()));
            tern_terminal::server::close(&run.backend, thread, id);
        }
        if self.servers().is_active(from) {
            self.ensure_terminal_view(cx);
            self.sync_panel_terminals();
            cx.notify();
        }
    }

    fn remember_drawer_open(&mut self, cx: &mut App) {
        self.restore_drawer_on_launch = false;
        if prefs::get(cx).panels.terminal.mode == PanelMode::Collapsed {
            prefs::update_panels(
                |panels| panels.set_mode(Surface::Terminal, PanelMode::Expanded),
                cx,
            );
        }
    }

    pub(super) fn remember_drawer_closed(&mut self, cx: &mut App) {
        self.restore_drawer_on_launch = false;
        prefs::update_panels(
            |panels| panels.set_mode(Surface::Terminal, PanelMode::Collapsed),
            cx,
        );
    }

    /// Wait for the server's terminal list before restoring an open drawer
    /// for the selected thread.
    pub(super) fn restore_terminal_drawer(&mut self) {
        if !self.restore_drawer_on_launch
            || self.state.draft().is_some()
            || self.thread_folder().is_none()
        {
            return;
        }
        let Some(thread) = self.state.selected().cloned() else {
            return;
        };
        if let Some(terminals) = self.terminals_mut()
            && terminals.sessions.restore_drawer(&thread)
        {
            self.restore_drawer_on_launch = false;
        }
    }

    /// The drawer of the selected thread, while it is open.
    pub(super) fn render_terminal_drawer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread = self.state.selected().cloned()?;
        let view = self.ensure_terminal_view(cx)?;
        let sessions = &self.active_run()?.old.terminals.sessions;
        let tabs: Vec<_> = sessions.drawer_tabs(&thread).into_iter().cloned().collect();
        let active = sessions.active(&thread).map(str::to_owned);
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
        let label = self
            .state
            .selected()
            .zip(self.active_run())
            .and_then(|(thread, run)| run.old.terminals.sessions.tab(thread, id))
            .map(|tab| &tab.label);
        surfaces::label(label, cx)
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
        if let (Some(key), Some(thread)) = (
            self.servers().active_key().cloned(),
            self.state.selected().cloned(),
        ) {
            self.close_terminal(&key, &thread, id, cx);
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

impl ServerTerminals {
    /// Whether `thread` shows its drawer.
    pub(super) fn is_open(&self, thread: &ThreadId) -> bool {
        self.sessions.is_open(thread)
    }
}
