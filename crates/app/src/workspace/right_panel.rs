//! The panel beside the conversation: a tab per tool, such as the device,
//! and per item opened there, such as a file.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::ScrollHandle;
use tern_core::panel::launcher::{self, Offer, Place, Surface};
use tern_core::panel::{PanelTab, ToolTab};
use tern_explorer_view::files_tab;

use crate::prefs::panels::{Dock, PanelMode, Surface as DockSurface};

use super::*;

#[cfg(test)]
struct PanelResize;

/// Where the panel's tab strip is scrolled to, and what it last brought
/// into view.
#[derive(Default, Clone)]
pub(super) struct TabScroll {
    handle: ScrollHandle,
    /// The tab that showed when the strip was last drawn.
    shown: Rc<RefCell<Option<PanelTab>>>,
    /// How wide the strip was, and where in it and how wide that tab was.
    place: Rc<Cell<Option<[Pixels; 3]>>>,
}

impl TabScroll {
    /// Scrolls the strip to the tab that shows when another one comes to
    /// show, as upstream's does. Otherwise it stays where the user scrolled
    /// it.
    fn follow(&self, tabs: &[PanelTab], active: Option<&PanelTab>) {
        if self.shown.borrow().as_ref() == active {
            return;
        }
        self.shown.replace(active.cloned());
        if let Some(index) = tabs.iter().position(|tab| Some(tab) == active) {
            self.handle.scroll_to_item(index);
        }
    }

