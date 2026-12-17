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

use std::collections::HashMap;

use tern_core::panel::PanelTab;
use tern_protocol::terminal::{AttachEvent, MetadataEvent};
use tern_terminal::{Label, Sessions, Toggled};

use super::*;
use crate::prefs::panels::{Dock, PanelMode, Surface};
use tern_terminal_view::{TerminalEvent, TerminalView};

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
}

#[cfg(test)]
mod tests {
    use super::{ServerTerminals, ThreadId, Toggled};

    #[test]
    fn restore_drawer_reuses_a_session_and_waits_when_none_exists() {
        let mut terminals = ServerTerminals::default();
        let thread = ThreadId("synthetic-thread".into());
        assert!(!terminals.restore_drawer(&thread));
        assert!(terminals.sessions.tabs(&thread).is_empty());

        let id = terminals.sessions.open_new(&thread);
        assert_eq!(terminals.sessions.toggle(&thread), Toggled::Closed);
        assert!(terminals.restore_drawer(&thread));
        assert!(terminals.restore_drawer(&thread));
        assert_eq!(terminals.sessions.active(&thread), Some(id.as_str()));
        assert_eq!(terminals.sessions.tabs(&thread).len(), 1);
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
        self.draft.is_none()
            && self
                .selected
                .as_ref()
                .zip(self.servers.active())
                .is_some_and(|(thread, server)| server.terminals.is_open(thread))
    }

    fn terminals_mut(&mut self) -> Option<&mut ServerTerminals> {
        self.servers
            .active_mut()
            .map(|server| &mut server.terminals)
    }

