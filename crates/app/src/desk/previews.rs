//! The panel's browser tabs, as upstream's preview tabs: as many as the
//! user opens from the launcher, each a page over the platform's web view
//! (`tern-preview-view`).
//!
//! Each frame the workspace tells every tab whether it shows: its tab is the
//! panel's and the panel is on screen. On macOS the window draws tern's
//! menus and dialogs over the page. A web view that sits over the window
//! instead ([`tern_preview_view::host::COMPOSITED`] off) would cover them,
//! so there a tab also counts as hidden while one is open.

use tern_core::Unique;
use tern_core::panel::{PanelTab, owners::Owner};
use tern_preview::address::{AddressError, Target};
use tern_preview::discovery::PreviewEvent;
use tern_preview::profiles::Profile;
use tern_preview::reopen::Reopen;
use tern_preview_view::panel::{PreviewPanel, PreviewPanelEvent, Surroundings};
use tern_preview_view::settings::chosen;

use super::*;
use crate::state::{BrowserChange, OpenedBrowser, PanelChange, Reply, Slot, TabChange};

#[cfg(test)]
mod tests;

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
    /// launcher does.
    pub(super) fn open_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opened = self.open_new_browser(self.panel().slot(), window, cx);
        self.place_previews(true, window, cx);
        // The address bar takes the keys, as a new browser tab's does.
        if let Some(panel) = opened {
            panel.update(cx, |panel, cx| panel.focus_address_bar(window, cx));
        }
    }

    /// Opens a new browser tab in front in the panel at `slot`.
    fn open_new_browser(
        &mut self,
        slot: Slot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PreviewPanel>> {
        let open = BrowserChange::Open {
            profile: chosen(cx),
            picked: false,
            in_front: true,
        };
        self.open_browser(slot, open, window, cx)
    }

    /// Opens a browser tab in the panel at `slot`, or brings back the one that
    /// `open` says, and gives what draws it. `None` once that panel is gone.
    pub(super) fn open_browser(
        &mut self,
        slot: Slot,
        open: BrowserChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PreviewPanel>> {
        let open = PanelChange::In(slot, TabChange::Browser(open));
        let opened = self.take_for_reply(Input::Panel(open), cx);
        let Some(Reply::Browser(OpenedBrowser { tab, new_in })) = opened else {
            return None;
        };
        if let Some(profile) = new_in {
            let panel = cx.new(|cx| PreviewPanel::in_profile(profile, window, cx));
            self.hold_browser(slot, tab, panel, window, cx);
        }
        self.preview(slot, &PanelTab::Preview(tab))
    }

    /// Has `panel` draw the new browser tab `tab` of the panel at `slot`, for as long as
    /// the state has that.
    pub(super) fn hold_browser(
        &mut self,
        slot: Slot,
        tab: Unique,
        panel: Entity<PreviewPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let events = cx.subscribe_in(&panel, window, Self::preview_event);
        let previews = &mut self.stage.panels.views_mut(slot).previews;
        previews.push((tab, panel, events));
    }

    fn preview_event(
        &mut self,
        panel: &Entity<PreviewPanel>,
        event: &PreviewPanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // The tab's name in the strip follows the page.
            PreviewPanelEvent::Renamed => cx.notify(),
            PreviewPanelEvent::Popups => {
                self.note_browser_windows(cx);
                cx.notify();
            }
            PreviewPanelEvent::NewTab { target, background } => {
                self.open_beside(panel, Some(target.clone()), *background, None, window, cx);
            }
            PreviewPanelEvent::InProfile { target, profile } => {
                self.open_beside(panel, target.clone(), false, Some(*profile), window, cx);
            }
            // Only the page of a window closes itself.
            PreviewPanelEvent::Closed => {}
        }
    }

    /// Opens `target`, which the page of the browser tab `opener` asked for, in
    /// a new tab of the same thread's panel. It comes to the front when the page
    /// is in front of the user and `background` does not say otherwise.
    fn open_beside(
        &mut self,
        opener: &Entity<PreviewPanel>,
        target: Option<Target>,
        background: bool,
        picked: Option<Profile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let profile = picked.unwrap_or_else(|| opener.read(cx).profile());
        let found = self.state.panels().find_map(|(owner, panel)| {
            let views = self.stage.panels.views(panel.slot())?;
            let (id, ..) = views.previews.iter().find(|(_, tab, _)| tab == opener)?;
            Some((owner.clone(), PanelTab::Preview(*id)))
        });
        // The tab may have closed since.
        let Some((owner, opener)) = found else {
            return;
        };
        let in_sight = *self.state.panel_owner() == owner && self.panel().tabs().is_active(&opener);
        self.on_panel_of(owner, cx, |this, slot, cx| {
            let in_front = in_sight && !background;
            let open = BrowserChange::Open {
                profile,
                picked: picked.is_some(),
                in_front,
            };
            let opened = this.open_browser(slot, open, window, cx);
            if in_front {
                this.place_previews(true, window, cx);
            }
            if let Some(panel) = opened {
                panel.update(cx, |panel, cx| match target {
                    Some(target) if in_front => panel.show(target, Reopen::Load, window, cx),
                    Some(target) => panel.open(target, window, cx),
                    None if in_front => panel.focus_address_bar(window, cx),
                    None => {}
                });
            }
        });
        cx.notify();
    }

    /// Shows `target`, such as a link from the conversation or an HTML file
    /// from the Files tab, in the browser tab that has it, or in a new one.
    pub(super) fn open_in_preview(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !tern_preview_view::host::SUPPORTED {
            return;
        }
        let slot = self.panel().slot();
        let open = self.preview_with(slot, |panel| panel.reopens(&target), cx);
        let (panel, how) = match open {
            Some((tab, how)) => {
                self.open_tab(slot, tab.clone(), cx);
                (self.preview(slot, &tab), how)
            }
            None => (self.open_new_browser(slot, window, cx), Reopen::Load),
        };
        self.place_previews(true, window, cx);
        if let Some(panel) = panel {
            panel.update(cx, |panel, cx| panel.show(target, how, window, cx));
        }
    }

    /// Shows the page of the file at `path` on the server's computer, which
    /// the server serves at `url`, in the browser tab of `owner`'s panel that
    /// has that file, or in a new one. Once the user has left that panel, the
    /// tab waits there and the keys stay where they are.
    pub(super) fn open_served_in_preview(
        &mut self,
        owner: Owner,
        path: &str,
        url: String,
        source: (Backend, tern_protocol::attachments::CreateAssetUrlInput),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on_screen = *self.state.panel_owner() == owner;
        self.on_panel_of(owner, cx, |this, slot, cx| {
            let open = this.preview_with(slot, |panel| panel.reopens_served(path), cx);
            let panel = match open {
                Some((tab, _)) => {
                    this.open_tab(slot, tab.clone(), cx);
                    this.preview(slot, &tab)
                }
                None => this.open_new_browser(slot, window, cx),
            };
            if on_screen {
                this.place_previews(true, window, cx);
            }
            let Some(panel) = panel else {
                return;
            };
            panel.update(cx, |panel, cx| {
                panel.set_served(path, &url, Some(source));
                let page = Target::Web(url);
                if on_screen {
                    panel.show(page, Reopen::Load, window, cx);
                } else {
                    panel.open(page, window, cx);
                }
            });
        });
        cx.notify();
    }

    /// The browser tab of the panel at `slot` that has a page, as `reopens`
    /// says, and how it shows it again. Of several, one that shows the page as
    /// it is comes before one that has to load, and the tab in front before
    /// the others.
    fn preview_with(
        &self,
        slot: Slot,
        reopens: impl Fn(&PreviewPanel) -> Option<Reopen>,
        cx: &App,
    ) -> Option<(PanelTab, Reopen)> {
        let shows = |tab: &PanelTab| {
            let panel = self.state.panel_at(slot);
            panel.is_some_and(|panel| panel.tabs().is_active(tab))
        };
        let views = self.stage.panels.views(slot)?;
        views
            .previews
            .iter()
            .filter_map(|(id, panel, _)| {
                if panel.read(cx).profile() != chosen(cx) {
                    return None;
                }
                let how = reopens(panel.read(cx))?;
                Some((PanelTab::Preview(*id), how))
            })
            .min_by_key(|(tab, how)| (*how == Reopen::Load, !shows(tab)))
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

    /// Opens the file at `path` in a browser tab, reading what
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
            Err(error) => match tern_preview_view::text::t(cx).address_error(&error) {
                Some(reason) => self.fail(reason, cx),
                None => self.forget_failure(cx),
            },
        }
    }

    /// The browser tab `tab` names, if it is one that is open in the panel at `slot`.
    pub(super) fn preview(&self, slot: Slot, tab: &PanelTab) -> Option<Entity<PreviewPanel>> {
        let PanelTab::Preview(id) = tab else {
            return None;
        };
        let views = self.stage.panels.views(slot)?;
        views
            .previews
            .iter()
            .find(|(open, _, _)| open == id)
            .map(|(_, panel, _)| panel.clone())
    }

    /// Tells the state which windows the pages of the browser tabs have open, where that is
    /// another than it knows. A tab says that they changed only once the update is over in
    /// which they did, so whoever needs them as they are now calls this first.
    pub(super) fn note_browser_windows(&mut self, cx: &mut Context<Self>) {
        let mut changed = Vec::new();
        for (_, panel) in self.state.panels() {
            let previews = self.stage.panels.views(panel.slot());
            for (tab, preview, _) in previews.iter().flat_map(|views| &views.previews) {
                let windows: Vec<u64> = preview.read(cx).popups().map(|(id, _)| id).collect();
                let pages = panel.browser_pages().filter(|page| page.tab == *tab);
                if !pages
                    .filter_map(|page| page.window)
                    .eq(windows.iter().copied())
                {
                    let tab = *tab;
                    changed.push((panel.slot(), BrowserChange::Windows { tab, windows }));
                }
            }
        }
        for (slot, change) in changed {
            self.change_tabs(slot, TabChange::Browser(change), cx);
        }
    }

    /// Tells each browser tab where it is and whether it shows, with nothing
    /// over it that its page would cover. `on_screen` says the panel is laid
    /// out this frame.
    pub(super) fn place_previews(
        &mut self,
        on_screen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.views().is_none_or(|views| views.previews.is_empty()) {
            return;
        }
        let covered = !tern_preview_view::host::COMPOSITED
            && (self.stage.panels.add_menu_open
                || self.stage.chrome.app_menu.is_some()
                || self.thread_panel_flags(cx).popover_open()
                || window.has_active_dialog(cx)
                || window.has_active_sheet(cx)
                || window
                    .context_stack()
                    .iter()
                    .any(|context| OVER_THE_WINDOW.iter().any(|over| context.contains(over))));
        let active = self.panel().tabs().active().cloned();
        let surroundings = self.preview_surroundings();
        let backend = self.backend().cloned();
        for (id, panel, _) in self.views().iter().flat_map(|views| &views.previews) {
            let selected = on_screen && active == Some(PanelTab::Preview(*id));
            let (surroundings, backend) = (surroundings.clone(), backend.clone());
            panel.update(cx, |panel, cx| {
                panel.set_surroundings(surroundings, backend, cx);
                panel.set_visibility(selected, covered, cx);
            });
        }
    }

    /// Where the browser tabs are: the server, whether it runs on this Mac,
    /// and the thread on screen with its folder.
    pub(super) fn preview_surroundings(&self) -> Surroundings {
        let this_mac = self.on_this_mac();
        let server = self
            .servers()
            .active_key()
            .map(|key| key.origin().to_owned());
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
            thread: self.state.selected().cloned(),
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
                for (_, panel, _) in self.views().iter().flat_map(|views| &views.previews) {
                    let servers = servers.clone();
                    panel.update(cx, |panel, cx| {
                        panel.set_servers(from.origin(), servers, cx)
                    });
                }
            }
        }
    }
}
