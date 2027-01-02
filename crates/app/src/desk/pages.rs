//! The pages over the conversation: how each opens and closes, and where the keys go then.
//! Which are open, the state knows, and [`crate::stage::Pages`] has their views.

use super::*;
use crate::stage::Before;
use crate::state::{Layer, LayerId, PageChange};

#[cfg(test)]
mod tests;

impl Workspace {
    pub(super) fn change_pages(&mut self, change: PageChange, cx: &mut Context<Self>) {
        self.take(Input::Pages(change), cx);
    }

    /// Opens `layer`, and gives its id if it was not open: whoever asked makes its view then
    /// and gives it the keys. It goes back to where they were before the lowest page whose
    /// place it takes.
    pub(super) fn open_layer(
        &mut self,
        layer: Layer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<LayerId> {
        let focused = self.stage.pages.focused(window, cx);
        self.stage.pages.take_left();
        self.change_pages(PageChange::Open(layer), cx);
        let left = self.stage.pages.take_left();
        let id = self.state.layer_id(layer)?;
        if self.stage.pages.has_opened(id) {
            // What covered it may have closed.
            if let Some(before) = left {
                self.give_focus_back(before, window, cx);
            }
            return None;
        }
        let layers: Vec<_> = self.state.layers().collect();
        let before = left.unwrap_or(focused);
        self.stage.pages.opened(id, before, &layers);
        Some(id)
    }

    /// Closes `layer` for the user, back to the view under it and where the keys were.
    /// `false` when it was not open.
    pub(super) fn close_layer(
        &mut self,
        layer: Layer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.state.is_open(layer) {
            return false;
        }
        self.stage.pages.take_left();
        self.change_pages(PageChange::Close(layer), cx);
        let before = self.stage.pages.take_left().flatten();
        self.give_focus_back(before, window, cx);
        true
    }

    /// Moves focus back to where it was `before` a page that closes. That can have
    /// been in the sidebar, hidden since: only the next frame shows whether it is
    /// still there ([`Self::focus_was_lost`]).
    fn give_focus_back(
        &mut self,
        before: Option<Before>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let to = before.map_or_else(
            || self.stage.chrome.focus_handle.clone(),
            |before| before.focus,
        );
        to.focus(window, cx);
        self.stage.pages.given_back = self.state.sidebar_hidden();
    }

    /// What had the focus is not drawn any more, which would leave the shortcuts nowhere to
    /// go: it went with its page, with the panel of another thread or with the sidebar.
    pub(super) fn focus_was_lost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel_changed = std::mem::take(&mut self.stage.panels.changed);
        let left = self.stage.pages.take_left();
        if std::mem::take(&mut self.stage.pages.given_back) {
            self.focus_shown(window, cx);
        } else if panel_changed {
            window.focus(&self.stage.chrome.focus_handle, cx);
        } else if let Some(before) = left {
            self.give_focus_back(before, window, cx);
        }
    }

    /// Where the keys were before a page counts until the next frame is drawn, which is when
    /// it shows whether they went with the page.
    pub(super) fn forget_left_page(&self, window: &Window, cx: &mut Context<Self>) {
        if self.stage.pages.has_left() {
            cx.defer_in(window, |this, _, _| {
                this.stage.pages.take_left();
            });
        }
    }

    /// Leaves the page that shows for a view the user picked elsewhere, which takes focus
    /// itself.
    pub(super) fn leave_page(&mut self, cx: &mut Context<Self>) {
        self.change_pages(PageChange::Leave, cx);
    }

    /// Whether a page shows in place of the conversation, or the start screen
    /// that tern is held to.
    pub(super) fn page_shows(&self) -> bool {
        self.state.page_shows()
    }

    /// The page of the workflows, while it is open.
    pub(super) fn open_workflows_page(
        &self,
    ) -> Option<&Entity<tern_scheduled_view::workflows::WorkflowsPage>> {
        let page = self.stage.pages.workflows();
        page.filter(|_| self.state.is_open(Layer::Workflows))
    }
}