    /// Goes over the strip, after it, and scrolls to the tab at `active`
    /// again when the strip's width or the tab's place or width changed, such
    /// as by taking a file's name. `view` draws the strip.
    fn watch(&self, active: Option<usize>, view: EntityId) -> impl IntoElement + use<> {
        let scroll = self.clone();
        canvas(
            move |_, window, cx| {
                let strip = scroll.handle.bounds();
                let Some((index, tab)) =
                    active.and_then(|index| Some((index, scroll.handle.bounds_for_item(index)?)))
                else {
                    return;
                };
                let place = Some([strip.size.width, tab.left() - strip.left(), tab.size.width]);
                if scroll.place.replace(place) != place {
                    scroll.handle.scroll_to_item(index);
                    // A view takes no change while it is drawn.
                    window.defer(cx, move |_, cx| cx.notify(view));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

/// What shows under the pointer while the panel's edge is dragged: nothing,
/// as the edge itself moves.
pub(super) struct NoDragImage;

impl Render for NoDragImage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl Workspace {
    /// The file in the tab that shows, if a file shows.
    pub(super) fn active_file(&self) -> Option<&FilePanel> {
        match self.panel.tabs.active()? {
            PanelTab::File(path) => self.panel.files.get(path),
            PanelTab::Files(id) => self.files_tab(*id)?.preview.as_ref(),
            PanelTab::Tool(_)
            | PanelTab::MacApp
            | PanelTab::Preview(_)
            | PanelTab::Terminal(_)
            | PanelTab::SideChat(_) => None,
        }
    }

    fn active_file_mut(&mut self) -> Option<&mut FilePanel> {
        match self.panel.tabs.active()? {
            PanelTab::File(path) => self.panel.files.get_mut(path),
            PanelTab::Files(id) => self
                .panel
                .files_tabs
                .iter_mut()
                .find(|tab| tab.id == *id)?
                .preview
                .as_mut(),
            _ => None,
        }
    }

    /// Switches the SVG or markdown in the tab that shows between how it
    /// looks and its code. Focus in the file stays in it: the editor that
    /// has it may go, and the shortcuts would have nowhere to start from.
    pub(super) fn toggle_file_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.file_focus.contains_focused(window, cx);
        if let Some(file) = self.active_file_mut() {
            if let Some(rendered) = file.toggle_preview() {
                prefs::set_render_markdown(rendered, cx);
            }
            if had_focus {
                window.focus(&self.file_focus, cx);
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

    /// Shows the device tab for the device the thread has open now, or the
    /// list while the user keeps it open, or closes it.
    pub(super) fn show_device_tab(&mut self, cx: &App) {
        let tab = PanelTab::Tool(ToolTab::Device);
        // A device the thread floats or shows in a window of its own is
        // there instead.
        let floated = self
            .device
            .as_ref()
            .is_some_and(|(device, _, _)| self.device_elsewhere(device));
        if (self.device.is_some() && !floated)
            || (self.device.is_none() && self.panel.devices.is_some())
        {
            let shows = self.device.as_ref().map(|(device, _, _)| device.clone());
            // The tab comes forward as another device opens, and else stays
            // as the user left it.
            if self.panel.tabs.contains(&tab) && self.panel.device_shown == shows {
                return;
            }
            self.panel.device_shown = shows;
            self.panel.tabs.open(tab, &prefs::get(cx).panel_tools);
        } else {
            self.panel.tabs.close(&tab);
        }
    }

    /// Closes a tab. A live device the agent opened floats over the
    /// conversation instead, with the setting on, as upstream's does. One
    /// the user opened closes. The last tab of a file with edits not saved
    /// asks first, with auto save off.
    pub(super) fn close_panel_tab(&mut self, tab: &PanelTab, cx: &mut Context<Self>) {
        if let Some(target) = self.unsaved_in_tab(tab, cx) {
            let (tab, owner) = (tab.clone(), self.panels.on_screen().clone());
            self.ask_unsaved(
                vec![target],
                move |this, cx| {
                    // The tab is closed where it was asked about.
                    if *this.panels.on_screen() == owner {
                        this.let_go(&tab, cx);
                    }
                },
                cx,
            );
            return;
        }
        if let (PanelTab::Tool(ToolTab::Device), Some((device, _, _))) = (tab, &self.device)
            && !self.user_opened(device)
            && tern_devices::mini_player::floats_on_close(prefs::get(cx).auto_float, true)
        {
            let source = tern_devices::mini_player::Source::Device(device.clone());
            self.float(source, cx);
            return;
        }
        self.let_go(tab, cx);
    }

    /// Closes a tab and lets go of what it shows. A device closed here
    /// stays closed until the thread opens another.
    pub(super) fn let_go(&mut self, tab: &PanelTab, cx: &mut Context<Self>) {
        match tab {
            // Closing a side chat's tab throws away one that never ran.
            PanelTab::SideChat(side) => {
                self.close_side_chat(side, cx);
                return;
            }
            PanelTab::File(path) => {
                // Its last edits are written as it closes.
                if let Some(file) = self.panel.files.remove(path) {
                    self.flush_file(file.save_target(), cx);
                }
            }
            // Dropping the tab takes its page off the window and frees it.
            PanelTab::Preview(id) => self.drop_preview(*id),
            // Closing the tab ends its shell, as closing a drawer tab does.
            PanelTab::Terminal(id) => self.close_panel_terminal(id, cx),
            PanelTab::Tool(ToolTab::Device) => self.let_go_of_devices(),
            #[cfg(target_os = "macos")]
            PanelTab::MacApp => {
                // One window is mirrored for every thread, so its tab
                // closes in the others too.
                self.close_tab_put_away(tab);
                self.mac_app = None;
                // Agents lose the window with the tab.
                self.share_mac_app(None, cx);
            }
            #[cfg(not(target_os = "macos"))]
            PanelTab::MacApp => {}
            PanelTab::Tool(ToolTab::Changes) => self.panel.changes = None,
            PanelTab::Tool(ToolTab::PullRequest) => self.panel.pull_request = None,
            // The CLI it runs stops once no thread's panel has the tab.
            PanelTab::Tool(ToolTab::Docker) => {}
            PanelTab::Tool(ToolTab::Search) => self.drop_project_search(),
            PanelTab::Files(id) => self.drop_files_tab(*id, cx),
            // Files opens as [`PanelTab::Files`].
            PanelTab::Tool(ToolTab::Explorer) => {}
            // Source Control draws from the workspace's Git state.
            PanelTab::Tool(ToolTab::SourceControl) => {}
            // The board goes below, once its tab is gone, unless it shows
            // elsewhere.
            PanelTab::Tool(ToolTab::WorkBoard) => {}
        }
        self.panel.tabs.close(tab);
        self.let_go_of_unused(cx);
        self.sync_work_board(cx);
        cx.notify();
    }

    /// Shows the Mac app tab, or hides it when it shows.
    #[cfg(target_os = "macos")]
    pub(super) fn toggle_mac_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::MacApp;
        if self.panel.tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
            return;
        }
        self.open_mac_app(window, cx);
    }

    /// Shows the Mac app tab, with what it mirrors kept from before.
    #[cfg(target_os = "macos")]
    pub(super) fn open_mac_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.place_mac_app(cx);
        window.focus(&panel.focus_handle(cx), cx);
        cx.notify();
    }

    /// Puts the Mac app tab in the panel and leaves the keys where they are.
    #[cfg(target_os = "macos")]
    pub(super) fn place_mac_app(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Entity<tern_devices_view::mac_app_panel::MacAppPanel> {
        use tern_devices_view::mac_app_panel::{CloseMacApp, MacAppPanel};
        use tern_devices_view::place::{Float, OpenWindow};
        let panel = match &self.mac_app {
            Some(panel) => panel.clone(),
            None => {
                let panel = cx.new(MacAppPanel::new);
                let source = || tern_devices::mini_player::Source::MacApp;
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
        self.panel
            .tabs
            .open(PanelTab::MacApp, &prefs::get(cx).panel_tools);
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
        if self.panel.tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
        } else {
            self.open_changes(None, cx);
        }
    }

    /// Shows the Changes tab, at `scope` when one is given.
    pub(super) fn open_changes(&mut self, scope: Option<Scope>, cx: &mut Context<Self>) {
        self.place_changes(cx);
        self.sync_changes(cx);
        if let (Some(scope), Some((panel, _))) = (scope, &self.panel.changes) {
            panel.update(cx, |panel, cx| panel.show(scope, cx));
        }
        cx.notify();
    }

    /// Puts the Changes tab in the panel, for [`Self::sync_changes`] to tell
    /// it what it shows.
    pub(super) fn place_changes(&mut self, cx: &mut Context<Self>) {
        if self.panel.changes.is_none() {
            let panel = cx.new(ChangesPanel::new);
            let events = cx.subscribe(&panel, |this, _, event, cx| this.changes_event(event, cx));
            self.panel.changes = Some((panel, events));
        }
        self.panel.tabs.open(
            PanelTab::Tool(ToolTab::Changes),
            &prefs::get(cx).panel_tools,
        );
    }

    /// Tells the Changes tab, if open, which thread shows and its turns.
    pub(super) fn sync_changes(&mut self, cx: &mut Context<Self>) {
        let Some((panel, _)) = &self.panel.changes else {
            return;
        };
        let turns = self.thread_view.read(cx).turn_changes();
        let thread = self.selected.clone();
        panel.update(cx, |panel, cx| panel.set_turns(thread, turns, cx));
    }

    fn changes_event(&mut self, event: &ChangesEvent, cx: &mut Context<Self>) {
        let folder = self.thread_folder();
        match event {
            ChangesEvent::Load(thread, range) => {
                if let Some(backend) = self.backend() {
                    backend.turn_diff(thread.clone(), *range);
                }
            }
            ChangesEvent::OpenFile(path) => {
                if let Some(folder) = folder {
                    self.read_for_panel(folder, path.clone(), None);
                }
            }
            // The Source Control tab marks the stash that shows.
            ChangesEvent::StashLeft => cx.notify(),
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
        if !self.panel.tabs.is_shown() {
            return None;
        }
        let Some(active) = self.panel.tabs.active().cloned() else {
            // No tab open: pick what to open.
            let offers = self.launcher_offers(cx);
            self.panel_launcher
                .update(cx, |launcher, _| launcher.set_offers(offers));
            return Some(self.panel_launcher.clone().into_any_element());
        };
        let content = match &active {
            PanelTab::File(path) => {
                let menu = self.file_menu(cx);
                let file =
                    self.panel
                        .files
                        .get_mut(path)?
                        .render(menu, &self.file_focus, window, cx);
                div()
                    .key_context(file_panel::CONTEXT)
                    .track_focus(&self.file_focus)
                    .size_full()
                    .child(file)
                    .into_any_element()
            }
            // The device draws itself, so its frames redraw it alone.
            PanelTab::Tool(ToolTab::Device) => match &self.device {
                Some((_, panel, _)) => panel.clone().into_any_element(),
                None => self.panel.devices.as_ref()?.0.clone().into_any_element(),
            },
            PanelTab::Tool(ToolTab::Changes) => {
                self.panel.changes.as_ref()?.0.clone().into_any_element()
            }
            PanelTab::Tool(ToolTab::PullRequest) => self
                .panel
                .pull_request
                .as_ref()?
                .0
                .clone()
                .into_any_element(),
            #[cfg(target_os = "macos")]
            PanelTab::MacApp => {
                self.sync_mac_app_folder(cx);
                self.mac_app.as_ref()?.clone().into_any_element()
            }
            PanelTab::Tool(ToolTab::Docker) => self.docker.clone()?.into_any_element(),
            PanelTab::Tool(ToolTab::WorkBoard) => {
                self.work_board.as_ref()?.0.clone().into_any_element()
            }
            PanelTab::Preview(_) => self.preview(&active)?.into_any_element(),
            PanelTab::SideChat(side) => self.render_side_chat(side, cx),
            PanelTab::Tool(ToolTab::Search) => self
                .panel
                .project_search
                .as_ref()?
                .0
                .clone()
                .into_any_element(),
            PanelTab::Tool(ToolTab::SourceControl) => self.render_source_control(cx),
            PanelTab::Files(id) => files_tab::render(self, *id, window, cx)?,
            // Files opens as [`PanelTab::Files`].
            PanelTab::Tool(ToolTab::Explorer) => return None,
            PanelTab::Terminal(id) => self.render_panel_terminal(id, cx)?,
            #[cfg(not(target_os = "macos"))]
            PanelTab::MacApp => return None,
        };
        Some(content)
    }

    pub(super) fn panel_with_header(
        &self,
        content: AnyElement,
        in_title_bar: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        v_flex()
            .size_full()
            .when(!in_title_bar, |this| {
                this.child(
                    h_flex()
                        .flex_none()
                        .h(px(look::TAB_STRIP_HEIGHT))
                        .px_2()
                        .gap_1()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(self.render_panel_tabs(cx))
                        .child(self.render_dock_buttons(DockSurface::Tools, cx)),
                )
            })
            .child(div().flex_1().min_h_0().overflow_hidden().child(content))
            .into_any_element()
    }

    /// Opening a tool also shows its panel. Keep that visibility across
    /// launches, including when the last tab closes on its own.
    pub(super) fn remember_panel_visibility(&self, cx: &mut App) {
        let mode = prefs::get(cx).panels.tools.mode;
        let shown = self.panel.tabs.is_shown();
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
    /// open it comes back to pick what to open, with the keys on its list.
    pub(super) fn toggle_right_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let launcher = self.panel_launcher.focus_handle(cx);
        let had_focus = launcher.contains_focused(window, cx);
        let terminal_had_focus = matches!(
            self.focused_terminal(window, cx),
            Some((_, terminals::Refocus::Panel))
        );
        self.panel.tabs.toggle_collapsed();
        self.remember_panel_visibility(cx);
        // Putting the panel away keeps a live device in view.
        if self.panel.tabs.is_collapsed() {
            self.float_on_put_away(cx);
        }
        if self.panel.tabs.is_shown() && self.panel.tabs.is_empty() {
            self.panel_launcher
                .update(cx, |launcher, _| launcher.reset());
            window.focus(&launcher, cx);
        } else if had_focus {
            window.focus(&self.focus_handle, cx);
        } else if terminal_had_focus && self.panel.tabs.is_collapsed() {
            // Keys typed next go to the conversation, not a terminal put away.
            self.focus_after_collapse(window, cx);
        }
        cx.notify();
    }

    /// What the screen on view has, which decides what the launcher opens.
    fn launcher_place(&self) -> Place {
        Place {
            thread: self.draft.is_none() && self.selected_thread().is_some(),
            folder: self.thread_folder().is_some(),
            git_repo: self.git_status().map(|status| status.is_repo),
            pull_request: self.thread_pull_request().is_some(),
            this_mac: self.on_this_mac(),
            mac_apps: cfg!(target_os = "macos"),
            browser: tern_preview_view::host::SUPPORTED,
            project: self.project_here().is_some(),
        }
    }

    /// What `thread` has, on screen or not, as [`Self::launcher_place`].
    pub(super) fn place_of(&self, thread: &ThreadShell) -> Place {
        let folder = tern_core::menus::thread_folder(thread, &self.shell().projects);
        Place {
            thread: true,
            folder: folder.is_some(),
            git_repo: folder
                .and_then(|folder| self.folder_git_status(folder))
                .map(|status| status.is_repo),
            pull_request: self.pull_request_of(thread).is_some(),
            project: true,
            ..self.launcher_place()
        }
    }

    /// What the launcher lists here.
    fn launcher_offers(&self, cx: &App) -> Vec<Offer> {
        launcher::offers(&self.launcher_place(), &prefs::get(cx).panel_tools)
    }

    /// The panel's tabs, then upstream's "+" with the tools the panel can
    /// add, for the top bar over the panel, as upstream's right panel tab
    /// bar sits in the top bar's row.
    pub(super) fn render_panel_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let active = self.panel.tabs.active().cloned();
        self.panel
            .scroll
            .follow(self.panel.tabs.tabs(), active.as_ref());
        let tabs: Vec<AnyElement> = self
            .panel
            .tabs
            .tabs()
            .iter()
            .enumerate()
            .map(|(index, tab)| self.render_panel_tab(index, tab, Some(tab) == active.as_ref(), cx))
            .collect();
        let shown = self
            .panel
            .tabs
            .tabs()
            .iter()
            .position(|tab| Some(tab) == active.as_ref());
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                h_flex()
                    .id("panel-tabs")
                    .size_full()
                    .gap_1()
                    .overflow_x_scroll()
                    .track_scroll(&self.panel.scroll.handle)
                    .children(tabs)
                    .children(self.render_add_tool(cx)),
            )
            .child(self.panel.scroll.watch(shown, cx.entity_id()))
            .into_any_element()
    }

    /// Upstream's "+" after the panel's tabs: the launcher as a menu, shown
    /// while anything in it can open.
    fn render_add_tool(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let offers = self.launcher_offers(cx);
        if !launcher::any_available(&offers) {
            return None;
        }
        self.add_menu.update(cx, |menu, _| menu.set_offers(offers));
        let (menu, workspace) = (self.add_menu.clone(), cx.weak_entity());
        Some(
            Popover::new("add-panel-surface")
                .anchor(Anchor::TopLeft)
                .p_1()
                .open(self.add_menu_open)
                .track_focus(&self.add_menu.focus_handle(cx))
                .on_open_change(move |open, _, cx| {
                    // The view outlives its menus.
                    let _ = workspace.update(cx, |this, cx| {
                        this.add_menu_open = *open;
                        if *open {
                            this.add_menu.update(cx, |menu, _| menu.reset());
                        }
                        cx.notify();
                    });
                })
                .trigger(
                    Button::new("add-panel-tool")
                        .ghost()
                        .xsmall()
                        .flex_none()
                        .icon(Icon::new(IconName::Plus).size_3p5())
                        .tooltip(t(cx).add_panel_tool),
                )
                .content(move |_, _, _| menu.clone())
                .into_any_element(),
        )
    }

    /// Shows `surface` in the panel: opens it, or brings its tab forward.
    pub(super) fn open_surface(
        &mut self,
        surface: Surface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_menu_open = false;
        // The launcher goes away, so its focus comes back to the workspace,
        // unless what opens takes it.
        let launchers = [&self.panel_launcher, &self.add_menu];
        if launchers
            .iter()
            .any(|launcher| launcher.focus_handle(cx).contains_focused(window, cx))
        {
            window.focus(&self.focus_handle, cx);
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
        };
        let tab = PanelTab::Tool(tool);
        if self.panel.tabs.contains(&tab) {
            self.panel.tabs.activate(&tab);
            cx.notify();
            return;
        }
        match tool {
            ToolTab::Changes => self.open_changes(None, cx),
            ToolTab::Search => self.toggle_project_search(window, cx),
            ToolTab::SourceControl => self.open_source_control(cx),
            ToolTab::PullRequest => self.open_pull_request(window, cx),
            ToolTab::Device => self.open_devices(window, cx),
            ToolTab::Docker => self.toggle_docker(cx),
            ToolTab::Explorer => self.open_files_tab(window, cx),
            ToolTab::WorkBoard => self.open_work_board(window, cx),
        }
        cx.notify();
    }

    fn render_panel_tab(
        &self,
        index: usize,
        tab: &PanelTab,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (icon, label): (Icon, SharedString) = match tab {
            PanelTab::File(path) => (
                IconName::File.into(),
                self.panel
                    .files
                    .get(path)
                    .map_or_else(|| path.clone().into(), FilePanel::label),
            ),
            #[cfg(target_os = "macos")]
            PanelTab::MacApp => (
                Icon::new(tern_ui::look::Lucide::AppWindowMac),
                self.mac_app.as_ref().map_or_else(
                    || tern_devices_view::text::t(cx).mac_app.tab.into(),
                    |panel| panel.read(cx).name(cx),
                ),
            ),
            #[cfg(not(target_os = "macos"))]
            PanelTab::MacApp => (
                Icon::new(tern_ui::look::Lucide::AppWindowMac),
                tern_devices_view::text::t(cx).mac_app.tab.into(),
            ),
            PanelTab::Terminal(id) => (
                Icon::new(tern_ui::look::Lucide::SquareTerminal),
                self.terminal_label(id, cx),
            ),
            PanelTab::Preview(_) => (
                Icon::new(tern_ui::look::Lucide::Globe),
                self.preview(tab).map_or_else(
                    || tern_preview_view::text::t(cx).browser.into(),
                    |panel| panel.read(cx).title(cx),
                ),
            ),
            PanelTab::SideChat(side) => (
                Icon::new(tern_ui::look::Lucide::MessagesSquare),
                self.side_chat_title(side, cx),
            ),
            PanelTab::Tool(ToolTab::Changes) => {
                (IconName::FileText.into(), git_text(cx).changes.into())
            }
            PanelTab::Tool(ToolTab::PullRequest) => (
                Icon::empty().path("icons/git-pull-request.svg"),
                git_text(cx).pull_request.into(),
            ),
            PanelTab::Tool(ToolTab::Docker) => (
                Icon::new(gpui_kit::assets::IconName::Container),
                tern_docker_view::text::t(cx).docker.into(),
            ),
            PanelTab::Tool(ToolTab::Search) => (
                IconName::Search.into(),
                tern_search_view::text::t(cx).search.into(),
            ),
            PanelTab::Tool(ToolTab::SourceControl) => (
                Icon::empty().path("icons/git-branch.svg"),
                git_text(cx).source_control.into(),
            ),
            // Named after the file it shows, as upstream's file tab.
            PanelTab::Files(id)
                if let Some(file) = self.files_tab(*id).and_then(|tab| tab.preview.as_ref()) =>
            {
                (IconName::File.into(), file.label())
            }
            PanelTab::Files(_) | PanelTab::Tool(ToolTab::Explorer) => (
                Icon::new(tern_ui::look::Lucide::Files),
                tern_explorer_view::text::t(cx).files.into(),
            ),
            PanelTab::Tool(ToolTab::WorkBoard) => (
                Icon::new(tern_ui::look::Lucide::ListTodo),
                tern_work_board_view::text::t(cx).title.into(),
            ),
            PanelTab::Tool(ToolTab::Device) => (
                gpui_kit::assets::IconName::Smartphone.into(),
                self.device.as_ref().map_or_else(
                    || tern_devices_view::text::t(cx).devices.menu.into(),
                    |(_, panel, _)| panel.read(cx).name(),
                ),
            ),
        };
        let (closing, shown) = (tab.clone(), tab.clone());
        let close = Button::new(("close-panel-tab", index))
            .ghost()
            .icon(Icon::new(IconName::Close).size_3())
            .tooltip(t(cx).close)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.close_panel_tab(&closing, cx);
            }));
        let pending = match tab {
            PanelTab::File(path) => {
                self.file_pending(self.panel.files.get(path).and_then(FilePanel::save_target))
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
        look::pill_tab_marked(
            ("panel-tab", index),
            icon,
            label,
            active,
            pending,
            close,
            cx,
        )
        .when_some(path, |this, path| {
            this.tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.panel.tabs.activate(&shown);
            cx.notify();
        }))
        .into_any_element()
    }
}

/// An edge to drag to resize what it borders: a few pixels wide, showing
/// the resize cursor, with a thin line while the pointer is on it or it is
/// dragged. A double-click on it goes back to the default width.
pub(super) fn resize_edge(id: &'static str, dragging: bool, cx: &App) -> Stateful<Div> {
    resize_handle(id, dragging, Dock::Right, cx)
}

pub(super) fn resize_row_edge(id: &'static str, dragging: bool, cx: &App) -> Stateful<Div> {
    resize_handle(id, dragging, Dock::Bottom, cx)
}

fn resize_handle(id: &'static str, dragging: bool, dock: Dock, cx: &App) -> Stateful<Div> {
    let side = dock == Dock::Right;
    let line = cx.theme().primary.opacity(0.6);
    div()
        .id(id)
        .group(id)
        .absolute()
        .flex()
        .justify_center()
        .map(|this| {
            if side {
                this.top_0().w(px(6.)).h_full().cursor_col_resize()
            } else {
                this.left_0()
                    .top(px(-3.))
                    .h(px(6.))
                    .w_full()
                    .flex_col()
                    .cursor_row_resize()
            }
        })
        // Keep presses on the overlap from reaching selectable text behind
        // the edge. The drag and double-click listeners still get the press.
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .map(|this| {
                    if side {
                        this.w(px(2.)).h_full()
                    } else {
                        this.h(px(2.)).w_full()
                    }
                })
                .when(dragging, |this| this.bg(line))
                .group_hover(id, |this| this.bg(line)),
        )
}

#[cfg(test)]
mod tests {
    use gpui_kit::base::TextSelection;
    use gpui_kit::component::input::{Editor, EditorState, Position};
    use gpui_kit::component::text::{TextView, TextViewState};
    use gpui_kit::component::{Root, h_flex, v_flex};
    use gpui_kit::{
        AppContext as _, ClickEvent, Context, DragMoveEvent, Entity, InteractiveElement as _,
        IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _,
        Pixels, Render, StatefulInteractiveElement as _, Styled as _, TestAppContext,
        VisualTestContext, Window, div, point, px,
    };
    use tern_terminal_view::drawer::{self, TerminalResize};

    use super::{NoDragImage, PanelResize, PanelTab, TabScroll, files, resize_edge, sidebar};

    /// A strip 200px wide of tabs `tab_width` wide.
    struct Strip {
        tabs: Vec<PanelTab>,
        tab_width: Pixels,
        active: usize,
        scroll: TabScroll,
    }

    impl Render for Strip {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.scroll.follow(&self.tabs, self.tabs.get(self.active));
            div()
                .relative()
                .w(px(200.))
                .h(px(20.))
                .child(
                    h_flex()
                        .id("strip")
                        .size_full()
                        .overflow_x_scroll()
                        .track_scroll(&self.scroll.handle)
                        .children(
                            self.tabs
                                .iter()
                                .map(|_| div().flex_none().w(self.tab_width).h(px(20.))),
                        ),
                )
                .child(self.scroll.watch(Some(self.active), cx.entity_id()))
        }
    }

    #[gpui_kit::test]
    fn the_strip_scrolls_to_a_tab_only_as_it_comes_to_show(cx: &mut TestAppContext) {
        let (strip, cx) = cx.add_window_view(|_, _| Strip {
            tabs: (0..2).map(PanelTab::Preview).collect(),
            tab_width: px(80.),
            active: 0,
            scroll: TabScroll::default(),
        });
        let offset = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            strip.read_with(cx, |strip, _| strip.scroll.handle.offset().x)
        };
        assert_eq!(offset(cx), px(0.));
        // Two tabs open at the end and the last one shows.
        strip.update(cx, |strip, cx| {
            strip.tabs.extend((2..4).map(PanelTab::Preview));
            strip.active = 3;
            cx.notify();
        });
        assert_eq!(offset(cx), px(-120.));
        strip.update(cx, |_, cx| cx.notify());
        assert_eq!(offset(cx), px(-120.));
        // The user scrolls back, and a redraw leaves the strip there.
        strip.update(cx, |strip, cx| {
            strip.scroll.handle.set_offset(point(px(0.), px(0.)));
            cx.notify();
        });
        assert_eq!(offset(cx), px(0.));
        // A tab half out of view comes in whole.
        strip.update(cx, |strip, cx| {
            strip.active = 2;
            cx.notify();
        });
        assert_eq!(offset(cx), px(-40.));
        // It stays whole as the tabs take longer names.
        strip.update(cx, |strip, cx| {
            strip.tab_width = px(100.);
            cx.notify();
        });
        assert_eq!(offset(cx), px(-100.));
    }

