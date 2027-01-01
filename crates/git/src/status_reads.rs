//! The Git status reads of the thread on screen and the checkouts the
//! sidebar and the pages show: which folder is read, which answer is taken,
//! and what each folder shows while it is read again. The window's state
//! owns them, asks the server and hands each answer back.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tern_core::{Instant, Unique};
use tern_protocol::vcs::VcsStatus;

use crate::git_actions::Reason;

/// How many checkout reads run at once.
const LOCAL_READS: usize = 4;

/// How long a branch read stays fresh. Within it, a hover or a page that
/// shows branches reuses the answer; a branch changed outside tern in that
/// time shows once the window comes back to the front, which always reads.
const FRESH_FOR: Duration = Duration::from_secs(15);

/// Which folders a branch read covers among those read before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reread {
    /// Only folders never read.
    Never,
    /// Also folders whose answer is older than [`FRESH_FOR`].
    Stale,
    /// Every folder, as after work outside tern.
    Always,
}

/// The id of a new read, which its answer carries back.
pub fn request_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
pub struct GitReads {
    selected: Option<Selected>,
    /// The last full status of the selected folder, with that folder. It
    /// stays on screen while the folder is read again, so a reread changes
    /// nothing until it answers.
    status: Option<(String, VcsStatus)>,
    heads: HashMap<String, HeadRead>,
    /// Another one each time a folder shows something else as checked out.
    heads_as_of: Option<Unique>,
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

/// What a folder has checked out.
#[derive(Debug, PartialEq, Eq)]
pub enum Head {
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
}

/// What an answer that was taken changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answered {
    /// What the folder shows as checked out changed.
    pub head_changed: bool,
    /// A checkout read disagrees with the selected folder's full status,
    /// which is to be read again.
    pub status_disagrees: bool,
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
        self.heads_as_of = Some(Unique::fresh());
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

    /// Another value each time [`Self::head`] gives something else for a folder.
    pub fn heads_as_of(&self) -> Option<Unique> {
        self.heads_as_of
    }

    /// What `cwd` shows as checked out: its last answer, `None` before the
    /// first one or when it was never read.
    pub fn head(&self, cwd: &str) -> Option<&Head> {
        self.heads.get(cwd).and_then(|read| read.head.as_ref())
    }

