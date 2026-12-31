//! The panel beside the conversation: a tab per tool, such as the device,
//! and per item opened there, such as a file.

use tern_conversation_view::side_chat::Host as _;
use tern_core::panel::close_key::{self, AfterClose};
use tern_core::panel::launcher::{self, Offer, Place, Surface};
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::DeviceKey;
use tern_devices::mini_player::Source;
use tern_panel_view::placement::{PanelMode, Surface as DockSurface};
use tern_panel_view::tabs::{self, AddMenu, Face, Strip};
use tern_scheduled_view::workflows::WorkflowsPage;

use super::*;
use crate::state::{PanelChange, Slot, StashChange, TabChange};

#[cfg(test)]
mod close_tab_tests;
#[cfg(test)]
mod strip_tests;

impl Workspace {
    /// The file in the tab that shows, if a file shows.
    pub(super) fn active_file(&self) -> Option<&FilePanel> {
        match self.panel().tabs().active()? {
            PanelTab::File(path) => self.views()?.files.get(path),
            PanelTab::Files(id) => self.files_tab(*id)?.preview.as_ref(),
            PanelTab::Tool(_)
            | PanelTab::Device { .. }
            | PanelTab::MacApp
            | PanelTab::Preview(_)
            | PanelTab::Terminal(_)
            | PanelTab::SideChat(_)
            | PanelTab::Subagent(_)
            | PanelTab::NewSubagent => None,
        }
    }

    fn active_file_mut(&mut self) -> Option<&mut FilePanel> {
        let views = self.stage.panels.views_mut(self.state.panel().slot());
        match self.state.panel().tabs().active()? {
            PanelTab::File(path) => views.files.get_mut(path),
            PanelTab::Files(id) => {
                let mut tabs = views.files_tabs.iter_mut();
                tabs.find(|tab| tab.id == *id)?.preview.as_mut()
            }
            _ => None,
        }
    }

