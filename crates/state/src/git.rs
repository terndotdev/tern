//! What the window knows of Git on the server on screen: the status of the folder
//! the thread there works in, the branches its other threads are on, the action the
//! user runs, the stashes of that folder, and where a new thread works.

use std::collections::HashSet;

use tern_core::menus::thread_folder;
use tern_core::{Answer, Instant, Ticket};
use tern_git::branches::Refs;
use tern_git::git_actions::{Failed, Reason};
use tern_git::status_reads::{Head, Reread, request_id};
use tern_protocol::git::{ActionProgressEvent, RunStackedActionInput, StackedAction};
use tern_protocol::ids::ThreadId;
use tern_protocol::vcs::VcsStatus;

use super::on_link::OnLink;
use super::server::Touched;
use super::{Effect, Layer, Out, Request, Server, Slot, State};

mod actions;
mod draft;
mod stashes;

pub(super) use actions::Running;
pub use actions::{GitAction, GitConfirm};
pub(super) use draft::NewThread;
pub use draft::{DraftAsk, DraftChange};
pub(super) use stashes::Stashes;
pub use stashes::{StashChange, StashEnded, StashPlace, StashRequest};

/// What becomes of it.
pub enum GitChange {
    /// The branch this thread is on is about to show.
    BranchShows(ThreadId),
    /// So are those of many threads.
    BranchesShow {
        of: Threads,
        reread: Reread,
    },
    /// The server answered [`GitRequest::ReadStatus`], or could not.
    StatusRead {
        request: u64,
        folder: String,
        branch_alone: bool,
        status: Option<VcsStatus>,
    },
    /// The user confirmed this in the dialog that [`GitEffect::Confirm`] opened. It
    /// says itself where it is for.
    Run(GitAction),
    /// The server answered [`GitRequest::CheckBranch`], or can no longer.
    BranchChecked(Answer<VcsStatus>),
    /// The action that runs came this far.
    Stepped(ActionProgressEvent),
    /// The server says no more of this action, with the reason if it refused it.
    StreamEnded {
        action: String,
        error: Option<String>,
    },
    Stashes(StashChange),
    Draft(DraftChange),
}

/// What the user asks of the folder of the thread on screen, or of the new thread there.
pub enum GitAsk {
    /// To run this. `label` is what the control calls it, which the button that
    /// confirms it says too.
    Run {
        kind: StackedAction,
        label: &'static str,
    },
    /// Why nothing starts, by a click where nothing does.
    Explain(Reason),
    Draft(DraftAsk),
}

/// The threads of the server on screen whose branches show somewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Threads {
    All,
    /// Those with a worktree of their own.
    InWorktrees,
}

/// What the state asks a server about Git.
pub enum GitRequest {
    /// The status of a folder, or the branch it is on alone, for which the server
    /// asks no remote.
    ReadStatus {
        request: u64,
        folder: String,
        branch_alone: bool,
    },
    /// Which branch a folder is on, right before an action there.
    CheckBranch {
        folder: String,
        ticket: Ticket<VcsStatus>,
    },
    Run(Box<RunStackedActionInput>),
    /// The branches of a folder.
    ReadRefs {
        folder: String,
        ticket: Ticket<Refs>,
    },
    /// To check a branch out. How that went comes as [`DraftChange::CheckedOut`], as for
    /// the next.
    CheckOut {
        folder: String,
        branch: String,
    },
    /// To make a branch and check it out.
    CreateBranch {
        folder: String,
        branch: String,
    },
}

/// What of Git the window does once.
#[derive(Debug)]
pub enum GitEffect {
    /// A folder is on another branch than the rows show.
    BranchMoved,
    /// The user has to confirm an action first.
    Confirm(Box<GitConfirm>),
    /// The user hears why nothing starts.
    Explain(Reason),
    /// An action does not run, as its folder is not on the branch it was for, or that
    /// could not be read.
    CheckoutChanged,
    Failed(Failed),
    /// The Changes tab of this panel shows a stash of another folder than its thread works
    /// in now, so it goes back to what the thread changed.
    LeaveStash(Slot),
    /// The stashes were read. One whose changes show may be gone.
    StashesListed,
    /// The changes of the stash `oid` were read, or why they could not be.
    StashChanges {
        oid: String,
        changes: Result<String, String>,
    },
    StashEnded(Box<StashEnded>),
    /// A branch could not be checked out for a new thread.
    CheckoutFailed(String),
}

