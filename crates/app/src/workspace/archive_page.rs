//! The archive, which `tern-sidebar-view` draws in place of the conversation,
//! over the workspace's active server and its projects.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use std::rc::Rc;

use tern_protocol::shell::{ArchivedShellSnapshot, GET_ARCHIVED_SHELL, ProjectShell};
use tern_sidebar_view::archive::{Answer, ArchivePage, Host};

use super::*;

impl Workspace {
    /// Shows the archive in place of the conversation and its panel.
    pub(super) fn open_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive.is_some() {
            return;
        }
        self.forget_failure(cx);
        self.focus_before_archive = self.replace_page(window, cx);
        let host = Rc::new(WorkspaceHost(cx.weak_entity()));
        let page = cx.new(|cx| ArchivePage::new(host, cx));
        self.archive = Some(page.clone());
        self.read_archive(cx);
        page.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Asks the active server for its archived threads.
    fn ask_archive(&self) -> Option<Answer> {
        self.backend().map(|backend| {
            backend.call::<_, ArchivedShellSnapshot>(GET_ARCHIVED_SHELL, serde_json::json!({}))
        })
    }

    /// Read again after a shell change, keeping the last snapshot in place.
    pub(super) fn read_archive(&mut self, cx: &mut Context<Self>) {
        let answer = self.ask_archive();
        if let Some(page) = &self.archive {
            page.update(cx, |page, cx| page.read(answer, cx));
        }
    }

    /// Goes back from the archive to the view it replaced.
    pub(super) fn close_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive.take().is_none() {
            return;
        }
        let before = self.focus_before_archive.take();
        self.give_focus_back(before, window, cx);
        cx.notify();
    }

    /// Opens the archive, or goes back from it.
    pub(super) fn toggle_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive.is_some() {
            self.close_archive(window, cx);
        } else {
            self.open_archive(window, cx);
        }
    }

    /// Leaves the page that shows for a view the user picked elsewhere, such
    /// as a thread in the sidebar, which takes focus itself.
    pub(super) fn leave_page(&mut self) {
        self.archive = None;
        self.focus_before_archive = None;
        self.listing = None;
        self.reset_listing_panel();
        self.focus_before_listing = None;
        self.take_workflows_list();
        if self.workflows.take().is_some() {
            self.leave_workflows();
        }
        self.focus_before_workflows = None;
    }

    /// Makes room for a page in place of the conversation, and says where
    /// focus goes once that page closes. It takes the place of a page that
    /// shows, and going back goes where that one would have.
    pub(super) fn replace_page(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<FocusHandle> {
        self.take(Input::WentElsewhere, cx);
        let before = if self.page_shows() {
            let archive = self.focus_before_archive.take();
            let listing = self.focus_before_listing.take();
            let workflows = self.focus_before_workflows.take();
            archive.or(listing).or(workflows)
        } else {
            window.focused(cx)
        };
        self.leave_page();
        before
    }

    /// Whether a page shows in place of the conversation, or the start screen
    /// that tern is held to.
    pub(super) fn page_shows(&self) -> bool {
        self.archive.is_some()
            || self.listing.is_some()
            || self.workflows.is_some()
            || self.node_lock.is_some()
    }
}

/// The page's way to the workspace that shows it.
struct WorkspaceHost(WeakEntity<Workspace>);

impl Host for WorkspaceHost {
    fn projects<'a>(&self, cx: &'a App) -> &'a [ProjectShell] {
        match self.0.upgrade() {
            Some(workspace) => &workspace.read(cx).shell().projects,
            None => &[],
        }
    }

    fn read(&self, cx: &App) -> Option<Answer> {
        self.0.upgrade()?.read(cx).ask_archive()
    }

    fn restore(&self, thread: ThreadId, cx: &mut App) {
        dispatch(&self.0, sidebar_command::unarchive_thread(thread), cx);
    }

    fn delete(&self, thread: ThreadId, title: SharedString, window: &mut Window, cx: &mut App) {
        delete_dialog(thread, title, self.0.clone(), window, cx);
    }

    fn close(&self, window: &mut Window, cx: &mut App) {
        // The workspace outlives the page it shows.
        let _ = self
            .0
            .update(cx, |workspace, cx| workspace.close_archive(window, cx));
    }
}
