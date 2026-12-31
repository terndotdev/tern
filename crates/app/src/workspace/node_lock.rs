//! Holding tern to its start screen while there is no Node to start the server
//! on this computer with (#1550). When that is so is decided in
//! `tern_connections::node_lock`, and `tern_connections_view::node_lock` draws
//! what the start screen says.
//!
//! While it lasts the workspace draws the start screen, or the settings on a
//! section that takes no server, and nothing else ([`Workspace::render_locked`]). The actions,
//! drops and fields of the rest are not in the window then, so no shortcut,
//! menu item or press reaches them, and none needs a check of its own. What is
//! heard without the window asks [`is_locked`]: the actions of `main`, the menu
//! bar, a clicked notification and the settings page.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use tern_connections_view::{front, node_lock};

use super::*;

#[cfg(test)]
mod tests;

/// Whether tern is held to its start screen, for what is not the workspace's.
pub(crate) struct NodeLock(bool);

impl Global for NodeLock {}

/// Whether nothing of tern works but its start screen and the settings that
/// take no server.
pub(crate) fn is_locked(cx: &App) -> bool {
    cx.try_global::<NodeLock>().is_some_and(|lock| lock.0)
}

impl Workspace {
    /// Follows whether tern is held to its start screen, and says whether it
    /// is.
    pub(super) fn sync_node_lock(&mut self, cx: &mut Context<Self>) -> bool {
        let lock = front::node_lock(self.servers().keys().map(ServerKey::origin), cx);
        let locked = lock.is_some();
        let changed = locked != self.node_lock.is_some();
        self.node_lock = lock;
        if changed {
            self.app_menu = None;
            if locked {
                self.return_to_start(cx);
            }
            // What had the focus before the settings opened is not drawn any
            // more, whether tern locks or lets go.
            self.focus_before_settings = None;
            cx.set_global(NodeLock(locked));
            crate::set_menus(cx);
            self.settle_focus(cx);
            cx.notify();
        }
        locked
    }

    /// Closes the pages, the panels and what shows over the window, for the
    /// start screen to take their place. The settings stay on a section that
    /// opens without Node.
    ///
    /// The thread on screen, what its composer holds and its panel with the
    /// files being edited are kept as they are, only not drawn, and show again
    /// once tern is let go. Nothing is sent to the server, so what runs there
    /// goes on.
    fn return_to_start(&mut self, cx: &mut Context<Self>) {
        self.leave_page();
        self.usage = None;
        self.usage_reset = None;
        self.focus_before_usage = None;
        if let Some((page, _)) = &self.settings
            && !page.read(cx).stays_without_node()
        {
            page.update(cx, |page, cx| page.leave(cx));
            self.settings = None;
        }
        self.dragged_sidebar_width = None;
        if let Some(picker) = self.state.open_picker() {
            self.take(Input::PickerClosed(picker), cx);
        }
        self.stage.pickers.focus_before = None;
        self.add_menu_open = false;
        self.thread_panel_hover.cancel();
        if !prefs::get(cx).thread_panel_pinned {
            self.take(Input::ThreadPanel { open: false }, cx);
        }
        self.end_player_drag(cx);
        self.close_window(cx);
        self.file_notice = None;
        // The start screen says it.
        let notice = front::no_node_notice(cx);
        if self.notice.as_ref() == Some(&notice) {
            self.notice = None;
        }
        let reason = t(cx).not_connected;
        let keys: Vec<ServerKey> = self.servers().keys().cloned().collect();
        for key in keys {
            // The question they wait for closes with the other dialogs. They
            // go back to their composer.
            self.drop_claude_sdk_waits(&key, reason.to_owned(), cx);
            toast::forget(DismissToasts::Server(key.0), cx);
        }
    }

    /// Closes the dialogs as tern locks, and puts the focus on what shows now,
    /// since what had it is not drawn any more.
    fn settle_focus(&self, cx: &mut Context<Self>) {
        let (window, workspace) = (self.door.window(), cx.weak_entity());
        // The window can be borrowed by what led here.
        cx.defer(move |cx| {
            // The window may have closed meanwhile.
            let _ = window.update(cx, |_, window, cx| {
                let Some(workspace) = workspace.upgrade() else {
                    return;
                };
                if workspace.read(cx).node_lock.is_some() {
                    window.close_all_dialogs(cx);
                    window.close_sheet(cx);
                    tern_ui::hover_card::dismiss_window(window, cx);
                }
                let this = workspace.read(cx);
                match this.settings.as_ref().map(|(page, _)| page.clone()) {
                    Some(page) => page.update(cx, |page, cx| page.keep_focus(window, cx)),
                    None => this.stage.chrome.focus_handle.clone().focus(window, cx),
                }
            });
        });
    }

    /// The window while tern is held to its start screen for want of Node, as
    /// `no_node` says.
    pub(super) fn render_locked(
        &mut self,
        no_node: &NoNode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // What watched or drew over the window for the thread on screen stops.
        self.follow_thread_resources(cx);
        self.follow_performance(cx);
        self.sync_previews(false, window, cx);
        self.report_previews(window, cx);
        let title_bar = self.render_title_bar(None, window, cx);
        let shown = match &self.settings {
            Some((page, _)) => page.clone().into_any_element(),
            None => {
                let sidebar = (!self.sidebar_hidden).then(|| self.render_sidebar(window, cx));
                h_flex()
                    .size_full()
                    .children(sidebar)
                    .child(node_lock::render_lock(self, no_node, cx))
                    .into_any_element()
            }
        };
        v_flex()
            .on_action(cx.listener(Self::toggle_app_menu))
            .track_focus(&self.stage.chrome.focus_handle)
            .child(self.stage.chrome.presence.pointer_listener())
            .size_full()
            .bg(cx.theme().background)
            .child(title_bar)
            .child(div().flex_1().min_h_0().child(shown))
            .children(crate::perf::frame_probe(|_, _, _| {}))
            .into_any_element()
    }
}
