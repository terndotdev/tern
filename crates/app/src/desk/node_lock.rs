//! Holding tern to its start screen while there is no Node to start the server
//! on this computer with (#1550). When that is so is decided in
//! `tern_connections::node_lock`, and `tern_connections_view::node_lock` draws
//! what the start screen says.
//!
//! While it lasts the workspace draws the start screen, or the settings on a
//! section that takes no server, and nothing else ([`Workspace::render_locked`]). The actions,
//! drops and fields of the rest are not in the window then, so no shortcut,
//! menu item or press reaches them, and none needs a check of its own. What is
//! heard without the window asks [`crate::is_locked`], as the actions of `main` and the menu
//! bar do. A clicked notification and the settings page go by the state.

use tern_connections_view::{front, node_lock};

use super::*;
use crate::state::ClaudeSetupChange;
use crate::state::FileChange;

#[cfg(test)]
mod tests;

impl Workspace {
    /// Follows whether tern is held to its start screen, and says whether it
    /// is.
    pub(super) fn follow_node_lock(&mut self, cx: &mut Context<Self>) -> bool {
        let lock = front::node_lock(self.servers().keys().map(ServerKey::origin), cx);
        let locked = lock.is_some();
        let changed = locked != self.state.lock_reason().is_some();
        if self.state.lock_reason() != lock.as_ref() {
            // The pages make way for the start screen.
            self.take(Input::Locked(lock), cx);
        }
        if changed {
            self.stage.chrome.app_menu = None;
            if locked {
                self.return_to_start(cx);
            }
            // What had the focus before the settings opened is not drawn any
            // more, whether tern locks or lets go.
            self.stage.pages.forget_before();
            self.surround_settings(cx);
            crate::set_locked(locked, cx);
            self.settle_focus(cx);
            cx.notify();
        }
        locked
    }

    /// Closes the panels and what shows over the window, for the
    /// start screen to take their place.
    ///
    /// The thread on screen, what its composer holds and its panel with the
    /// files being edited are kept as they are, only not drawn, and show again
    /// once tern is let go. Nothing is sent to the server, so what runs there
    /// goes on.
    fn return_to_start(&mut self, cx: &mut Context<Self>) {
        self.stage.chrome.sidebar.dragged_width = None;
        if let Some(picker) = self.state.open_picker() {
            self.take(Input::PickerClosed(picker), cx);
        }
        self.stage.pickers.focus_before = None;
        self.stage.panels.add_menu_open = false;
        self.stay_with_thread_card(cx);
        if !prefs::get(cx).thread_panel_pinned {
            self.take(Input::ThreadPanel { open: false }, cx);
        }
        self.end_player_drag(cx);
        self.take(Input::Files(FileChange::NoticeGone), cx);
        // The start screen says it.
        let notice = front::no_node_notice(cx);
        self.unsay(&notice, cx);
        // The question that messages wait for closes with the other dialogs. They
        // go back to their composers.
        self.take(Input::ClaudeSetup(ClaudeSetupChange::Locked), cx);
        let keys: Vec<ServerKey> = self.servers().keys().cloned().collect();
        for key in keys {
            toast::forget(DismissToasts::Server(key.0), cx);
        }
    }

    /// Closes the dialogs as tern locks, and puts the focus on what shows now,
    /// since what had it is not drawn any more.
    fn settle_focus(&self, cx: &mut Context<Self>) {
        let window = self.door.window();
        #[expect(
            clippy::disallowed_methods,
            reason = "deferred until the window's own update is over"
        )]
        let workspace = cx.weak_entity();
        // The window can be borrowed by what led here.
        cx.defer(move |cx| {
            // The window may have closed meanwhile. What closes may ask the workspace
            // something, so that is not under update.
            #[expect(
                clippy::disallowed_methods,
                reason = "deferred until the window's own update is over"
            )]
            let _ = window.update(cx, |_, window, cx| {
                let Some(workspace) = workspace.upgrade() else {
                    return;
                };
                if workspace.read(cx).state.lock_reason().is_some() {
                    window.close_all_dialogs(cx);
                    window.close_sheet(cx);
                    tern_ui::hover_card::dismiss_window(window, cx);
                }
                let this = workspace.read(cx);
                match this.stage.pages.settings().cloned() {
                    Some(page) => page.update(cx, |page, cx| page.follow_lock(window, cx)),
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
        self.follow_performance(cx);
        self.place_previews(false, window, cx);
        let title_bar = self.render_title_bar(None, window, cx);
        let shown = match self.stage.pages.settings() {
            Some(page) => page.clone().into_any_element(),
            None => {
                let sidebar =
                    (!self.state.sidebar_hidden()).then(|| self.render_sidebar(window, cx));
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
