//! Git status reads for the selected thread and lightweight views of checkout HEAD.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};

use tern_protocol::shell::ThreadShell;
use tern_protocol::vcs::VcsStatus;
use tern_sidebar::hover_card::Checkout;

use super::*;

const LOCAL_READS: usize = 4;

fn request_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
pub(super) struct GitReads {
    selected: Option<Selected>,
    status: Option<VcsStatus>,
    heads: HashMap<String, HeadRead>,
    queued: VecDeque<(String, u64)>,
    local_running: HashSet<u64>,
}

struct Selected {
    cwd: String,
    run_ended: Option<String>,
    request: u64,
}

struct HeadRead {
    request: u64,
    head: Head,
}

#[derive(Debug, PartialEq, Eq)]
enum Head {
    Reading,
    Branch(String),
    Detached,
    Unavailable,
}

impl Head {
    fn from_status(status: Option<&VcsStatus>) -> Self {
        match status.filter(|status| status.is_repo) {
            Some(status) => status.ref_name.clone().map_or(Self::Detached, Self::Branch),
            None => Self::Unavailable,
        }
    }

    fn checkout(&self) -> Checkout<'_> {
        match self {
            Self::Reading => Checkout::Reading,
            Self::Branch(branch) => Checkout::Branch(branch),
            Self::Detached => Checkout::Detached,
            Self::Unavailable => Checkout::Unavailable,
        }
    }
}

impl GitReads {
    fn finish_head(&mut self, cwd: &str, request: u64, head: Head) -> bool {
        let Some(read) = self
            .heads
            .get_mut(cwd)
            .filter(|read| read.request == request)
        else {
            return false;
        };
        read.head = head;
        true
    }

    fn start_head(&mut self, cwd: String, request: u64) {
        self.heads.insert(
            cwd,
            HeadRead {
                request,
                head: Head::Reading,
            },
        );
    }
}

