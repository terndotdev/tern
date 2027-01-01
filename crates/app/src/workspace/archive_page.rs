//! The archive, which `tern-sidebar-view` draws in place of the conversation. What is in it,
//! the state knows.

use tern_sidebar_view::archive::{ArchivePage, Asks, Close, Delete, Restore, Retry};

use super::stage::PageView;
use super::*;
use crate::state::{Layer, LayerId, PageChange};

impl Workspace {
    /// Opens the archive, or goes back from it.
    pub(super) fn toggle_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.close_layer(Layer::Archive, window, cx) {
            self.open_archive(window, cx);
        }
    }

    /// Shows the archive in place of the conversation and its panel.
    pub(super) fn open_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.open_layer(Layer::Archive, window, cx) else {
            return;
        };
        let Some((_, shown)) = self.state.shown_archive() else {
            return;
        };
        let asks = self.archive_asks(id, cx);
        let page = cx.new(|cx| ArchivePage::new(shown, asks, cx));
        page.focus_handle(cx).focus(window, cx);
        self.stage.pages.insert(id, PageView::Archive(page));
    }

    /// Goes back from the archive to the view it replaced.
    pub(super) fn close_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_layer(Layer::Archive, window, cx);
    }

    /// What the archive `id` asks. It is of the server that it was opened on, so it does
    /// nothing once it is closed.
    fn archive_asks(&self, id: LayerId, cx: &Context<Self>) -> Asks {
        Asks::new(
            self.of_layer(
                Layer::Archive,
                id,
                |this, Restore(thread), _, cx| {
                    this.dispatch(sidebar_command::unarchive_thread(thread), cx);
                },
                cx,
            ),
            self.of_layer(
                Layer::Archive,
                id,
                |this, Delete { thread, title }, window, cx| {
                    // While the page is open, its server is the one on screen.
                    let Some(server) = this.servers().active_key().cloned() else {
                        return;
                    };
                    let thread = ServerThread::new(server, thread);
                    #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
                    let workspace = cx.weak_entity();
                    delete_dialog(thread, title.into(), workspace, window, cx);
                },
                cx,
            ),
            self.of_layer(
                Layer::Archive,
                id,
                |this, Retry, _, cx| this.change_pages(PageChange::ReadArchive, cx),
                cx,
            ),
            self.of_layer(
                Layer::Archive,
                id,
                |this, Close, window, cx| this.close_archive(window, cx),
                cx,
            ),
        )
    }
}