impl State {
    pub(super) fn change_git(&mut self, change: GitChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        match change {
            GitChange::BranchShows(thread) => {
                let folder = self.folder_of(&thread).map(str::to_owned);
                self.read_branches(folder, true, Reread::Stale, now, &mut out);
            }
            GitChange::BranchesShow { of, reread } => {
                let folders = self.folders_of(of);
                self.read_branches(folders, false, reread, now, &mut out);
            }
            GitChange::StatusRead {
                request,
                folder,
                branch_alone,
                status,
            } => {
                let Some(link) = self.on_screen.on_link_mut() else {
                    return out;
                };
                let reads = link.git_mut();
                let Some(answered) = reads.receive(&folder, request, branch_alone, status, now)
                else {
                    return out;
                };
                if answered.status_disagrees {
                    // What it allows is of another branch.
                    self.reread_git();
                }
                if answered.head_changed {
                    out.effects.push(Effect::Git(GitEffect::BranchMoved));
                }
                self.ask_branches(&mut out);
            }
            GitChange::Run(action) => self.check_branch(action, &mut out),
            GitChange::BranchChecked(answer) => self.branch_checked(answer, &mut out),
            GitChange::Stepped(step) => self.action_stepped(step, now, &mut out),
            GitChange::StreamEnded { action, error } => {
                self.action_stream_ended(&action, error, now, &mut out);
            }
            GitChange::Stashes(change) => return self.change_stashes(change),
            GitChange::Draft(change) => return self.change_draft(change),
        }
        out
    }

    pub(super) fn ask_of_git(&mut self, ask: GitAsk) -> Out {
        let mut out = Out::nothing();
        match ask {
            GitAsk::Run { kind, label } => self.start_action(kind, label, &mut out),
            GitAsk::Explain(reason) => self.explain(reason, &mut out),
            GitAsk::Draft(ask) => return self.ask_of_draft(ask),
        }
        out
    }

    /// Has [`Self::follow_git`] read the status of the thread on screen again, though
    /// its folder and the end of its last run are the same. What is known shows until
    /// the answer.
    pub(super) fn reread_git(&mut self) {
        if let Some(link) = self.on_screen.on_link_mut() {
            link.git_mut().unselect();
        }
    }

    /// Has [`OnLink`] be of the connection to the server on screen, if that is up.
    pub(super) fn follow_link(&mut self) {
        let connected = self.servers.active().filter(|server| server.is_connected());
        let connected = connected.map(Server::id);
        if connected != self.on_screen.on_link().map(OnLink::server) {
            self.on_screen.link(connected.map(OnLink::new));
        }
    }

    /// Asks for the status that the thread on screen calls for: that of its folder, as
    /// of the end of its last run. No other place asks for one.
    pub(super) fn follow_git(&mut self, out: &mut Out) {
        let shown = self.selected_thread().zip(self.servers.active());
        let target = shown.and_then(|(thread, server)| {
            let folder = thread_folder(thread, &server.shell().projects)?;
            Some((folder, &thread.latest_run_completed_at))
        });
        let is_read = |link: &OnLink| {
            target.is_some_and(|(folder, run_ended)| link.git().is_selected(folder, run_ended))
        };
        if self.on_screen.on_link().is_none_or(is_read) {
            return;
        }
        let target = target.map(|(folder, run_ended)| (folder.to_owned(), run_ended.clone()));
        let Some(link) = self.on_screen.on_link_mut() else {
            return;
        };
        let server = link.server();
        let reads = link.git_mut();
        let Some((folder, run_ended)) = target else {
            reads.deselect();
            return;
        };
        let request = request_id();
        reads.select(folder.clone(), run_ended, request);
        let request = GitRequest::ReadStatus {
            request,
            folder,
            branch_alone: false,
        };
        out.requests.push(Request::Git { server, request });
    }