    /// Whether the selected folder is `cwd`, read since the run that ended
    /// at `run_ended`.
    pub fn is_selected(&self, cwd: &str, run_ended: &Option<String>) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|read| read.cwd == cwd && read.run_ended == *run_ended)
    }

    /// Starts the full read of the selected folder. Its last status stays
    /// until the answer, while another folder's is dropped, so a folder
    /// never shows another's changes.
    pub fn select(&mut self, cwd: String, run_ended: Option<String>, request: u64) {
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
    pub fn deselect(&mut self) {
        self.selected = None;
        self.status = None;
    }

    /// Forgets which folder is selected but keeps its status, so the next
    /// selection reads it again.
    pub fn unselect(&mut self) {
        self.selected = None;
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
    pub fn shown_status(&self, cwd: &str) -> Option<&VcsStatus> {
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
    pub fn unsettled(&self, cwd: &str) -> Option<Reason> {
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

    /// Queues a checkout read of `cwd` when `reread` asks for one, first in
    /// line with `priority`. A folder already read moves first in line with
    /// `priority`. Starting it changes nothing on screen, since the folder
    /// keeps its last answer meanwhile.
    pub fn queue(&mut self, cwd: String, priority: bool, reread: Reread, now: Instant) {
        if let Some(request) = self.pending(&cwd) {
            if priority
                && let Some(index) = self.queued.iter().position(|(_, id)| *id == request)
                && let Some(read) = self.queued.remove(index)
            {
                self.queued.push_front(read);
            }
            return;
        }
        if !self.wants_read(&cwd, reread, now) {
            return;
        }
        let request = request_id();
        self.start_head(cwd.clone(), request);
        if priority {
            self.queued.push_front((cwd, request));
        } else {
            self.queued.push_back((cwd, request));
        }
    }

    /// The next queued checkout read to start, while fewer than
    /// [`LOCAL_READS`] run. One the folder no longer waits for is dropped.
    pub fn next_local_read(&mut self) -> Option<(String, u64)> {
        while self.local_running.len() < LOCAL_READS {
            let (cwd, request) = self.queued.pop_front()?;
            if self.pending(&cwd) == Some(request) {
                self.local_running.insert(request);
                return Some((cwd, request));
            }
        }
        None
    }

    /// Takes the answer the server gave `request` for `cwd`, a checkout
    /// read with `local_only`, else a full read. `None` when it is a
    /// checkout read that no longer runs, which changes nothing.
    pub fn receive(
        &mut self,
        cwd: &str,
        request: u64,
        local_only: bool,
        status: Option<VcsStatus>,
        now: Instant,
    ) -> Option<Answered> {
        if local_only && !self.local_running.remove(&request) {
            return None;
        }
        let answer = status.as_ref().map(Head::from_status);
        let is_selected = self
            .selected
            .as_ref()
            .is_some_and(|selected| selected.cwd == cwd);
        let head_changed = self.finish_head(cwd, request, answer, now);
        let is_selected_response = self.finish_status(request, status);
        // Only a checkout read can disagree with the full status: the full
        // read answers both at once, and one that failed is not read again
        // here, which would repeat it for as long as it fails. Meanwhile the
        // status shows nothing, since it disagrees with the branch.
        let status_disagrees = is_selected
            && !is_selected_response
            && self.status.as_ref().is_some_and(|(folder, status)| {
                *folder == cwd
                    && self.heads.get(cwd).is_some_and(|read| {
                        read.head
                            .as_ref()
                            .is_some_and(|head| *head != Head::from_status(status))
                    })
            });
        Some(Answered {
            head_changed,
            status_disagrees,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tern_core::Instant;
    use tern_protocol::vcs::VcsStatus;

    use super::{FRESH_FOR, GitReads, Head, Reread};
    use crate::git_actions::Reason;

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

    fn branch(name: &str) -> Option<Head> {
        Some(Head::Branch(name.into()))
    }

    #[test]
    fn a_first_read_shows_checking_until_it_answers() {
        let mut reads = GitReads::default();
        let now = Instant::now();
        assert!(reads.wants_read(CWD, Reread::Never, now));
        reads.start_head(CWD.into(), 0);
        assert_eq!(reads.head(CWD), None);
        assert!(reads.finish_head(CWD, 0, branch("main"), now));
        assert_eq!(reads.head(CWD), branch("main").as_ref());
    }

    #[test]
    fn a_reread_keeps_the_known_branch_until_a_different_answer_replaces_it() {
        let mut reads = GitReads::default();
        let now = Instant::now();
        reads.start_head(CWD.into(), 0);
        reads.finish_head(CWD, 0, branch("main"), now);
        reads.start_head(CWD.into(), 1);
        assert_eq!(reads.head(CWD), branch("main").as_ref());
        // The same answer changes nothing, so nothing repaints.
        assert!(!reads.finish_head(CWD, 1, branch("main"), now));
        reads.start_head(CWD.into(), 2);
        assert!(reads.finish_head(CWD, 2, branch("feat/a"), now));
        assert_eq!(reads.head(CWD), branch("feat/a").as_ref());
    }

    #[test]
    fn only_the_read_under_way_is_taken() {
        let mut reads = GitReads::default();
        let now = Instant::now();
        reads.start_head(CWD.into(), 0);
        reads.start_head(CWD.into(), 1);
        assert!(!reads.finish_head(CWD, 0, Some(Head::Detached), now));
        assert_eq!(reads.head(CWD), None);
        assert!(reads.finish_head(CWD, 1, branch("main"), now));
        assert!(!reads.finish_head(CWD, 1, Some(Head::Detached), now));
        assert_eq!(reads.head(CWD), branch("main").as_ref());
    }

    #[test]
    fn a_failed_read_keeps_the_known_branch_and_ends_checking_otherwise() {
        let mut reads = GitReads::default();
        let now = Instant::now();
        reads.start_head(CWD.into(), 0);
        assert!(reads.finish_head(CWD, 0, None, now));
        assert_eq!(reads.head(CWD), Some(&Head::Unavailable));
        reads.start_head(CWD.into(), 1);
        reads.finish_head(CWD, 1, branch("main"), now);
        reads.start_head(CWD.into(), 2);
        assert!(!reads.finish_head(CWD, 2, None, now));
        assert_eq!(reads.head(CWD), branch("main").as_ref());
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
        reads.finish_head(CWD, 0, branch("main"), now);
        let soon = now + FRESH_FOR - Duration::from_secs(1);
        assert!(!reads.wants_read(CWD, Reread::Stale, soon));
        assert!(!reads.wants_read(CWD, Reread::Never, now + FRESH_FOR));
        assert!(reads.wants_read(CWD, Reread::Stale, now + FRESH_FOR));
        assert!(reads.wants_read(CWD, Reread::Always, now));
    }
}
