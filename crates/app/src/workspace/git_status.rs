//! Git status reads for the selected thread and lightweight views of checkout HEAD.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tern_git::git_actions::Reason;
use tern_protocol::shell::ThreadShell;
use tern_protocol::vcs::VcsStatus;
use tern_sidebar::hover_card::Checkout;

use super::*;

const LOCAL_READS: usize = 4;

/// How long a branch read stays fresh. Within it, a hover or a page that
/// shows branches reuses the answer; a branch changed outside tern in that
/// time shows once the window comes back to the front, which always reads.
const FRESH_FOR: Duration = Duration::from_secs(15);

/// Which folders a branch read covers among those read before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reread {
    /// Only folders never read.
    Never,
    /// Also folders whose answer is older than [`FRESH_FOR`].
    Stale,
    /// Every folder, as after work outside tern.
    Always,
}

fn request_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
pub(super) struct GitReads {
    selected: Option<Selected>,
    /// The last full status of the selected folder, with that folder. It
    /// stays on screen while the folder is read again, so a reread changes
    /// nothing until it answers.
    status: Option<(String, VcsStatus)>,
    heads: HashMap<String, HeadRead>,
    queued: VecDeque<(String, u64)>,
    local_running: HashSet<u64>,
}

struct Selected {
    cwd: String,
    run_ended: Option<String>,
    request: u64,
    read: StatusRead,
}

/// How the full read of the selected folder stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusRead {
    Pending,
    Answered,
    Failed,
}

/// A folder's checkout: the last answer, kept and shown while a new read
/// runs, so a reread changes nothing on screen until it answers.
#[derive(Default)]
struct HeadRead {
    /// The read under way, the only one whose answer is taken.
    pending: Option<u64>,
    /// The last answer, `None` before the first one.
    head: Option<Head>,
    /// When the last read ended.
    read_at: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
enum Head {
    Branch(String),
    Detached,
    Unavailable,
}

impl Head {
    fn from_status(status: &VcsStatus) -> Self {
        if !status.is_repo {
            return Self::Unavailable;
        }
        status.ref_name.clone().map_or(Self::Detached, Self::Branch)
    }

    fn checkout(&self) -> Checkout<'_> {
        match self {
            Self::Branch(branch) => Checkout::Branch(branch),
            Self::Detached => Checkout::Detached,
            Self::Unavailable => Checkout::Unavailable,
        }
    }
}

impl HeadRead {
    fn checkout(&self) -> Checkout<'_> {
        self.head.as_ref().map_or(Checkout::Reading, Head::checkout)
    }
}

impl GitReads {
    /// Takes the answer of `request` if it is the read under way, and says
    /// whether what the folder shows changed. A failed read (`None`) keeps
    /// the last answer, and a folder never read shows as unavailable.
    fn finish_head(&mut self, cwd: &str, request: u64, answer: Option<Head>, now: Instant) -> bool {
        let Some(read) = self
            .heads
            .get_mut(cwd)
            .filter(|read| read.pending == Some(request))
        else {
            return false;
        };
        read.pending = None;
        read.read_at = Some(now);
        let head = match answer {
            Some(head) => head,
            None if read.head.is_some() => return false,
            None => Head::Unavailable,
        };
        if read.head.as_ref() == Some(&head) {
            return false;
        }
        read.head = Some(head);
        true
    }

    /// Starts a read of `cwd`, keeping what it shows until the answer.
    fn start_head(&mut self, cwd: String, request: u64) {
        self.heads.entry(cwd).or_default().pending = Some(request);
    }

    /// The read under way for `cwd`, if any.
    fn pending(&self, cwd: &str) -> Option<u64> {
        self.heads.get(cwd).and_then(|read| read.pending)
    }

    /// Starts the full read of the selected folder. Its last status stays
    /// until the answer, while another folder's is dropped, so a folder
    /// never shows another's changes.
    fn select(&mut self, cwd: String, run_ended: Option<String>, request: u64) {
        if self
            .status
            .as_ref()
            .is_some_and(|(folder, _)| *folder != cwd)
        {
            self.status = None;
        }
        self.start_head(cwd.clone(), request);
        self.selected = Some(Selected {
            cwd,
            run_ended,
            request,
            read: StatusRead::Pending,
        });
    }