    /// The folder that `thread` of the server on screen works in.
    pub(super) fn folder_of(&self, thread: &ThreadId) -> Option<&str> {
        let shell = self.servers.active()?.shell();
        thread_folder(self.row(thread)?, &shell.projects)
    }

    /// The folder that the thread on screen works in.
    pub(super) fn selected_folder(&self) -> Option<&str> {
        self.folder_of(self.selected()?)
    }

    fn folders_of(&self, threads: Threads) -> HashSet<String> {
        let shell = self.servers.active().map(Server::shell);
        let folders = shell.into_iter().flat_map(|shell| {
            let rows = shell.threads.iter();
            let rows = rows.filter(|row| row.deleted_at.is_none() && row.archived_at.is_none());
            rows.filter_map(move |row| match threads {
                Threads::All => thread_folder(row, &shell.projects),
                Threads::InWorktrees => row.worktree_path.as_deref(),
            })
        });
        folders.map(str::to_owned).collect()
    }

    /// Has the branches of `folders` read where `reread` calls for it, `first` before
    /// those that wait. What they show stays until the answers.
    fn read_branches(
        &mut self,
        folders: impl IntoIterator<Item = String>,
        first: bool,
        reread: Reread,
        now: Instant,
        out: &mut Out,
    ) {
        if let Some(link) = self.on_screen.on_link_mut() {
            for folder in folders {
                link.git_mut().queue(folder, first, reread, now);
            }
        }
        self.ask_branches(out);
    }

    /// Whether the sidebar shows the branches of folders that were not asked for yet.
    pub(super) fn listed_branches_lag(&self) -> bool {
        let (Some(link), Some(server)) = (self.on_screen.on_link(), self.servers.active()) else {
            return false;
        };
        self.lists_branches() && !(link.lists_branches() && server.unread_rows().is_none())
    }

    fn lists_branches(&self) -> bool {
        let shows = self.sidebar_prefs().settings.shows_branches();
        shows && !self.sidebar_hidden() && !self.is_open(Layer::Settings)
    }

    /// Asks for the branches that the sidebar shows, where a folder of them was never read.
    pub(super) fn read_listed_branches(&mut self, now: Instant, out: &mut Out) {
        if !self.listed_branches_lag() {
            return;
        }
        let (Some(link), Some(server)) = (self.on_screen.on_link_mut(), self.servers.active_mut())
        else {
            return;
        };
        let touched = server.take_unread_rows();
        let all = !link.lists_branches();
        link.list_branches();
        let folders = match touched {
            Touched::Threads(threads) if !all => {
                let folders = threads.iter().filter_map(|thread| self.folder_of(thread));
                folders.map(str::to_owned).collect()
            }
            Touched::Threads(_) | Touched::All => self.folders_of(Threads::All),
        };
        self.read_branches(folders, false, Reread::Never, now, out);
    }

    /// Asks for the branches that wait, as many as may be read at once.
    fn ask_branches(&mut self, out: &mut Out) {
        let Some(link) = self.on_screen.on_link_mut() else {
            return;
        };
        let server = link.server();
        while let Some((folder, request)) = link.git_mut().next_local_read() {
            let request = GitRequest::ReadStatus {
                request,
                folder,
                branch_alone: true,
            };
            out.requests.push(Request::Git { server, request });
        }
    }

    /// The status of the folder that the thread on screen works in, as it was read
    /// last. Whether an action may start from it, [`Self::git_unsettled`] says.
    pub fn git_status(&self) -> Option<&VcsStatus> {
        self.git_status_of(self.selected_folder()?)
    }

    /// The status of `folder`. Only that of the thread on screen has one.
    pub fn git_status_of(&self, folder: &str) -> Option<&VcsStatus> {
        self.on_screen.on_link()?.git().shown_status(folder)
    }

    /// Why the status shown for `folder` may be out of date, if it may: no action
    /// starts from it then.
    pub fn git_unsettled(&self, folder: &str) -> Option<Reason> {
        match self.on_screen.on_link() {
            Some(link) => link.git().unsettled(folder),
            None => Some(Reason::NoStatus),
        }
    }

    /// What `folder` has checked out, once that was read over this connection.
    pub(super) fn git_head(&self, folder: &str) -> Option<&Head> {
        self.on_screen.on_link()?.git().head(folder)
    }
}
