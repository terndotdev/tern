//! The panel's browser tabs, as upstream's preview tabs: as many as the
//! user opens from the launcher, each a page over the platform's web view
//! (`tern-preview-view`).
//!
//! Each frame the workspace tells every tab whether it shows: its tab is the
//! panel's and the panel is on screen. On macOS the window draws tern's
//! menus and dialogs over the page. A web view that sits over the window
//! instead ([`tern_preview_view::host::COMPOSITED`] off) would cover them,
//! so there a tab also counts as hidden while one is open.

use tern_core::panel::{PanelTab, owners::Owner};
use tern_preview::address::{AddressError, Target};
use tern_preview::discovery::PreviewEvent;
use tern_preview_view::panel::{PreviewPanel, PreviewPanelEvent, Surroundings};

use super::*;

/// The key contexts of what opens over the window: menus, popovers,
/// dialogs, sheets, dropdowns and the pickers. While one has the focus a
/// page the window cannot draw over hides, or it would cover it.
const OVER_THE_WINDOW: [&str; 7] = [
    "PopupMenu",
    "Popover",
    "Dialog",
    "Sheet",
    "Select",
    "Combobox",
    tern_search_view::palette::FILE_PICKER_CONTEXT,
];

impl Workspace {
    /// Opens a new browser tab and shows it, as upstream's "Browser" in the
    /// launcher does. Returns its tab.
    pub(super) fn open_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) -> PanelTab {
        let id = self.add_preview(window, cx);
        let tab = PanelTab::Preview(id);
        self.panel
            .tabs
            .open(tab.clone(), &prefs::get(cx).panel_tools);
        self.sync_previews(true, window, cx);
        // The address bar takes the keys, as a new browser tab's does.
        if let Some(panel) = self.preview(&tab) {
            panel.update(cx, |panel, cx| panel.focus_address_bar(window, cx));
        }
        cx.notify();
        tab
    }

    /// Makes a browser tab in the panel on screen, for the caller to show.
    pub(super) fn add_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) -> u64 {
        self.next_preview += 1;
        let id = self.next_preview;
        let panel = cx.new(|cx| PreviewPanel::new(window, cx));
        let events = cx.subscribe(&panel, |_, _, event: &PreviewPanelEvent, cx| match event {
            // The tab's name in the strip follows the page.
            PreviewPanelEvent::Renamed => cx.notify(),
        });
        self.panel.previews.push((id, panel, events));
        id
    }

    /// Opens `target`, such as an HTML file from the Files tab, in a new
    /// browser tab.
    pub(super) fn open_in_preview(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !tern_preview_view::host::SUPPORTED {
            return;
        }
        let tab = self.open_preview(window, cx);
        if let Some(panel) = self.preview(&tab) {
            panel.update(cx, |panel, cx| panel.open(target, window, cx));
        }
    }

    /// Opens `target` in a new browser tab of `owner`'s panel. Once the user
    /// has left it, the tab waits there and the keys stay where they are.
    pub(super) fn open_in_preview_of(
        &mut self,
        owner: Owner,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if *self.panels.on_screen() == owner {
            return self.open_in_preview(target, window, cx);
        }
        self.on_panel_of(owner, cx, |this, cx| {
            let tab = PanelTab::Preview(this.add_preview(window, cx));
            this.panel
                .tabs
                .open(tab.clone(), &prefs::get(cx).panel_tools);
            if let Some(panel) = this.preview(&tab) {
                panel.update(cx, |panel, cx| panel.open(target, window, cx));
            }
        });
        cx.notify();
    }

    /// What a browser tab opens for the file at `path` on this Mac, as the
    /// address bar opens it: its page may read the thread's `folder` when the
    /// file is inside it, else its own folder.
    pub(super) fn page_target(
        &self,
        path: &str,
        folder: Option<&str>,
    ) -> Result<Target, AddressError> {
        let place = tern_preview::address::Place {
            folder: folder.map(std::path::Path::new),
            this_mac: self.on_this_mac(),
        };
        tern_preview::address::open_file(std::path::Path::new(path), place)
    }

    /// Opens the file at `path` in a new browser tab, reading what
    /// [`Self::page_target`] lets it. Why it cannot open shows as the
    /// window's error.
    pub(super) fn open_file_in_browser_tab(
        &mut self,
        path: &str,
        folder: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.page_target(path, folder) {
            Ok(target) => self.open_in_preview(target, window, cx),
            Err(error) => {
                self.error = tern_preview_view::text::t(cx)
                    .address_error(&error)
                    .map(Into::into);
                cx.notify();
            }
        }
    }

    /// The browser tab `tab` names, if it is one that is open.
    pub(super) fn preview(&self, tab: &PanelTab) -> Option<Entity<PreviewPanel>> {
        let PanelTab::Preview(id) = tab else {
            return None;
        };
        self.panel
            .previews
            .iter()
            .find(|(open, _, _)| open == id)
            .map(|(_, panel, _)| panel.clone())
    }

    /// Closes a browser tab, which takes its page off the window and frees
    /// it.
    pub(super) fn drop_preview(&mut self, id: u64) {
        self.panel.previews.retain(|(open, _, _)| *open != id);
    }

    /// Tells each browser tab where it is and whether it shows, with nothing
    /// over it that its page would cover. `on_screen` says the panel is laid
    /// out this frame.
    pub(super) fn sync_previews(
        &mut self,
        on_screen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel.previews.is_empty() {
            return;
        }
        let covered = !tern_preview_view::host::COMPOSITED
            && (self.add_menu_open
                || self.thread_panel_flags(cx).popover_open()
                || window.has_active_dialog(cx)
                || window.has_active_sheet(cx)
                || window
                    .context_stack()
                    .iter()
                    .any(|context| OVER_THE_WINDOW.iter().any(|over| context.contains(over))));
        let active = self.panel.tabs.active().cloned();
        let surroundings = self.preview_surroundings();
        let backend = self.backend().cloned();
        for (id, panel, _) in &self.panel.previews {
            let shown = on_screen && !covered && active == Some(PanelTab::Preview(*id));
            let (surroundings, backend) = (surroundings.clone(), backend.clone());
            panel.update(cx, |panel, cx| {
                panel.set_surroundings(surroundings, backend, cx);
                panel.set_shown(shown, cx);
            });
        }
    }

    /// Where the browser tabs are: the server, whether it runs on this Mac,
    /// and the thread on screen with its folder.
    pub(super) fn preview_surroundings(&self) -> Surroundings {
        let this_mac = self.on_this_mac();
        let server = self.servers.active_key().map(|key| key.origin().to_owned());
        let server_host = server
            .as_deref()
            .filter(|_| !this_mac)
            .and_then(|origin| url::Url::parse(origin).ok())
            .and_then(|origin| origin.host_str().map(str::to_owned));
        Surroundings {
            server,
            server_host,
            this_mac,
            folder: self.thread_folder().map(std::path::PathBuf::from),
            thread: self.selected.clone(),
        }
    }

    /// Hands a browser feature's event from `from`'s backend to the tabs.
    pub(super) fn receive_preview(
        &mut self,
        from: &ServerKey,
        event: PreviewEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            PreviewEvent::Servers(servers) => {
                for (_, panel, _) in &self.panel.previews {
                    let servers = servers.clone();
                    panel.update(cx, |panel, cx| {
                        panel.set_servers(from.origin(), servers, cx)
                    });
                }
            }
        }
    }
}