    /// Forgets the selected folder and its status.
    fn deselect(&mut self) {
        self.selected = None;
        self.status = None;
    }

    /// Takes the full status `request` answered if it is the selected
    /// folder's read under way, and says whether it was. A failed read keeps
    /// the status shown.
    fn finish_status(&mut self, request: u64, answer: Option<VcsStatus>) -> bool {
        let Some(selected) = self
            .selected
            .as_mut()
            .filter(|selected| selected.request == request)
        else {
            return false;
        };
        match answer {
            Some(status) => {
                selected.read = StatusRead::Answered;
                self.status = Some((selected.cwd.clone(), status));
            }
            None => selected.read = StatusRead::Failed,
        }
        true
    }

    /// The full status shown for `cwd`, the selected folder: its last
    /// answer, while the checkout read since agrees with it.
    fn shown_status(&self, cwd: &str) -> Option<&VcsStatus> {
        self.selected
            .as_ref()
            .filter(|selected| selected.cwd == cwd)?;
        let (_, status) = self.status.as_ref().filter(|(folder, _)| folder == cwd)?;
        self.heads
            .get(cwd)
            .is_some_and(|read| read.head == Some(Head::from_status(status)))
            .then_some(status)
    }

    /// Why the status shown for `cwd` may be out of date, so that no Git
    /// action starts from it: a read under way or one that failed.
    fn unsettled(&self, cwd: &str) -> Option<Reason> {
        let read = self
            .selected
            .as_ref()
            .filter(|selected| selected.cwd == cwd)
            .map_or(StatusRead::Pending, |selected| selected.read);
        match read {
            StatusRead::Pending => Some(Reason::NoStatus),
            StatusRead::Failed => Some(Reason::ReadFailed),
            StatusRead::Answered => None,
        }
    }