    /// Shows the selected thread's terminals, starting one if it has none,
    /// or puts them away still running.
    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.selected.clone() else {
            return;
        };
        if self.draft.is_some() || self.thread_folder().is_none() {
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
        let Some(thread) = self.selected.clone() else {
            return;
        };
        if self.draft.is_some() || self.thread_folder().is_none() {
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
        let Some(thread) = self.selected.clone() else {
            return;
        };
        if self.draft.is_some() || self.thread_folder().is_none() {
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
        let (Some(thread), Some(key)) = (self.selected.clone(), self.servers.active_key().cloned())
        else {
            return;
        };
        let (id, place) = match self.focused_terminal(window, cx) {
            Some(focused) => focused,
            None => {
                let Some(id) = self
                    .servers
                    .active()
                    .and_then(|server| server.terminals.sessions.active(&thread))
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
        let Some(thread) = self.selected.clone() else {
            return;
        };
        if let Some((id, Refocus::Panel)) = self.focused_terminal(window, cx) {
            let panel = self
                .servers
                .active()
                .map(|server| server.terminals.sessions.panel(&thread).to_vec())
                .unwrap_or_default();
            if let Some(index) = panel.iter().position(|other| *other == id) {
                let next = (index as isize + delta).rem_euclid(panel.len() as isize) as usize;
                self.show_panel_terminal(&panel[next], window, cx);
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
        let Some(thread) = self.selected.clone() else {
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
        let Some(entry) = self.servers.get_mut(server) else {
            return;
        };
        let drawer_open = entry.terminals.is_open(thread);
        entry.terminals.sessions.close(thread, id);
        let drawer_closed = drawer_open && !entry.terminals.is_open(thread);
        entry
            .terminals
            .views
            .remove(&(thread.clone(), id.to_owned()));
        tern_terminal::server::close(&entry.backend, thread.clone(), id.to_owned());
        if drawer_closed && self.selected.as_ref() == Some(thread) && self.servers.is_active(server)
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
        let thread = self.selected.as_ref()?;
        let server = self.servers.active()?;
        let (_, id) = server
            .terminals
            .views
            .iter()
            .find(|((owner, _), (view, _))| {
                owner == thread && view.focus_handle(cx).contains_focused(window, cx)
            })
            .map(|(key, _)| key)?;
        let place = if server.terminals.sessions.in_panel(thread, id) {
            Refocus::Panel
        } else {
            Refocus::Drawer
        };
        Some((id.clone(), place))
    }

    /// Makes the panel's terminal tabs the selected thread's, as its
    /// terminals in the panel come and go and as another thread shows.
    pub(super) fn sync_panel_terminals(&mut self) {
        let panel = match (&self.selected, self.draft.is_none()) {
            (Some(thread), true) => self
                .servers
                .active()
                .map(|server| server.terminals.sessions.panel(thread).to_vec())
                .unwrap_or_default(),
            _ => Vec::new(),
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
        let Some(thread) = self.selected.clone() else {
            return;
        };
        if self.draft.is_some() || self.thread_folder().is_none() {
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
        let Some(thread) = self.selected.clone() else {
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
        let Some(thread) = self.selected.clone() else {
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
        let (Some(thread), Some(key)) = (self.selected.clone(), self.servers.active_key().cloned())
        else {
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
        let thread = self.selected.clone()?;
        let sessions = &self.servers.active()?.terminals.sessions;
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
        let thread = self.selected.clone()?;
        let folder = self.thread_folder()?;
        let worktree = self
            .selected_thread()
            .and_then(|thread| thread.worktree_path.clone());
        let key = self.servers.active_key()?.clone();
        let server = self.servers.active_mut()?;
        server.terminals.sessions.tab(&thread, id)?;
        let id = id.to_owned();
        if let Some((view, _)) = server.terminals.views.get(&(thread.clone(), id.clone())) {
            return Some(view.clone());
        }
        let backend = server.backend.clone();
        let view = cx
            .new(|cx| TerminalView::new(thread.clone(), id.clone(), folder, worktree, backend, cx));
        let (closing_thread, closing_id) = (thread.clone(), id.clone());
        let events = cx.subscribe(&view, move |this, _, event, cx| match event {
            TerminalEvent::Exited => {
                let thread_on_screen =
                    this.servers.is_active(&key) && this.selected.as_ref() == Some(&closing_thread);
                let in_drawer = thread_on_screen
                    && this
                        .servers
                        .active()
                        .and_then(|server| server.terminals.sessions.active(&closing_thread))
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
        });
        server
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
        if let Some(view) = self.claude_add_terminal(from, &thread, &terminal) {
            view.update(cx, |view, cx| view.receive(event, cx));
            return;
        }
        let Some(server) = self.servers.get(from) else {
            return;
        };
        if let Some((view, _)) = server.terminals.views.get(&(thread, terminal)) {
            view.update(cx, |view, cx| view.receive(event, cx));
        }
    }

    /// Follows the server's list of terminals, so those started before
    /// tern launched get tabs.
    pub(super) fn receive_terminal_metadata(
        &mut self,
        from: &ServerKey,
        event: MetadataEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        server.terminals.sessions.apply(&event);
        // A terminal the server ended elsewhere goes with its tab, and is
        // not followed again after a reconnect.
        let sessions = &server.terminals.sessions;
        let gone: Vec<(ThreadId, String)> = server
            .terminals
            .views
            .keys()
            .filter(|(thread, id)| !sessions.tabs(thread).iter().any(|tab| &tab.id == id))
            .cloned()
            .collect();
        for (thread, id) in gone {
            server.terminals.views.remove(&(thread.clone(), id.clone()));
            tern_terminal::server::close(&server.backend, thread, id);
        }
        if self.servers.is_active(from) {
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
        if !self.restore_drawer_on_launch || self.draft.is_some() || self.thread_folder().is_none()
        {
            return;
        }
        let Some(thread) = self.selected.clone() else {
            return;
        };
        if let Some(terminals) = self.terminals_mut()
            && terminals.restore_drawer(&thread)
        {
            self.restore_drawer_on_launch = false;
        }
    }

    /// The drawer of the selected thread, while it is open.
    pub(super) fn render_terminal_drawer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread = self.selected.clone()?;
        if self.draft.is_some() {
            return None;
        }
        let view = self.ensure_terminal_view(cx)?;
        let sessions = &self.servers.active()?.terminals.sessions;
        let tabs: Vec<_> = sessions.drawer_tabs(&thread).into_iter().cloned().collect();
        let active = sessions.active(&thread).map(str::to_owned);
        let t = tern_terminal_view::text::t(cx);
        let selected = tabs
            .iter()
            .position(|tab| Some(&tab.id) == active.as_ref())
            .unwrap_or_default();
        let strip_tabs: Vec<AnyElement> = tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let label: SharedString = match &tab.label {
                    Label::Numbered(number) => (t.terminal_n)(*number).into(),
                    Label::Named(name) => name.clone().into(),
                };
                let (closing, shown) = (tab.id.clone(), tab.id.clone());
                let close = Button::new(("close-terminal", index))
                    .ghost()
                    .icon(Icon::new(IconName::Close).size_3())
                    .tooltip(t.close_terminal)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if let (Some(key), Some(thread)) =
                            (this.servers.active_key().cloned(), this.selected.clone())
                        {
                            this.close_terminal(&key, &thread, &closing, cx);
                            this.show_terminal(window, cx);
                        }
                    }));
                look::pill_tab(
                    ("terminal-tab", index),
                    Icon::new(Lucide::SquareTerminal),
                    label,
                    index == selected,
                    close,
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_terminal(&shown, window, cx);
                }))
                .into_any_element()
            })
            .collect();
        let moving = active.clone();
        let destination = match prefs::get(cx).panels.tools.dock {
            Dock::Right => Lucide::PanelRight,
            Dock::Bottom => Lucide::PanelBottom,
        };
        let buttons = h_flex()
            .flex_none()
            .gap_1()
            .child(self.render_dock_buttons(Surface::Terminal, cx))
            .child(
                Button::new("move-terminal-to-panel")
                    .ghost()
                    .small()
                    .icon(destination)
                    .tooltip(crate::l10n::t(cx).terminal_to_tools)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(id) = &moving {
                            this.move_terminal_to_panel(id, window, cx);
                        }
                    })),
            )
            .child(
                Button::new("new-terminal")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .tooltip_with_action(t.new_terminal, &NewTerminal, None)
                    .on_click(cx.listener(|this, _, window, cx| this.new_terminal(window, cx))),
            )
            .child(
                Button::new("hide-terminal")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronDown)
                    .tooltip_with_action(t.hide_terminal, &ToggleTerminal, None)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx))),
            )
            .into_any_element();
        let strip = look::tab_strip("terminal-tabs", strip_tabs, Some(buttons), cx);
        Some(
            v_flex()
                .size_full()
                .bg(cx.theme().background)
                .child(strip)
                .child(div().flex_1().min_h_0().child(view))
                .into_any_element(),
        )
    }
}

