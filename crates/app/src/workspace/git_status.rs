//! Git status reads for the selected thread and lightweight views of checkout
//! HEAD: the workspace asks the server and hands the answers to
//! `tern_git::status_reads`, which decides what each folder shows.

use std::collections::HashSet;
use std::time::Instant;

use tern_git::git_actions::Reason;
use tern_git::status_reads::{GitReads, Head, Reread, request_id};
use tern_protocol::shell::ThreadShell;
use tern_protocol::vcs::VcsStatus;
use tern_sidebar::hover_card::Checkout;

use super::*;

/// What the sidebar's hover card shows of what a folder has checked out.
fn checkout(head: &Head) -> Checkout<'_> {
    match head {
        Head::Branch(branch) => Checkout::Branch(branch),
        Head::Detached => Checkout::Detached,
        Head::Unavailable => Checkout::Unavailable,
    }
}

impl Workspace {
    /// The Git status shown for the thread on screen: the last answer for
    /// its folder, kept while the folder is read again. Whether an action
    /// may start from it is [`Self::git_status_unsettled`].
    pub(super) fn git_status(&self) -> Option<&VcsStatus> {
        let (_, _, cwd) = self.git_target()?;
        self.folder_git_status(&cwd)
    }

    /// The last Git status read for `cwd`, if one was.
    pub(super) fn folder_git_status(&self, cwd: &str) -> Option<&VcsStatus> {
        if self.status() != Some(&ConnectionStatus::Connected) {
            return None;
        }
        self.thread_git.reads.shown_status(cwd)
    }

    /// Why the status shown for `cwd` may be out of date, if it may: no Git
    /// action starts from it then.
    pub(super) fn git_status_unsettled(&self, cwd: &str) -> Option<Reason> {
        self.thread_git.reads.unsettled(cwd)
    }

    /// Reads the full Git status for the selected folder on selection and
    /// when a run finishes, using the server rather than the client's Git.
    pub(super) fn sync_git(&mut self) {
        let target = self.git_target();
        let run_ended = self
            .selected_thread()
            .and_then(|thread| thread.latest_run_completed_at.clone());
        if let (Some((_, _, cwd)), Some(backend)) = (target, self.backend().cloned())
            && self.status() == Some(&ConnectionStatus::Connected)
        {
            let reads = &mut self.thread_git.reads;
            if reads.is_selected(&cwd, &run_ended) {
                return;
            }
            let request = request_id();
            reads.select(cwd.clone(), run_ended, request);
            backend.git_status(request, cwd, false);
        } else {
            self.thread_git.reads.deselect();
        }
    }

    /// Re-reads selected Git details after work outside the app, or when
    /// the panel opens. The previous status must not drive new actions.
    pub(super) fn forget_git_reads(&mut self) {
        self.thread_git.reads = GitReads::default();
    }

    pub(super) fn refresh_git(&mut self) {
        self.thread_git.reads.unselect();
        self.sync_git();
    }

    pub(super) fn checkout_for(&self, thread: &ThreadShell, active_server: bool) -> Checkout<'_> {
        if !active_server || self.status() != Some(&ConnectionStatus::Connected) {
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

    pub(super) fn folder_checkout(&self, cwd: &str) -> Checkout<'_> {
        self.thread_git
            .reads
            .head(cwd)
            .map_or(Checkout::Reading, checkout)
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

    /// A read when the pointer enters a thread row, unless the folder was
    /// read within [`FRESH_FOR`]. The folder comes from the active server's
    /// shell, never from editable UI text.
    pub(super) fn ask_folder_branch(&mut self, id: &ThreadId) {
        let shell = self.shell();
        let cwd = shell
            .threads
            .iter()
            .find(|thread| &thread.id == id)
            .and_then(|thread| tern_core::menus::thread_folder(thread, &shell.projects))
            .map(str::to_owned);
        if let Some(cwd) = cwd {
            self.queue_checkout(cwd, true, Reread::Stale);
            self.start_checkout_reads();
        }
    }

    /// Branch-based views read the active worktrees in bounded batches.
    pub(super) fn refresh_worktree_branches(
        &mut self,
        project: Option<&ProjectId>,
        reread: Reread,
    ) {
        self.read_thread_checkouts(project, false, reread);
    }

    /// The optional sidebar branch column also needs the shared checkouts.
    pub(super) fn read_sidebar_branches(&mut self, reread: Reread) {
        self.read_thread_checkouts(None, true, reread);
    }

    fn read_thread_checkouts(
        &mut self,
        project: Option<&ProjectId>,
        include_shared: bool,
        reread: Reread,
    ) {
        if self.status() != Some(&ConnectionStatus::Connected) {
            return;
        }
        let shell = self.shell();
        let folders: HashSet<_> = shell
            .threads
            .iter()
            .filter(|thread| thread.deleted_at.is_none() && thread.archived_at.is_none())
            .filter(|thread| project.is_none_or(|project| project == &thread.project_id))
            .filter_map(|thread| {
                if include_shared {
                    tern_core::menus::thread_folder(thread, &shell.projects)
                } else {
                    thread.worktree_path.as_deref()
                }
            })
            .map(str::to_owned)
            .collect();
        for cwd in folders {
            self.queue_checkout(cwd, false, reread);
        }
        self.start_checkout_reads();
    }

    /// Queues a read of `cwd` when `reread` asks for one. Starting it changes
    /// nothing on screen, since the folder keeps its last answer meanwhile.
    fn queue_checkout(&mut self, cwd: String, priority: bool, reread: Reread) {
        if self.status() != Some(&ConnectionStatus::Connected) {
            return;
        }
        self.thread_git
            .reads
            .queue(cwd, priority, reread, Instant::now());
    }

    fn start_checkout_reads(&mut self) {
        let Some(backend) = self.backend().cloned() else {
            return;
        };
        while let Some((cwd, request)) = self.thread_git.reads.next_local_read() {
            backend.git_status(request, cwd, true);
        }
    }

    pub(super) fn receive_git_status(
        &mut self,
        cwd: String,
        request: u64,
        local_only: bool,
        result: Result<VcsStatus, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(answered) =
            self.thread_git
                .reads
                .receive(&cwd, request, local_only, result.ok(), Instant::now())
        else {
            return;
        };
        if answered.status_disagrees {
            // A checkout-only read may discover a change before the full
            // status returns. Discard the old controls and read them again.
            self.refresh_git();
        }
        if answered.head_changed {
            self.sidebar_epoch += 1;
            self.notify_listing_branches(cx);
        }
        self.start_checkout_reads();
    }
}