    struct ResizeHarness {
        editor: Entity<EditorState>,
        sidebar_width: Pixels,
        sidebar_dragging: bool,
        sidebar_drops: usize,
        sidebar_resets: usize,
        conversation: Entity<TextViewState>,
        terminal_height: Pixels,
        terminal_dragging: bool,
        terminal_drops: usize,
        panel_width: Pixels,
        panel_dragging: bool,
        panel_drops: usize,
        panel_resets: usize,
        tree_width: Pixels,
        tree_dragging: bool,
        tree_drops: usize,
        tree_resets: usize,
    }

    impl ResizeHarness {
        fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
            let editor = cx.new(|cx| {
                EditorState::new(window, cx).default_value(
                    "fn first_line_of_code() { let alpha = 1; }\n\
                     fn second_line_of_code() { let beta = 2; }\n\
                     fn third_line_of_code() { let gamma = 3; }\n",
                )
            });
            let conversation = cx.new(|cx| {
                TextViewState::markdown("Conversation text beside the sidebar and panel.", cx)
            });
            Self {
                editor,
                sidebar_width: px(160.),
                sidebar_dragging: false,
                sidebar_drops: 0,
                sidebar_resets: 0,
                conversation,
                terminal_height: px(120.),
                terminal_dragging: false,
                terminal_drops: 0,
                panel_width: px(400.),
                panel_dragging: false,
                panel_drops: 0,
                panel_resets: 0,
                tree_width: px(140.),
                tree_dragging: false,
                tree_drops: 0,
                tree_resets: 0,
            }
        }
    }

    impl Render for ResizeHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let sidebar_pane = div().w(self.sidebar_width).flex_none().h_full();
            let main_pane = v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(TextView::new(&self.conversation).selectable(true)),
                )
                .child(
                    v_flex()
                        .relative()
                        .flex_none()
                        .h(self.terminal_height)
                        .child(div().size_full())
                        .child(
                            drawer::resize_edge(self.terminal_dragging, cx)
                                .on_drag(TerminalResize, |_, _, _, cx| cx.new(|_| NoDragImage)),
                        ),
                );
            let tree_pane = div()
                .relative()
                .flex_none()
                .w(self.tree_width)
                .h_full()
                .child(div().size_full())
                .child(
                    resize_edge("files-pane-edge", self.tree_dragging, cx)
                        .left(px(-3.))
                        .on_drag(files::FilesPaneResize, |_, _, _, cx| {
                            cx.new(|_| NoDragImage)
                        })
                        .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                            if event.click_count() == 2 {
                                this.tree_width = px(140.);
                                this.tree_resets += 1;
                                cx.notify();
                            }
                        })),
                );
            let panel = v_flex()
                .relative()
                .w(self.panel_width)
                .flex_none()
                .h_full()
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div().flex_1().min_w_0().h_full().child(
                                Editor::new(&self.editor)
                                    .readonly(true)
                                    .bordered(false)
                                    .h_full(),
                            ),
                        )
                        .child(tree_pane),
                )
                .child(
                    resize_edge("panel-edge", self.panel_dragging, cx)
                        .left(px(-3.))
                        .on_drag(PanelResize, |_, _, _, cx| cx.new(|_| NoDragImage))
                        .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                            if event.click_count() == 2 {
                                this.panel_width = px(400.);
                                this.panel_resets += 1;
                                cx.notify();
                            }
                        })),
                );
            let sidebar_edge = resize_edge("sidebar-edge", self.sidebar_dragging, cx)
                .left(self.sidebar_width - px(3.))
                .on_drag(sidebar::SidebarResize, |_, _, _, cx| {
                    cx.new(|_| NoDragImage)
                })
                .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                    if event.click_count() == 2 {
                        this.sidebar_width = px(160.);
                        this.sidebar_resets += 1;
                        cx.notify();
                    }
                }));
            h_flex()
                .relative()
                .size_full()
                .child(sidebar_pane)
                .child(main_pane)
                .child(panel)
                .child(sidebar_edge)
                .on_drag_move(cx.listener(
                    |this, event: &DragMoveEvent<sidebar::SidebarResize>, _, cx| {
                        this.sidebar_dragging = true;
                        this.sidebar_width = event.event.position.x.clamp(px(100.), px(260.));
                        cx.notify();
                    },
                ))
                .on_drop(cx.listener(|this, _: &sidebar::SidebarResize, _, cx| {
                    this.sidebar_dragging = false;
                    this.sidebar_drops += 1;
                    cx.notify();
                }))
                .on_drag_move(cx.listener(
                    |this, event: &DragMoveEvent<TerminalResize>, window, cx| {
                        this.terminal_dragging = true;
                        let bottom = window.bounds().size.height;
                        this.terminal_height =
                            (bottom - event.event.position.y).clamp(px(60.), px(300.));
                        cx.notify();
                    },
                ))
                .on_drop(cx.listener(|this, _: &TerminalResize, _, cx| {
                    this.terminal_dragging = false;
                    this.terminal_drops += 1;
                    cx.notify();
                }))
                .on_drag_move(cx.listener(
                    |this, event: &DragMoveEvent<PanelResize>, window, cx| {
                        this.panel_dragging = true;
                        let right = window.bounds().size.width;
                        this.panel_width =
                            (right - event.event.position.x).clamp(px(200.), px(550.));
                        cx.notify();
                    },
                ))
                .on_drop(cx.listener(|this, _: &PanelResize, _, cx| {
                    this.panel_dragging = false;
                    this.panel_drops += 1;
                    cx.notify();
                }))
                .on_drag_move(cx.listener(
                    |this, event: &DragMoveEvent<files::FilesPaneResize>, window, cx| {
                        this.tree_dragging = true;
                        let right = window.bounds().size.width;
                        this.tree_width = (right - event.event.position.x).clamp(px(80.), px(260.));
                        cx.notify();
                    },
                ))
                .on_drop(cx.listener(|this, _: &files::FilesPaneResize, _, cx| {
                    this.tree_dragging = false;
                    this.tree_drops += 1;
                    cx.notify();
                }))
        }
    }

    fn setup(
        cx: &mut TestAppContext,
    ) -> (
        Entity<ResizeHarness>,
        Entity<EditorState>,
        &mut VisualTestContext,
    ) {
        cx.update(gpui_kit::component::init);
        let mut harness = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| ResizeHarness::new(window, cx));
            harness = Some(view.clone());
            Root::new(view, window, cx)
        });
        let harness = harness.unwrap();
        let editor = harness.read_with(cx, |view, _| view.editor.clone());
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        (harness, editor, cx)
    }

    fn double_click(cx: &mut VisualTestContext, position: gpui_kit::Point<Pixels>) {
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count,
            });
        }
    }

    #[gpui_kit::test]
    fn dragging_resize_edges_does_not_select_text_in_focused_editor(cx: &mut TestAppContext) {
        let (harness, editor, cx) = setup(cx);

        // Focus the editor with a blinking caret and no selection.
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(1, 5), window, cx);
                state.focus(window, cx);
            });
            let _ = window.draw(cx);
        });
        let initial_range = cx.read(|cx| editor.read(cx).selected_range());
        assert!(initial_range.is_empty());

        let (window_size, editor_bounds) =
            cx.update(|window, cx| (window.bounds().size, editor.read(cx).input_bounds()));
        let y = editor_bounds.top() + px(24.);

        // Drag panel-edge starting 1px inside the editor's left overlap (panel left + 1px).
        let panel_left = window_size.width - px(400.);
        let start = point(panel_left + px(1.), y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            point(panel_left + px(40.), y),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(panel_left + px(80.), y),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(panel_left + px(80.), y),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        assert_eq!(
            cx.read(|cx| editor.read(cx).selected_range()),
            initial_range,
            "panel resize drag must not change editor selection or cursor"
        );
        harness.read_with(cx, |view, _| {
            assert!(!view.panel_dragging);
            assert_eq!(view.panel_drops, 1);
            assert!(view.panel_width < px(400.));
        });

        // Double-click panel-edge on the overlap to reset width without selecting a word.
        let panel_width = harness.read_with(cx, |view, _| view.panel_width);
        let reset_pos = point(window_size.width - panel_width + px(1.), y);
        double_click(cx, reset_pos);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            cx.read(|cx| editor.read(cx).selected_range()),
            initial_range,
            "double-clicking panel-edge must not select text in editor"
        );
        harness.read_with(cx, |view, _| {
            assert_eq!(view.panel_resets, 1);
            assert_eq!(view.panel_width, px(400.));
        });

        // Drag files-pane-edge starting 1px inside the editor's right overlap (tree left - 1px).
        let tree_left = window_size.width - px(140.);
        let start = point(tree_left - px(1.), y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            point(tree_left - px(40.), y),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(tree_left - px(80.), y),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(tree_left - px(80.), y),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        assert_eq!(
            cx.read(|cx| editor.read(cx).selected_range()),
            initial_range,
            "files pane resize drag must not change editor selection or cursor"
        );
        harness.read_with(cx, |view, _| {
            assert!(!view.tree_dragging);
            assert_eq!(view.tree_drops, 1);
            assert!(view.tree_width > px(140.));
        });

        // Double-click files-pane-edge on the overlap to reset width without selecting a word.
        let tree_width = harness.read_with(cx, |view, _| view.tree_width);
        double_click(cx, point(window_size.width - tree_width - px(1.), y));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            cx.read(|cx| editor.read(cx).selected_range()),
            initial_range,
            "double-clicking files-pane-edge must not select text in editor"
        );
        harness.read_with(cx, |view, _| {
            assert_eq!(view.tree_resets, 1);
            assert_eq!(view.tree_width, px(140.));
        });

        // Drag sidebar-edge starting 1px inside the conversation overlap (sidebar right + 1px).
        let sidebar_start = point(px(161.), px(12.));
        cx.simulate_mouse_down(sidebar_start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            point(px(190.), px(12.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(210.), px(12.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(px(210.), px(12.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            assert!(
                !TextSelection::has_selection(window, cx),
                "sidebar resize drag must not start window text selection"
            );
        });
        assert_eq!(
            cx.read(|cx| editor.read(cx).selected_range()),
            initial_range,
            "sidebar resize drag must not change editor selection"
        );
        harness.read_with(cx, |view, _| {
            assert!(!view.sidebar_dragging);
            assert_eq!(view.sidebar_drops, 1);
            assert!(view.sidebar_width > px(160.));
        });

        // Double-click sidebar-edge on the conversation overlap to reset without selecting text.
        let sidebar_width = harness.read_with(cx, |view, _| view.sidebar_width);
        double_click(cx, point(sidebar_width + px(1.), px(12.)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            assert!(
                !TextSelection::has_selection(window, cx),
                "double-clicking sidebar-edge must not start window text selection"
            );
        });
        harness.read_with(cx, |view, _| {
            assert_eq!(view.sidebar_resets, 1);
            assert_eq!(view.sidebar_width, px(160.));
        });

        // Drag terminal-edge starting 1px above the drawer border.
        let terminal_top = window_size.height - px(120.);
        let term_start = point(px(260.), terminal_top - px(1.));
        cx.simulate_mouse_down(term_start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            point(px(260.), terminal_top - px(25.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(260.), terminal_top - px(50.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(px(260.), terminal_top - px(50.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            assert!(
                !TextSelection::has_selection(window, cx),
                "terminal resize drag must not start window text selection"
            );
        });
        assert_eq!(
            cx.read(|cx| editor.read(cx).selected_range()),
            initial_range,
            "terminal resize drag must not change editor selection"
        );
        harness.read_with(cx, |view, _| {
            assert!(!view.terminal_dragging);
            assert_eq!(view.terminal_drops, 1);
            assert!(view.terminal_height > px(120.));
        });

        // Normal click-drag inside the editor must still select text.
        let inner_start = point(editor_bounds.left() + px(60.), y);
        let inner_end = point(editor_bounds.left() + px(150.), y);
        cx.simulate_mouse_down(inner_start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(inner_end, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(inner_end, MouseButton::Left, Modifiers::default());

        let selected = cx.read(|cx| editor.read(cx).selected_range());
        assert!(
            !selected.is_empty(),
            "normal click-drag inside the editor must still select text"
        );
    }
}