    /// Switches the SVG or markdown in the tab that shows between how it
    /// looks and its code. Focus in the file stays in it: the editor that
    /// has it may go, and the shortcuts would have nowhere to start from.
    pub(super) fn toggle_file_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.stage.panels.file_focus.contains_focused(window, cx);
        if let Some(file) = self.active_file_mut() {
            if let Some(rendered) = file.toggle_preview() {
                prefs::set_render_markdown(rendered, cx);
            }
            if had_focus {
                window.focus(&self.stage.panels.file_focus, cx);
            }
            cx.notify();
        }
    }

    /// Wraps the long lines of the file in the tab that shows, or stops.
    pub(super) fn toggle_word_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(file) = self.active_file_mut() {
            file.toggle_word_wrap(window, cx);
            cx.notify();
        }
    }

    /// Closes a tab. A live device the agent opened floats over the
    /// conversation instead, with the setting on, as upstream's does, unless
    /// something else floats there. One the user opened closes. The last tab
    /// of a file with edits not saved asks first, with auto save off.
    pub(super) fn close_panel_tab(&mut self, tab: &PanelTab, cx: &mut Context<Self>) {
        if let Some(target) = self.unsaved_in_tab(tab) {
            let (tab, owner) = (tab.clone(), self.state.panel_owner().clone());
            self.ask_unsaved(
                vec![target],
                move |this, cx| {
                    // The tab is closed where it was asked about.
                    if *this.state.panel_owner() == owner {
                        this.let_go(&tab, cx);
                    }
                },
                cx,
            );
            return;
        }
        if let Some(device) = DeviceKey::of_tab(tab)
            && !self.user_opened(&device)
            && tern_devices::mini_player::floats_on_close(prefs::get(cx).auto_float, true)
            && let Some(thread) = self.thread_key()
        {
            let source = Source::Device(device.clone());
            let players = &self.floating.players;
            let free = !players.is_taken(&thread) || players.floats(&thread, &source);
            if free && !self.floating.is_waiting(&thread, &device) {
                self.float(source, cx);
                return;
            }
        }
        self.let_go(tab, cx);
    }

    /// The shortcut that closes the panel's tab fired, with focus in the
    /// panel. The key event that sent it comes next and says whether the
    /// key repeats ([`close_key::Press`]). With no tab open, as in the
    /// launcher, the key goes on, as upstream's does.
    pub(super) fn press_close_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.propagate();
        if self.panel().tabs().active().is_none()
            || (self.listing.is_some() && !self.listing_panel_shown())
        {
            return;
        }
        let mut press = self.state.close_tab_press();
        press.press();
        self.take_quietly(Input::CloseTabPress(press), cx);
        // Dispatched without a key event, it closes as its turn ends.
        cx.defer_in(window, |this, window, cx| {
            let mut press = this.state.close_tab_press();
            let closes = press.settle();
            this.take_quietly(Input::CloseTabPress(press), cx);
            if closes {
                this.close_shown_tab(window, cx);
            }
        });
    }

    /// Takes the key event of a press of the shortcut that closes the
    /// panel's tab, and closes the tab unless the key repeats, so a held
    /// key closes one tab.
    pub(super) fn close_tab_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut press = self.state.close_tab_press();
        let Some(closes) = press.key_down(event.is_held) else {
            return;
        };
        self.take_quietly(Input::CloseTabPress(press), cx);
        cx.stop_propagation();
        if closes {
            self.close_shown_tab(window, cx);
        }
    }

    /// Closes the tab that shows, as its close button does. Once the last
    /// one closes, the panel is put away and the keys go to the
    /// conversation. Otherwise the panel keeps focus for the next press.
    /// A tab that asks first leaves both as they are.
    fn close_shown_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.panel().tabs().active().cloned() else {
            return;
        };
        self.close_panel_tab(&tab, cx);
        match close_key::after_close(self.panel().tabs(), &tab) {
            AfterClose::PutAway => self.focus_after_collapse(window, cx),
            AfterClose::NextTab => window.focus(&self.stage.panels.focus, cx),
            AfterClose::StillOpen => {}
        }
        cx.notify();
    }

    /// Closes a tab and lets go of what it shows. A device closed here
    /// stays closed until the thread opens another.
    pub(super) fn let_go(&mut self, tab: &PanelTab, cx: &mut Context<Self>) {
        let slot = self.panel().slot();
        match tab {
            // Closing a side chat's tab throws away one that never ran.
            PanelTab::SideChat(side) => {
                self.close_side_chat(side, cx);
                return;
            }
            // The conversation beside moves to the tab that shows next.
            PanelTab::Subagent(_) => {}
            PanelTab::NewSubagent => self.close_new_subagent_tab(),
            PanelTab::File(path) => {
                // Its last edits are written as it closes.
                if let Some(file) = self.views_mut().files.remove(path) {
                    self.leave_file(file.save_target(), cx);
                }
            }
            // Dropping the tab takes its page off the window and frees it.
            PanelTab::Preview(id) => self.drop_preview(slot, *id, cx),
            // Closing the tab ends its shell, as closing a drawer tab does.
            PanelTab::Terminal(id) => self.close_panel_terminal(id, cx),
            PanelTab::Device { .. } => {
                if let Some(device) = DeviceKey::of_tab(tab) {
                    self.put_away_device(&device, true, cx);
                    self.follow_devices(cx);
                }
            }
            PanelTab::Tool(ToolTab::Device) => self.views_mut().devices = None,
            PanelTab::MacApp => {
                // One window is mirrored for every thread, so its tab
                // closes in the others too.
                self.change_panels(PanelChange::CloseEverywhere(tab.clone()), cx);
                #[cfg(target_os = "macos")]
                {
                    self.mac_app = None;
                    // Agents lose the window with the tab.
                    self.share_mac_app(None, cx);
                }
            }
            PanelTab::Tool(ToolTab::Changes) => self.views_mut().changes = None,
            PanelTab::Tool(ToolTab::PullRequest) => self.views_mut().pull_request = None,
            // The CLI it runs stops once no thread's panel has the tab.
            PanelTab::Tool(ToolTab::Docker) => {}
            PanelTab::Tool(ToolTab::Search) => self.views_mut().project_search = None,
            PanelTab::Files(id) => self.drop_files_tab(slot, *id, cx),
            // Files opens as [`PanelTab::Files`].
            PanelTab::Tool(ToolTab::Explorer) => {}
            // Source Control draws from the workspace's Git state.
            PanelTab::Tool(ToolTab::SourceControl) => {}
        }
        self.change_tabs(slot, TabChange::Close(tab.clone()), cx);
        self.let_go_of_unused(cx);
        self.sync_beside_view(cx);
        cx.notify();
    }

    /// Shows the Mac app tab, or hides it when it shows.
    #[cfg(target_os = "macos")]
    pub(super) fn toggle_mac_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::MacApp;
        if self.panel().tabs().is_active(&tab) {
            self.close_panel_tab(&tab, cx);
            return;
        }
        self.open_mac_app(window, cx);
    }

    /// Shows the Mac app tab, with what it mirrors kept from before.
    #[cfg(target_os = "macos")]
    pub(super) fn open_mac_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.place_mac_app(self.panel().slot(), cx);
        window.focus(&panel.focus_handle(cx), cx);
        cx.notify();
    }

    /// Puts the Mac app tab in the panel at `slot` and leaves the keys where they are.
    #[cfg(target_os = "macos")]
    pub(super) fn place_mac_app(
        &mut self,
        slot: Slot,
        cx: &mut Context<Self>,
    ) -> Entity<tern_devices_view::mac_app_panel::MacAppPanel> {
        use tern_devices_view::mac_app_panel::{CloseMacApp, MacAppPanel};
        use tern_devices_view::place::{Float, OpenWindow};
        let panel = match &self.mac_app {
            Some(panel) => panel.clone(),
            None => {
                let panel = cx.new(MacAppPanel::new);
                let source = || Source::MacApp;
                cx.subscribe(&panel, move |this, _, _: &Float, cx| {
                    this.float(source(), cx)
                })
                .detach();
                cx.subscribe(&panel, move |this, _, _: &OpenWindow, cx| {
                    this.toggle_window(source(), cx)
                })
                .detach();
                cx.subscribe(&panel, |this, _, _: &CloseMacApp, cx| {
                    this.close_panel_tab(&PanelTab::MacApp, cx)
                })
                .detach();
                self.watch_mac_app_share(&panel, cx);
                self.mac_app = Some(panel.clone());
                panel
            }
        };
        self.sync_mac_app_folder(cx);
        self.open_tab(slot, PanelTab::MacApp, cx);
        panel
    }

    /// Tells the Mac app tab the thread's folder, where it looks for an
    /// Xcode project to build.
    #[cfg(target_os = "macos")]
    pub(super) fn sync_mac_app_folder(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.mac_app.clone() else {
            return;
        };
        let folder = self.thread_folder().map(std::path::PathBuf::from);
        panel.update(cx, |panel, cx| panel.set_folder(folder, cx));
    }

    /// Shows the Changes tab, or hides it when it shows, as Cmd-D does in
    /// upstream's diff panel.
    pub(super) fn toggle_changes(&mut self, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::Changes);
        if self.panel().tabs().is_active(&tab) {
            self.close_panel_tab(&tab, cx);
        } else {
            self.open_changes(None, cx);
        }
    }

    /// Shows the Changes tab, at `scope` when one is given.
    pub(super) fn open_changes(&mut self, scope: Option<Scope>, cx: &mut Context<Self>) {
        self.place_changes(self.panel().slot(), cx);
        self.sync_changes(cx);
        if let (Some(scope), Some(panel)) = (scope, self.changes_panel()) {
            panel.update(cx, |panel, cx| panel.show(scope, cx));
        }
        cx.notify();
    }

    /// What the Changes tab of the panel on screen shows, if it is open.
    pub(super) fn changes_panel(&self) -> Option<&Entity<ChangesPanel>> {
        let (panel, _) = self.views()?.changes.as_ref()?;
        Some(panel)
    }

    /// Puts the Changes tab in the panel at `slot`, for [`Self::sync_changes`] to tell
    /// it what it shows.
    pub(super) fn place_changes(&mut self, slot: Slot, cx: &mut Context<Self>) {
        let changes = &mut self.stage.panels.views_mut(slot).changes;
        if changes.is_none() {
            let panel = cx.new(ChangesPanel::new);
            let events = cx.subscribe(&panel, move |this, _, event, cx| {
                this.changes_event(slot, event, cx)
            });
            *changes = Some((panel, events));
        }
        self.open_tab(slot, PanelTab::Tool(ToolTab::Changes), cx);
    }

    /// Tells the Changes tab, if open, which thread shows and its turns.
    pub(super) fn sync_changes(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.changes_panel() else {
            return;
        };
        let turns = self.stage.conversations.main.read(cx).turn_changes();
        let thread = self.state.selected().cloned();
        panel.update(cx, |panel, cx| panel.set_turns(thread, turns, cx));
    }

    /// Does what the Changes tab of the panel at `slot` asks.
    fn changes_event(&mut self, slot: Slot, event: &ChangesEvent, cx: &mut Context<Self>) {
        let folder = self.thread_folder();
        match event {
            ChangesEvent::Load(thread, range) => {
                if let Some(backend) = self.backend() {
                    backend.turn_diff(thread.clone(), *range);
                }
            }
            ChangesEvent::OpenFile(path) => {
                if let Some(folder) = folder {
                    self.read_for_panel(folder, path.clone(), None, cx);
                }
            }
            // The Source Control tab marks the stash that shows.
            ChangesEvent::StashLeft => {
                let views = self.stage.panels.views(slot);
                let changes = views.and_then(|views| views.changes.as_ref());
                // It may show another one by the time this comes.
                if changes.is_none_or(|(panel, _)| panel.read(cx).shown_stash().is_none()) {
                    self.change_stashes(StashChange::ChangesLeft(slot), cx);
                }
            }
            ChangesEvent::CopyPath(path) => {
                let path = match folder {
                    Some(folder) => std::path::Path::new(&folder)
                        .join(path)
                        .to_string_lossy()
                        .into_owned(),
                    None => path.clone(),
                };
                menus::copy_text(&path, cx);
            }
        }
    }

    pub(super) fn render_tool_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.panel().tabs().is_shown() {
            return None;
        }
        let Some(active) = self.panel().tabs().active().cloned() else {
            // No tab open: pick what to open.
            let offers = self.launcher_offers(cx);
            self.stage
                .panels
                .launcher
                .update(cx, |launcher, _| launcher.set_offers(offers));
            return Some(self.stage.panels.launcher.clone().into_any_element());
        };
        let content = match &active {
            PanelTab::File(path) => {
                let menu = self.file_menu(cx);
                let focus = self.stage.panels.file_focus.clone();
                let file = self.views_mut().files.get_mut(path)?;
                let file = file.render(menu, &focus, window, cx);
                div()
                    .key_context(file_panel::CONTEXT)
                    .track_focus(&focus)
                    .size_full()
                    .child(file)
                    .into_any_element()
            }
            // The device draws itself, so its frames redraw it alone.
            PanelTab::Device { .. } => {
                let device = DeviceKey::of_tab(&active)?;
                self.device_panel(&device)?.clone().into_any_element()
            }
            PanelTab::Tool(ToolTab::Device) => {
                let (list, _) = self.views()?.devices.as_ref()?;
                list.clone().into_any_element()
            }
            PanelTab::Tool(ToolTab::Changes) => self.changes_panel()?.clone().into_any_element(),
            PanelTab::Tool(ToolTab::PullRequest) => {
                let (panel, _) = self.views()?.pull_request.as_ref()?;
                panel.clone().into_any_element()
            }
            #[cfg(target_os = "macos")]
            PanelTab::MacApp => {
                self.sync_mac_app_folder(cx);
                self.mac_app.as_ref()?.clone().into_any_element()
            }
            PanelTab::Tool(ToolTab::Docker) => self.docker.clone()?.into_any_element(),
            PanelTab::Preview(_) => self
                .preview(self.panel().slot(), &active)?
                .into_any_element(),
            PanelTab::SideChat(side) => self.render_side_chat(side, cx),
            PanelTab::Subagent(child) => self.render_subagent_tab(child, cx),
            PanelTab::NewSubagent => self.render_new_subagent_tab(cx),
            PanelTab::Tool(ToolTab::Search) => self.search_panel()?.clone().into_any_element(),
            PanelTab::Tool(ToolTab::SourceControl) => self.render_source_control(cx),
            PanelTab::Files(id) => {
                // The tree takes its share of the panel's width, which this tab
                // can have another of than the one that showed before.
                let drawer = !self.covers_thread() && self.drawer_is_open();
                self.arrange_docks(true, drawer, window, cx);
                self.render_files_tab(*id, window, cx)?
            }
            // Files opens as [`PanelTab::Files`].
            PanelTab::Tool(ToolTab::Explorer) => return None,
            PanelTab::Terminal(id) => self.render_panel_terminal(id, cx)?,
            #[cfg(not(target_os = "macos"))]
            PanelTab::MacApp => return None,
        };
        Some(content)
    }

    /// Opening a tool also shows its panel. Keep that visibility across
    /// launches, including when the last tab closes on its own.
    pub(super) fn remember_panel_visibility(&self, cx: &mut App) {
        let mode = prefs::get(cx).panels.tools.mode;
        let shown = self.panel().tabs().is_shown();
        if shown == (mode == PanelMode::Collapsed) {
            let mode = if shown {
                PanelMode::Expanded
            } else {
                PanelMode::Collapsed
            };
            prefs::update_panels(|panels| panels.set_mode(DockSurface::Tools, mode), cx);
        }
    }

    /// Puts the panel away with its tabs, or brings it back. With no tab
    /// open it comes back to pick what to open, with the keys on its list. The
    /// workflows have there what is to be known of the open one.
    pub(super) fn toggle_right_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = &self.workflows {
            return page.update(cx, WorkflowsPage::toggle_inspector);
        }
        if let Some(listing) = &self.listing {
            if !self.panel().tabs().is_empty() {
                self.listing_panel_open = !self.listing_panel_shown();
                if self.listing_panel_open && self.panel().tabs().is_collapsed() {
                    self.change_tabs(self.panel().slot(), TabChange::Toggle, cx);
                } else if !self.listing_panel_open {
                    listing.focus(window, cx);
                }
                cx.notify();
            }
            return;
        }
        let launcher = self.stage.panels.launcher.focus_handle(cx);
        let had_focus = launcher.contains_focused(window, cx);
        let terminal_had_focus = matches!(
            self.focused_terminal(window, cx),
            Some((_, state::Refocus::Panel))
        );
        self.change_tabs(self.panel().slot(), TabChange::Toggle, cx);
        self.remember_panel_visibility(cx);
        // Putting the panel away keeps a live device in view.
        if self.panel().tabs().is_collapsed() {
            self.float_on_put_away(cx);
        }
        if self.panel().tabs().is_shown() && self.panel().tabs().is_empty() {
            self.stage
                .panels
                .launcher
                .update(cx, |launcher, _| launcher.reset());
            window.focus(&launcher, cx);
        } else if had_focus {
            window.focus(&self.stage.chrome.focus_handle, cx);
        } else if terminal_had_focus && self.panel().tabs().is_collapsed() {
            // Keys typed next go to the conversation, not a terminal put away.
            self.focus_after_collapse(window, cx);
        }
        cx.notify();
    }

    /// What the screen on view has, which decides what the launcher opens.
    fn launcher_place(&self) -> Place {
        let thread = self.selected_thread();
        Place {
            thread: thread.is_some(),
            side_chat: thread.is_some_and(|thread| thread.lineage.side_chat == Some(true)),
            folder: self.thread_folder().is_some(),
            git_repo: self.git_status().map(|status| status.is_repo),
            pull_request: self.thread_pull_request().is_some(),
            this_mac: self.on_this_mac(),
            mac_apps: cfg!(target_os = "macos"),
            browser: tern_preview_view::host::SUPPORTED,
        }
    }

    /// What `thread` has, on screen or not, as [`Self::launcher_place`].
    pub(super) fn place_of(&self, thread: &ThreadShell) -> Place {
        let folder = tern_core::menus::thread_folder(thread, &self.shell().projects);
        Place {
            thread: true,
            side_chat: thread.lineage.side_chat == Some(true),
            folder: folder.is_some(),
            git_repo: folder
                .and_then(|folder| self.state.git_status_of(folder))
                .map(|status| status.is_repo),
            pull_request: self.pull_request_of(thread).is_some(),
            ..self.launcher_place()
        }
    }

    /// What the launcher lists here.
    pub(super) fn launcher_offers(&self, cx: &App) -> Vec<Offer> {
        launcher::offers(&self.launcher_place(), &prefs::get(cx).panel_tools)
    }

    /// Shows `surface` in the panel: opens it, or brings its tab forward.
    pub(super) fn open_surface(
        &mut self,
        surface: Surface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stage.panels.add_menu_open = false;
        // The launcher goes away, so its focus comes back to the workspace,
        // unless what opens takes it.
        let launchers = [&self.stage.panels.launcher, &self.stage.panels.add_menu];
        if launchers
            .iter()
            .any(|launcher| launcher.focus_handle(cx).contains_focused(window, cx))
        {
            window.focus(&self.stage.chrome.focus_handle, cx);
        }
        let tool = match surface {
            Surface::Browser => {
                self.open_preview(window, cx);
                return;
            }
            Surface::Tool(tool) => tool,
            Surface::MacApp => {
                #[cfg(target_os = "macos")]
                self.open_mac_app(window, cx);
                return;
            }
            Surface::Terminal => {
                self.open_terminal_in_panel(window, cx);
                return;
            }
            Surface::Subagent => {
                self.open_new_subagent_tab(window, cx);
                return;
            }
        };
        let tab = PanelTab::Tool(tool);
        if self.panel().tabs().contains(&tab) {
            self.change_tabs(self.panel().slot(), TabChange::Activate(tab), cx);
            cx.notify();
            return;
        }
        match tool {
            ToolTab::Changes => self.open_changes(None, cx),
            ToolTab::Search => self.toggle_project_search(window, cx),
            ToolTab::SourceControl => self.open_source_control(cx),
            ToolTab::PullRequest => self.open_pull_request(window, cx),
            ToolTab::Device => self.add_device(window, cx),
            ToolTab::Docker => self.toggle_docker(cx),
            ToolTab::Explorer => self.open_files_tab(window, cx),
        }
        cx.notify();
    }

    /// The panel's tab strip, on the panel on screen.
    pub(super) fn tab_strip(&self, cx: &Context<Self>) -> Strip {
        let tabs = self.panel().tabs();
        let faces = tabs.tabs().iter().map(|tab| {
            let face = self.tab_face(tab, cx);
            (tab.clone(), face)
        });
        let scroll = self.views().map(|views| views.scroll.clone());
        let panels = &self.stage.panels;
        Strip {
            tabs: faces.collect(),
            active: tabs.active().cloned(),
            scroll: scroll.unwrap_or_default(),
            add: AddMenu {
                offers: self.launcher_offers(cx),
                launcher: panels.add_menu.clone(),
                open: panels.add_menu_open,
            },
            asks: tabs::Asks::new(
                self.on_click(|this, tab, _, cx| this.turn_to_tab(tab, cx), cx),
                self.on_click(|this, tab, _, cx| this.close_panel_tab(&tab, cx), cx),
                self.on_click(|this, open, _, cx| this.open_add_menu(open, cx), cx),
            ),
        }
    }

    /// The panel with `content` under its header, which holds its tabs unless the title
    /// bar does.
    pub(super) fn panel_with_header(
        &self,
        content: AnyElement,
        in_title_bar: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let header = (!in_title_bar).then(|| {
            let buttons = match self.listing {
                Some(_) => Empty.into_any_element(),
                None => self.layout_buttons(DockSurface::Tools, cx),
            };
            (self.tab_strip(cx), buttons)
        });
        tabs::with_header(header, &self.stage.panels.focus, content, cx)
    }

    fn turn_to_tab(&mut self, tab: PanelTab, cx: &mut Context<Self>) {
        self.change_tabs(self.panel().slot(), TabChange::Turned(tab), cx);
        self.sync_beside_view(cx);
        cx.notify();
    }

    fn open_add_menu(&mut self, open: bool, cx: &mut Context<Self>) {
        let panels = &mut self.stage.panels;
        panels.add_menu_open = open;
        if open {
            panels.add_menu.update(cx, |menu, _| menu.reset());
        }
        cx.notify();
    }

    fn tab_face(&self, tab: &PanelTab, cx: &App) -> Face {
        let subagent = match tab {
            PanelTab::Subagent(child) => Some(self.subagent_summary(child, cx)),
            _ => None,
        };
        let status = subagent
            .as_ref()
            .and_then(|summary| summary.status)
            .map(Into::into);
        let own_file = |path: &String| self.views()?.files.get(path);
        let label: SharedString = match tab {
            PanelTab::File(path) => {
                own_file(path).map_or_else(|| path.clone().into(), FilePanel::label)
            }
            #[cfg(target_os = "macos")]
            PanelTab::MacApp => self.mac_app.as_ref().map_or_else(
                || tern_devices_view::text::t(cx).mac_app.tab.into(),
                |panel| panel.read(cx).name(cx),
            ),
            #[cfg(not(target_os = "macos"))]
            PanelTab::MacApp => tern_devices_view::text::t(cx).mac_app.tab.into(),
            PanelTab::Terminal(id) => self.terminal_label(id, cx),
            PanelTab::Preview(_) => self.preview(self.panel().slot(), tab).map_or_else(
                || tern_preview_view::text::t(cx).browser.into(),
                |panel| panel.read(cx).title(cx),
            ),
            PanelTab::SideChat(side) => self.side_chat_title(side, cx),
            PanelTab::Subagent(_) => subagent.map(|summary| summary.title).unwrap_or_default(),
            PanelTab::NewSubagent => tern_panel_view::text::t(cx).surface_subagent.into(),
            PanelTab::Tool(ToolTab::Changes) => git_text(cx).changes.into(),
            PanelTab::Tool(ToolTab::PullRequest) => git_text(cx).pull_request.into(),
            PanelTab::Tool(ToolTab::Docker) => tern_docker_view::text::t(cx).docker.into(),
            PanelTab::Tool(ToolTab::Search) => tern_search_view::text::t(cx).search.into(),
            PanelTab::Tool(ToolTab::SourceControl) => git_text(cx).source_control.into(),
            // Named after the file it shows, as upstream's file tab.
            PanelTab::Files(id)
                if let Some(file) = self.files_tab(*id).and_then(|tab| tab.preview.as_ref()) =>
            {
                file.label()
            }
            PanelTab::Files(_) | PanelTab::Tool(ToolTab::Explorer) => {
                tern_explorer_view::text::t(cx).files.into()
            }
            PanelTab::Device { .. } => DeviceKey::of_tab(tab)
                .and_then(|device| self.device_panel(&device))
                .map_or_else(
                    || tern_devices_view::text::t(cx).device.into(),
                    |panel| panel.read(cx).name(),
                ),
            PanelTab::Tool(ToolTab::Device) => tern_devices_view::text::t(cx).devices.menu.into(),
        };
        let pending = match tab {
            PanelTab::File(path) => {
                self.file_pending(own_file(path).and_then(FilePanel::save_target))
            }
            PanelTab::Files(id) => self.file_pending(
                self.files_tab(*id)
                    .and_then(|tab| tab.preview.as_ref())
                    .and_then(FilePanel::save_target),
            ),
            _ => false,
        };
        // A long name is cut short in the tab; the whole path says which.
        let path = match tab {
            PanelTab::File(path) => Some(SharedString::from(path.clone())),
            PanelTab::Files(id) => self
                .files_tab(*id)
                .and_then(|tab| tab.preview.as_ref())
                .map(FilePanel::path),
            _ => None,
        };
        let logo = self
            .tab_driver(tab, cx)
            .map(|driver| tern_providers_view::usage::provider_icon(Some(&driver), 12., cx));
        Face {
            label,
            pending,
            path,
            status,
            logo,
        }
    }
}