impl Workspace {
    /// The name of the selected thread's terminal `id` on its tab.
    pub(super) fn terminal_label(&self, id: &str, cx: &App) -> SharedString {
        let label = self
            .selected
            .as_ref()
            .zip(self.servers.active())
            .and_then(|(thread, server)| server.terminals.sessions.tab(thread, id))
            .map(|tab| tab.label.clone());
        let t = tern_terminal_view::text::t(cx);
        match label {
            Some(Label::Numbered(number)) => (t.terminal_n)(number).into(),
            Some(Label::Named(name)) => name.into(),
            None => t.terminal.into(),
        }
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
        let t = tern_terminal_view::text::t(cx);
        let moving = id.to_owned();
        let destination = match prefs::get(cx).panels.terminal.dock {
            Dock::Right => Lucide::PanelRight,
            Dock::Bottom => Lucide::PanelBottom,
        };
        let theme = cx.theme();
        let header = look::panel_header(cx)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .child(folder),
            )
            .child(
                Button::new("new-panel-terminal")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .tooltip(t.new_terminal)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_terminal_in_panel(window, cx)),
                    ),
            )
            .child(
                Button::new("move-terminal-to-drawer")
                    .ghost()
                    .small()
                    .icon(destination)
                    .tooltip(crate::l10n::t(cx).terminal_to_drawer)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.move_terminal_to_drawer(&moving, window, cx)
                    })),
            );
        Some(
            v_flex()
                .size_full()
                .bg(cx.theme().background)
                .child(header)
                .child(div().flex_1().min_h_0().child(view))
                .into_any_element(),
        )
    }
}

impl ServerTerminals {
    fn restore_drawer(&mut self, thread: &ThreadId) -> bool {
        if self.is_open(thread) {
            return true;
        }
        if self.sessions.drawer_tabs(thread).is_empty() {
            return false;
        }
        matches!(
            self.sessions.toggle(thread),
            Toggled::Opened { created: None }
        )
    }

    /// Whether `thread` shows its drawer.
    pub(super) fn is_open(&self, thread: &ThreadId) -> bool {
        self.sessions.is_open(thread)
    }
}
