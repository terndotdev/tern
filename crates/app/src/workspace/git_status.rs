//! What the window shows of the Git status of the thread on screen and of the
//! branches the other threads are on, which the state reads and keeps, and when
//! those branches are about to show.

use tern_git::status_reads::{Head, Reread};
use tern_protocol::shell::ThreadShell;
use tern_protocol::vcs::VcsStatus;
use tern_sidebar::hover_card::Checkout;

use super::*;
use crate::state::{GitChange, Threads};

#[cfg(test)]
mod tests;

/// What the sidebar's hover card shows of what a folder has checked out.
fn checkout(head: &Head) -> Checkout<'_> {
    match head {
        Head::Branch(branch) => Checkout::Branch(branch),
        Head::Detached => Checkout::Detached,
        Head::Unavailable => Checkout::Unavailable,
    }
}

impl Workspace {
    /// The status shown for the thread on screen ([`State::git_status`]).
    pub(super) fn git_status(&self) -> Option<&VcsStatus> {
        self.state.git_status()
    }

    /// Has the status of the thread on screen read again, after what may have
    /// changed its folder outside a run.
    pub(super) fn refresh_git(&mut self, cx: &mut Context<Self>) {
        self.take(Input::Git(GitChange::Reread), cx);
    }

    pub(super) fn checkout_for(&self, thread: &ThreadShell, active_server: bool) -> Checkout<'_> {
        if !active_server || !self.is_connected() {
            return Checkout::RecordedOnly;
        }
        // A thread without a project works in a plain folder, whose missing
        // branch is nothing to tell of.
        if self.is_without_project(thread) {
            return Checkout::RecordedOnly;
        }
        tern_core::menus::thread_folder(thread, &self.shell().projects)
            .map_or(Checkout::RecordedOnly, |cwd| self.folder_checkout(cwd))
    }

    fn folder_checkout(&self, cwd: &str) -> Checkout<'_> {
        self.state.git_head(cwd).map_or(Checkout::Reading, checkout)
    }

    /// A presentation copy for branch-based search and issue/PR matching.
    /// Explicit associations and the stored shell remain intact.
    pub(super) fn threads_with_current_branches(&self) -> Vec<ThreadShell> {
        self.shell()
            .threads
            .iter()
            .map(|thread| {
                let mut display = thread.clone();
                display.branch = self
                    .checkout_for(thread, true)
                    .matching_branch(thread)
                    .map(str::to_owned);
                display
            })
            .collect()
    }

    /// The pointer came to rest on the row of `thread`, whose card shows its branch.
    pub(super) fn ask_folder_branch(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        let shows = GitChange::BranchShows(thread.clone());
        self.take_quietly(Input::Git(shows), cx);
    }

    /// Something that goes by the branches of the worktrees is about to show, such as
    /// the search for a thread.
    pub(super) fn refresh_worktree_branches(&mut self, reread: Reread, cx: &mut Context<Self>) {
        self.show_branches(Threads::InWorktrees, reread, cx);
    }

    /// The sidebar has a column for the branches.
    pub(super) fn read_sidebar_branches(&mut self, reread: Reread, cx: &mut Context<Self>) {
        self.show_branches(Threads::All, reread, cx);
    }

    /// Asking changes nothing on screen, as each folder shows its last answer until the
    /// next. The sidebar asks as it is drawn.
    fn show_branches(&mut self, of: Threads, reread: Reread, cx: &mut Context<Self>) {
        let show = GitChange::BranchesShow { of, reread };
        self.take_quietly(Input::Git(show), cx);
    }

    /// What goes by the branches is drawn again, as one is another now.
    pub(super) fn branch_moved(&mut self, cx: &mut Context<Self>) {
        self.sidebar_epoch += 1;
        self.notify_listing_branches(cx);
    }
}
