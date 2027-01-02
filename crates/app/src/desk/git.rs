//! Where a new thread works and on which branch. The state has that; the
//! line under the composer that shows it, upstream's branch toolbar, is
//! `tern_git_view::branch_toolbar`, an entity in the stage.

use tern_git::branches::Choice;
use tern_git::draft::Toolbar;
use tern_git_view::branch_toolbar::{Asks, Create, Pick, ReadBranches, Work};
use tern_ui::Sends;

use super::*;
use crate::state::{DraftAsk, GitAsk};

#[cfg(test)]
mod tests;

impl Workspace {
    /// Whether the new thread on screen can choose its workspace and branch:
    /// its project is in a repository. While the branch picker is open, its line
    /// stays for it.
    pub(super) fn draft_offers_git(&self, cx: &App) -> bool {
        let is_open = || self.stage.pickers.branches.read(cx).is_open();
        self.state.draft().is_some() && (self.state.new_thread().offers_git() || is_open())
    }

    /// Asks this of the new thread on screen, for a command, which means the one the
    /// user went to last though no frame has shown that yet.
    fn ask_of_draft(&mut self, ask: DraftAsk, cx: &mut Context<Self>) {
        let ask = Ask::Git(GitAsk::Draft(ask));
        self.take(Input::At(self.state.place(), ask), cx);
    }

    /// Sets where the new thread works.
    pub(super) fn set_draft_workspace(&mut self, choice: Choice, cx: &mut Context<Self>) {
        self.ask_of_draft(DraftAsk::Work(choice), cx);
    }

    /// Works in the worktree of the project's latest thread, as upstream's
    /// Command-Shift-L does.
    pub(super) fn use_previous_worktree(&mut self, cx: &mut Context<Self>) {
        if self.draft_offers_git(cx) {
            self.ask_of_draft(DraftAsk::UsePreviousWorktree, cx);
        }
    }

    /// Opens the branch picker of the new thread, or closes it.
    pub(super) fn toggle_branch_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft_offers_git(cx) {
            let branches = self.stage.pickers.branches.clone();
            branches.update(cx, |branches, cx| branches.toggle(window, cx));
        }
    }

    /// Gives the line what it shows from now on, of the new thread at `place`.
    pub(super) fn show_toolbar(
        &mut self,
        shown: Option<(PlaceId, Toolbar)>,
        cx: &mut Context<Self>,
    ) {
        let place = |shown: &Option<(PlaceId, Toolbar)>| shown.as_ref().map(|(place, _)| *place);
        let is_another = place(&shown) != place(&self.shown.toolbar);
        let shown = shown.map(|(place, toolbar)| {
            let asks = Asks::new(
                self.asks_of_draft(place, |Work(choice)| DraftAsk::Work(choice), cx),
                self.asks_of_draft(place, |ReadBranches| DraftAsk::ReadBranches, cx),
                self.asks_of_draft(place, |Pick(branch)| DraftAsk::PickBranch(branch), cx),
                self.asks_of_draft(place, |Create(name)| DraftAsk::CreateBranch(name), cx),
            );
            (toolbar, asks)
        });
        self.stage.pickers.branches.update(cx, |branches, cx| {
            if is_another {
                branches.close(cx);
            }
            branches.show(shown, cx);
        });
    }

    fn asks_of_draft<T: 'static>(
        &self,
        place: PlaceId,
        ask: fn(T) -> DraftAsk,
        cx: &Context<Self>,
    ) -> Sends<T> {
        self.sending(
            move |asked| Input::At(place, Ask::Git(GitAsk::Draft(ask(asked)))),
            |this, input, _, cx| this.take(input, cx),
            cx,
        )
    }

    /// The line under the composer for a new thread: its workspace and
    /// branch controls. A started thread's machine, folder and branch are
    /// in the thread panel.
    pub(super) fn render_git_line(&self, cx: &App) -> Option<AnyElement> {
        self.draft_offers_git(cx)
            .then(|| self.stage.pickers.branches.clone().into_any_element())
    }
}
