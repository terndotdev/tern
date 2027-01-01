//! The pages over the conversation: which one shows, what goes as another opens or the
//! window goes elsewhere, and where the keys go then.

use super::*;

#[cfg(test)]
mod tests;

impl Workspace {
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