impl Workspace {
    pub(super) fn git_status(&self) -> Option<&VcsStatus> {
        let (_, _, cwd) = self.git_target()?;
        let reads = &self.thread_git.reads;
        let selected = reads.selected.as_ref()?;
        let status = reads.status.as_ref()?;
        (selected.cwd == cwd
            && self.status() == Some(&ConnectionStatus::Connected)
            && reads
                .heads
                .get(&cwd)
                .is_some_and(|read| read.head == Head::from_status(Some(status))))
        .then_some(status)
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
            if reads
                .selected
                .as_ref()
                .is_some_and(|read| read.cwd == cwd && read.run_ended == run_ended)
            {
                return;
            }
            let request = request_id();
            reads.selected = Some(Selected {
                cwd: cwd.clone(),
                run_ended,
                request,
            });
            reads.status = None;
            reads.start_head(cwd.clone(), request);
            backend.git_status(request, cwd, false);
        } else {
            self.thread_git.reads.selected = None;
            self.thread_git.reads.status = None;
        }
    }

    /// Re-reads selected Git details after work outside the app, or when
    /// the panel opens. The previous status must not drive new actions.
    pub(super) fn forget_git_reads(&mut self) {
        self.thread_git.reads = GitReads::default();
    }

    pub(super) fn refresh_git(&mut self) {
        self.thread_git.reads.selected = None;
        self.sync_git();
    }

    pub(super) fn checkout_for(&self, thread: &ThreadShell, active_server: bool) -> Checkout<'_> {
        if !active_server || self.status() != Some(&ConnectionStatus::Connected) {
            return Checkout::RecordedOnly;
        }
        tern_core::menus::thread_folder(thread, &self.shell().projects)
            .map_or(Checkout::RecordedOnly, |cwd| self.folder_checkout(cwd))
    }

    pub(super) fn folder_checkout(&self, cwd: &str) -> Checkout<'_> {
        self.thread_git
            .reads
            .heads
            .get(cwd)
            .map_or(Checkout::Reading, |read| read.head.checkout())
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

    /// A fresh read whenever the pointer enters a thread row. The folder
    /// comes from the active server's shell, never from editable UI text.
    pub(super) fn ask_folder_branch(&mut self, id: &ThreadId) {
        let shell = self.shell();
        let cwd = shell
            .threads
            .iter()
            .find(|thread| &thread.id == id)
            .and_then(|thread| tern_core::menus::thread_folder(thread, &shell.projects))
            .map(str::to_owned);
        if let Some(cwd) = cwd {
            if self.queue_checkout(cwd, true) {
                self.sidebar_epoch += 1;
            }
            self.start_checkout_reads();
        }
    }

    /// Branch-based views read the active worktrees in bounded batches.
    pub(super) fn refresh_worktree_branches(&mut self, project: Option<&ProjectId>) {
        self.read_thread_checkouts(project, false, true);
    }

    /// The optional sidebar branch column also needs the shared checkouts.
    pub(super) fn read_sidebar_branches(&mut self, refresh: bool) {
        self.read_thread_checkouts(None, true, refresh);
    }

    fn read_thread_checkouts(
        &mut self,
        project: Option<&ProjectId>,
        include_shared: bool,
        refresh: bool,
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
            .filter(|cwd| refresh || !self.thread_git.reads.heads.contains_key(*cwd))
            .map(str::to_owned)
            .collect();
        for cwd in folders {
            if self.queue_checkout(cwd, false) {
                self.sidebar_epoch += 1;
            }
        }
        self.start_checkout_reads();
    }

    fn queue_checkout(&mut self, cwd: String, priority: bool) -> bool {
        if self.status() != Some(&ConnectionStatus::Connected) {
            return false;
        }
        let reads = &mut self.thread_git.reads;
        if let Some(read) = reads
            .heads
            .get(&cwd)
            .filter(|read| read.head == Head::Reading)
        {
            if priority
                && let Some(index) = reads.queued.iter().position(|(_, id)| *id == read.request)
                && let Some(read) = reads.queued.remove(index)
            {
                reads.queued.push_front(read);
            }
            return false;
        }
        let request = request_id();
        reads.start_head(cwd.clone(), request);
        if priority {
            reads.queued.push_front((cwd, request));
        } else {
            reads.queued.push_back((cwd, request));
        }
        true
    }

    fn start_checkout_reads(&mut self) {
        let Some(backend) = self.backend().cloned() else {
            return;
        };
        let reads = &mut self.thread_git.reads;
        while reads.local_running.len() < LOCAL_READS {
            let Some((cwd, request)) = reads.queued.pop_front() else {
                break;
            };
            if reads
                .heads
                .get(&cwd)
                .is_some_and(|read| read.request == request)
            {
                reads.local_running.insert(request);
                backend.git_status(request, cwd, true);
            }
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
        let reads = &mut self.thread_git.reads;
        if local_only && !reads.local_running.remove(&request) {
            return;
        }
        let status = result.ok();
        let head = Head::from_status(status.as_ref());
        let is_selected = reads
            .selected
            .as_ref()
            .is_some_and(|selected| selected.cwd == cwd);
        let is_selected_response = reads
            .selected
            .as_ref()
            .is_some_and(|selected| selected.request == request);
        let head_changed = reads.finish_head(&cwd, request, head);
        if is_selected_response {
            reads.status = status;
        }
        let status_disagrees = is_selected
            && reads.status.as_ref().is_some_and(|status| {
                reads.heads.get(&cwd).is_some_and(|read| {
                    read.head != Head::Reading && read.head != Head::from_status(Some(status))
                })
            });
        if status_disagrees {
            // A checkout-only read may discover a change before the full
            // status returns. Discard the old controls and read them again.
            self.refresh_git();
        }
        if head_changed {
            self.sidebar_epoch += 1;
            self.sync_work_board(cx);
            self.notify_listing_branches(cx);
        }
        self.start_checkout_reads();
    }
}

#[cfg(test)]
mod tests {
    use super::{GitReads, Head};

    #[test]
    fn a_new_read_hides_the_previous_checkout_and_ignores_a_late_response() {
        let mut reads = GitReads::default();
        let cwd = "/scratch/worktree";
        reads.start_head(cwd.into(), 0);
        assert!(reads.finish_head(cwd, 0, Head::Branch("first".into())));
        reads.start_head(cwd.into(), 1);
        assert_eq!(reads.heads[cwd].head, Head::Reading);
        assert!(!reads.finish_head(cwd, 0, Head::Branch("first".into())));
        assert!(reads.finish_head(cwd, 1, Head::Detached));
        assert_eq!(reads.heads[cwd].head, Head::Detached);
        reads.start_head(cwd.into(), 2);
        assert!(reads.finish_head(cwd, 2, Head::Unavailable));
        assert_eq!(reads.heads[cwd].head, Head::Unavailable);
    }
}
