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
use tern_preview::profiles::Profile;
use tern_preview::reopen::Reopen;
use tern_preview_view::panel::{PreviewPanel, PreviewPanelEvent, Surroundings};
use tern_preview_view::settings::chosen;

use super::*;
use crate::state::{Slot, TabChange};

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
        let slot = self.panel().slot();
        let tab = PanelTab::Preview(self.add_preview(slot, window, cx));
        self.show_preview(tab.clone(), window, cx);
        // The address bar takes the keys, as a new browser tab's does.
        if let Some(panel) = self.preview(slot, &tab) {
            panel.update(cx, |panel, cx| panel.focus_address_bar(window, cx));
        }
    }

    /// Brings browser tab `tab` to the front of the panel, which opens for it.
    fn show_preview(&mut self, tab: PanelTab, window: &mut Window, cx: &mut Context<Self>) {
        self.open_tab(self.panel().slot(), tab, cx);
        self.sync_previews(true, window, cx);
        cx.notify();
    }

    /// Makes a browser tab in the panel at `slot`, for the caller to show.
    pub(super) fn add_preview(
        &mut self,
        slot: Slot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.add_in_profile(slot, chosen(cx), window, cx)
    }

    pub(super) fn add_in_profile(
        &mut self,
        slot: Slot,
        profile: Profile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.next_preview += 1;
        let id = self.next_preview;
        let panel = cx.new(|cx| PreviewPanel::in_profile(profile, window, cx));
        let events = cx.subscribe_in(&panel, window, Self::preview_event);
        let previews = &mut self.stage.panels.views_mut(slot).previews;
        previews.push((id, panel, events));
        id
    }

    fn preview_event(
        &mut self,
        panel: &Entity<PreviewPanel>,
        event: &PreviewPanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // The tab's name in the strip follows the page, and the next frame
            // tells the server of the windows its agents reach.
            PreviewPanelEvent::Renamed | PreviewPanelEvent::Popups => cx.notify(),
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
            let id = this.add_in_profile(slot, profile, window, cx);
            if picked.is_some() {
                let views = this.stage.panels.views_mut(slot);
                views.agent_preview = None;
                let picked = Input::ProfilePicked {
                    tab: id,
                    siblings: views.previews.iter().map(|(id, ..)| *id).collect(),
                };
                this.take(picked, cx);
            }
            let tab = PanelTab::Preview(id);
            let in_front = in_sight && !background;
            if in_front {
                this.show_preview(tab.clone(), window, cx);
            } else {
                this.change_tabs(slot, TabChange::OpenBehind(tab.clone()), cx);
            }
            if let Some(panel) = this.preview(slot, &tab) {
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
        let (tab, how) = open.unwrap_or_else(|| {
            let new = self.add_preview(slot, window, cx);
            (PanelTab::Preview(new), Reopen::Load)
        });
        self.show_preview(tab.clone(), window, cx);
        if let Some(panel) = self.preview(slot, &tab) {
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
            let tab = match open {
                Some((tab, _)) => tab,
                None => PanelTab::Preview(this.add_preview(slot, window, cx)),
            };
            if on_screen {
                this.show_preview(tab.clone(), window, cx);
            } else {
                this.open_tab(slot, tab.clone(), cx);
            }
            let Some(panel) = this.preview(slot, &tab) else {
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

    /// Closes a browser tab of the panel at `slot`, which takes its page off the window
    /// and frees it.
    pub(super) fn drop_preview(&mut self, slot: Slot, id: u64, cx: &mut Context<Self>) {
        self.take(Input::BrowserClosed(id), cx);
        let views = self.stage.panels.views_mut(slot);
        views.previews.retain(|(open, _, _)| *open != id);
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
        if self.views().is_none_or(|views| views.previews.is_empty()) {
            return;
        }
        let covered = !tern_preview_view::host::COMPOSITED
            && (self.stage.panels.add_menu_open
                || self.app_menu.is_some()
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