    /// Whether `cwd` needs a new read: one never read always does, one read
    /// before as `reread` says, and none while a read is under way.
    fn wants_read(&self, cwd: &str, reread: Reread, now: Instant) -> bool {
        let Some(read) = self.heads.get(cwd) else {
            return true;
        };
        if read.pending.is_some() {
            return false;
        }
        match (reread, read.read_at) {
            (_, None) | (Reread::Always, _) => true,
            (Reread::Never, Some(_)) => false,
            (Reread::Stale, Some(at)) => now.saturating_duration_since(at) >= FRESH_FOR,
        }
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
            if reads
                .selected
                .as_ref()
                .is_some_and(|read| read.cwd == cwd && read.run_ended == run_ended)
            {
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
            .map_or(Checkout::Reading, HeadRead::checkout)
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
        let reads = &mut self.thread_git.reads;
        if let Some(request) = reads.pending(&cwd) {
            if priority
                && let Some(index) = reads.queued.iter().position(|(_, id)| *id == request)
                && let Some(read) = reads.queued.remove(index)
            {
                reads.queued.push_front(read);
            }
            return;
        }
        if !reads.wants_read(&cwd, reread, Instant::now()) {
            return;
        }
        let request = request_id();
        reads.start_head(cwd.clone(), request);
        if priority {
            reads.queued.push_front((cwd, request));
        } else {
            reads.queued.push_back((cwd, request));
        }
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
            if reads.pending(&cwd) == Some(request) {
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
        let answer = status.as_ref().map(Head::from_status);
        let is_selected = reads
            .selected
            .as_ref()
            .is_some_and(|selected| selected.cwd == cwd);
        let head_changed = reads.finish_head(&cwd, request, answer, Instant::now());
        let is_selected_response = reads.finish_status(request, status);
        // Only a checkout read can disagree with the full status: the full
        // read answers both at once, and one that failed is not read again
        // here, which would repeat it for as long as it fails. Meanwhile the
        // status shows nothing, since it disagrees with the branch.
        let status_disagrees = is_selected
            && !is_selected_response
            && reads.status.as_ref().is_some_and(|(folder, status)| {
                *folder == cwd
                    && reads.heads.get(&cwd).is_some_and(|read| {
                        read.head
                            .as_ref()
                            .is_some_and(|head| *head != Head::from_status(status))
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
    use std::time::{Duration, Instant};

    use tern_git::git_actions::Reason;
    use tern_protocol::vcs::VcsStatus;
    use tern_sidebar::hover_card::Checkout;

    use super::{FRESH_FOR, GitReads, Head, Reread};

    const CWD: &str = "/scratch/worktree";
    const OTHER: &str = "/scratch/other";

    /// A repository on `main` with `files` changed.
    fn status(files: bool) -> VcsStatus {
        VcsStatus {
            is_repo: true,
            ref_name: Some("main".into()),
            has_working_tree_changes: files,
            ..VcsStatus::default()
        }
    }

    /// Reads `cwd` as the selected folder and answers with `answer`.
    fn read_selected(reads: &mut GitReads, cwd: &str, request: u64, answer: Option<VcsStatus>) {
        reads.select(cwd.into(), None, request);
        let head = answer.as_ref().map(Head::from_status);
        reads.finish_head(cwd, request, head, Instant::now());
        reads.finish_status(request, answer);
    }

    #[test]
    fn a_reread_of_the_folder_keeps_its_status_but_holds_the_actions() {
        let mut reads = GitReads::default();
        reads.select(CWD.into(), None, 0);
        assert_eq!(reads.shown_status(CWD), None);
        assert_eq!(reads.unsettled(CWD), Some(Reason::NoStatus));
        read_selected(&mut reads, CWD, 0, Some(status(true)));
        assert_eq!(reads.unsettled(CWD), None);
        // A finished run or a return to the window reads it again.
        reads.select(CWD.into(), Some("run ended".into()), 1);
        assert_eq!(reads.shown_status(CWD), Some(&status(true)));
        assert_eq!(reads.unsettled(CWD), Some(Reason::NoStatus));
        reads.finish_head(
            CWD,
            1,
            Some(Head::from_status(&status(false))),
            Instant::now(),
        );
        assert!(reads.finish_status(1, Some(status(false))));
        assert_eq!(reads.shown_status(CWD), Some(&status(false)));
        assert_eq!(reads.unsettled(CWD), None);
    }

    #[test]
    fn another_folder_never_shows_the_last_ones_status() {
        let mut reads = GitReads::default();
        read_selected(&mut reads, CWD, 0, Some(status(true)));
        reads.select(OTHER.into(), None, 1);
        assert_eq!(reads.shown_status(OTHER), None);
        assert_eq!(reads.unsettled(OTHER), Some(Reason::NoStatus));
        // Going back reads it again from nothing.
        reads.select(CWD.into(), None, 2);
        assert_eq!(reads.shown_status(CWD), None);
        // A folder that is not the selected one has no settled status.
        assert_eq!(reads.unsettled(OTHER), Some(Reason::NoStatus));
    }

    #[test]
    fn only_the_selected_read_under_way_answers_the_status() {
        let mut reads = GitReads::default();
        read_selected(&mut reads, CWD, 0, Some(status(false)));
        reads.select(CWD.into(), None, 1);
        reads.select(CWD.into(), None, 2);
        assert!(!reads.finish_status(1, Some(status(true))));
        assert!(!reads.finish_status(0, Some(status(true))));
        assert_eq!(
            reads.status.as_ref().map(|(_, status)| status),
            Some(&status(false))
        );
        assert_eq!(reads.unsettled(CWD), Some(Reason::NoStatus));
    }

    #[test]
    fn a_failed_reread_keeps_the_status_and_still_holds_the_actions() {
        let mut reads = GitReads::default();
        read_selected(&mut reads, CWD, 0, Some(status(true)));
        read_selected(&mut reads, CWD, 1, None);
        assert_eq!(reads.shown_status(CWD), Some(&status(true)));
        assert_eq!(reads.unsettled(CWD), Some(Reason::ReadFailed));
        // A failed first read shows nothing to act on.
        read_selected(&mut reads, OTHER, 2, None);
        assert_eq!(reads.shown_status(OTHER), None);
        // The next read that answers settles it again.
        read_selected(&mut reads, OTHER, 3, Some(status(false)));
        assert_eq!(reads.unsettled(OTHER), None);
    }

    fn shown(reads: &GitReads) -> Checkout<'_> {
        reads.heads[CWD].checkout()
    }

    #[test]
    fn a_first_read_shows_checking_until_it_answers() {
        let mut reads = GitReads::default();
        let now = Instant::now();
        assert!(reads.wants_read(CWD, Reread::Never, now));
        reads.start_head(CWD.into(), 0);
        assert_eq!(shown(&reads), Checkout::Reading);
        assert!(reads.finish_head(CWD, 0, Some(Head::Branch("main".into())), now));
        assert_eq!(shown(&reads), Checkout::Branch("main"));
    }

    #[test]
    fn a_reread_keeps_the_known_branch_until_a_different_answer_replaces_it() {
        let mut reads = GitReads::default();
        let now = Instant::now();
        reads.start_head(CWD.into(), 0);
        reads.finish_head(CWD, 0, Some(Head::Branch("main".into())), now);
        reads.start_head(CWD.into(), 1);
        assert_eq!(shown(&reads), Checkout::Branch("main"));
        // The same answer changes nothing, so nothing repaints.
        assert!(!reads.finish_head(CWD, 1, Some(Head::Branch("main".into())), now));
        reads.start_head(CWD.into(), 2);
        assert!(reads.finish_head(CWD, 2, Some(Head::Branch("feat/a".into())), now));
        assert_eq!(shown(&reads), Checkout::Branch("feat/a"));
    }

    #[test]
    fn only_the_read_under_way_is_taken() {
        let mut reads = GitReads::default();
        let now = Instant::now();
        reads.start_head(CWD.into(), 0);
        reads.start_head(CWD.into(), 1);
        assert!(!reads.finish_head(CWD, 0, Some(Head::Detached), now));
        assert_eq!(shown(&reads), Checkout::Reading);
        assert!(reads.finish_head(CWD, 1, Some(Head::Branch("main".into())), now));
        assert!(!reads.finish_head(CWD, 1, Some(Head::Detached), now));
        assert_eq!(shown(&reads), Checkout::Branch("main"));
    }

    #[test]
    fn a_failed_read_keeps_the_known_branch_and_ends_checking_otherwise() {
        let mut reads = GitReads::default();
        let now = Instant::now();
        reads.start_head(CWD.into(), 0);
        assert!(reads.finish_head(CWD, 0, None, now));
        assert_eq!(shown(&reads), Checkout::Unavailable);
        reads.start_head(CWD.into(), 1);
        reads.finish_head(CWD, 1, Some(Head::Branch("main".into())), now);
        reads.start_head(CWD.into(), 2);
        assert!(!reads.finish_head(CWD, 2, None, now));
        assert_eq!(shown(&reads), Checkout::Branch("main"));
        assert_eq!(reads.pending(CWD), None);
    }

    #[test]
    fn a_fresh_answer_starts_no_read_until_it_goes_stale_or_a_refresh_asks() {
        let mut reads = GitReads::default();
        let now = Instant::now();
        reads.start_head(CWD.into(), 0);
        for reread in [Reread::Never, Reread::Stale, Reread::Always] {
            assert!(
                !reads.wants_read(CWD, reread, now),
                "{reread:?} while reading"
            );
        }
        reads.finish_head(CWD, 0, Some(Head::Branch("main".into())), now);
        let soon = now + FRESH_FOR - Duration::from_secs(1);
        assert!(!reads.wants_read(CWD, Reread::Stale, soon));
        assert!(!reads.wants_read(CWD, Reread::Never, now + FRESH_FOR));
        assert!(reads.wants_read(CWD, Reread::Stale, now + FRESH_FOR));
        assert!(reads.wants_read(CWD, Reread::Always, now));
    }
}
