//! The stashes of the folder the thread on screen works in. The server offers no
//! call for them, so the window runs `git` on this computer, which it can only for a
//! server that runs here.

use tern_connections::folders::{self, Picker};
use tern_core::panel::{PanelTab, ToolTab};
use tern_core::{Answer, Asked, Ticket};
use tern_git::stash::{self, Context, Done, Failure, Op, Stash};
use tern_protocol::ids::ThreadId;

use super::super::{Effect, Out, Request, Slot, State};
use super::GitEffect;

/// How a command on the stashes ended.
type Ended = Result<Done, Failure>;

/// What becomes of them.
pub enum StashChange {
    /// The user opens Source Control, for which they are read again.
    Opened,
    /// The user has all of it read again.
    Refreshed,
    /// `git` answered [`StashRequest::List`]. There is no list without a `git`.
    Listed(Answer<Option<Vec<Stash>>>),
    /// The user asks for this. It says itself where, as they may have confirmed it after
    /// the window went elsewhere: what the dialog names is what they mean.
    Run { at: StashPlace, op: Op },
    /// `git` answered [`StashRequest::Run`].
    Ran(Answer<Ended>),
    /// The changes of this one show in the Changes tab on screen.
    ChangesShow { oid: String },
    /// The Changes tab of this panel went back to what the thread changed.
    ChangesLeft(Slot),
    /// `git` answered [`StashRequest::ReadChanges`].
    ChangesRead(Answer<String>),
}

/// Where a command on the stashes runs, and whose panel says how it went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashPlace {
    thread: ThreadId,
    folder: String,
}

/// What the state asks the `git` of this computer.
pub enum StashRequest {
    List {
        folder: String,
        ticket: Ticket<Option<Vec<Stash>>>,
    },
    /// It goes on to its end also once nobody waits for that.
    Run {
        folder: String,
        op: Op,
        ticket: Ticket<Ended>,
    },
    /// The changes a stash holds, as a patch.
    ReadChanges {
        folder: String,
        oid: String,
        ticket: Ticket<String>,
    },
}

/// What is known of them, while the window works on the server. Threads in one folder
/// share it.
pub(in super::super) struct Stashes {
    shown: stash::Stashes,
    /// Whether their folder is another one since the state last looked whether they show.
    is_other_folder: bool,
    /// Whether other rows, or another place, may have them show now.
    may_show: bool,
    list: Option<Asked<Option<Vec<Stash>>>>,
    /// The command under way, one at a time.
    run: Option<Run>,
    /// The stash whose changes are read, by its commit.
    changes: Option<(Asked<String>, String)>,
}

struct Run {
    asked: Asked<Ended>,
    at: StashPlace,
    op: Op,
}

impl Stashes {
    pub(in super::super) fn none() -> Self {
        Self {
            shown: stash::Stashes::default(),
            is_other_folder: false,
            may_show: false,
            list: None,
            run: None,
            changes: None,
        }
    }
}

impl State {
    pub(super) fn change_stashes(&mut self, change: StashChange) -> Out {
        let mut out = Out::nothing();
        match change {
            StashChange::Opened => self.read_stashes(&mut out),
            StashChange::Refreshed => {
                self.on_screen.stashes_mut().shown.clear_report();
                self.read_stashes(&mut out);
                self.reread_git();
            }
            StashChange::Listed(answer) => {
                let stashes = self.on_screen.stashes_mut();
                let Some(list) = stashes.list.as_ref().and_then(|asked| asked.open(answer)) else {
                    return out;
                };
                stashes.list = None;
                match list.transpose() {
                    Some(list) => {
                        stashes.shown.finish_read(list);
                        out.effects.push(Effect::Git(GitEffect::StashesListed));
                    }
                    None => stashes.shown.forget_list(),
                }
            }
            StashChange::Run { at, op } => self.run_stash(at, op, &mut out),
            StashChange::Ran(answer) => self.stash_ran(answer, &mut out),
            StashChange::ChangesShow { oid } => {
                if let Some(folder) = self.selected_folder().map(str::to_owned) {
                    let panel = self.on_screen.panels_mut().shown_mut();
                    panel.show_stash_of(Some(folder.clone()));
                    let (asked, ticket) = Asked::new();
                    self.on_screen.stashes_mut().changes = Some((asked, oid.clone()));
                    let request = StashRequest::ReadChanges {
                        folder,
                        oid,
                        ticket,
                    };
                    out.requests.push(Request::Stash(request));
                }
            }
            StashChange::ChangesLeft(slot) => {
                // One that is gone shows none.
                if let Some(panel) = self.panel_mut(slot) {
                    panel.show_stash_of(None);
                }
            }
            StashChange::ChangesRead(answer) => {
                let asked = &mut self.on_screen.stashes_mut().changes;
                let changes = asked.as_ref().and_then(|(asked, _)| asked.open(answer));
                if let Some(changes) = changes
                    && let Some((_, oid)) = asked.take()
                {
                    let read = GitEffect::StashChanges { oid, changes };
                    out.effects.push(Effect::Git(read));
                }
            }
        }
        out
    }

    /// Has the stashes be those of the folder on screen. What was read of another one
    /// goes, and its read ends.
    pub(in super::super) fn follow_stashes(&mut self) {
        let folder = self.selected_folder();
        if folder == self.on_screen.stashes().shown.folder() {
            return;
        }
        let folder = folder.map(str::to_owned);
        let stashes = self.on_screen.stashes_mut();
        stashes.shown.follow(folder);
        stashes.is_other_folder = true;
        stashes.list = None;
    }

    /// Notes that other rows or another place may have the stashes show.
    pub(in super::super) fn note_stashes_may_show(&mut self) {
        self.on_screen.stashes_mut().may_show = true;
    }

    /// Reads the stashes where they show now and are of another folder, or were not read
    /// yet. A thread that shows the changes of one keeps them until its folder is another.
    pub(in super::super) fn look_at_stashes(&mut self, out: &mut Out) {
        if !std::mem::take(&mut self.on_screen.stashes_mut().may_show) {
            return;
        }
        let folder = self.selected_folder().map(str::to_owned);
        let panel = self.on_screen.panels_mut().shown_mut();
        if panel.stash_folder().is_some() && panel.stash_folder() != folder.as_deref() {
            panel.show_stash_of(None);
            let leave = GitEffect::LeaveStash(panel.slot());
            out.effects.push(Effect::Git(leave));
        }
        let tab = PanelTab::Tool(ToolTab::SourceControl);
        let has_tab = panel.tabs().contains(&tab);
        let shows_changes = panel.stash_folder().is_some();
        let stashes = self.on_screen.stashes_mut();
        let is_other_folder = std::mem::take(&mut stashes.is_other_folder);
        // An agent may have opened the tab of a thread in the same folder while another
        // showed, with nothing read yet.
        let is_unread = stashes.shown.list().is_none() && stashes.list.is_none();
        if (is_other_folder && (has_tab || shows_changes)) || (is_unread && has_tab) {
            self.read_stashes(out);
        }
    }

    fn read_stashes(&mut self, out: &mut Out) {
        let folder = self.selected_folder().map(str::to_owned);
        let is_here = self.is_on_this_computer();
        let stashes = self.on_screen.stashes_mut();
        let Some(folder) = folder.filter(|_| is_here) else {
            stashes.list = None;
            stashes.shown.forget_list();
            return;
        };
        let (asked, ticket) = Asked::new();
        stashes.list = Some(asked);
        let request = StashRequest::List { folder, ticket };
        out.requests.push(Request::Stash(request));
    }

    fn run_stash(&mut self, at: StashPlace, op: Op, out: &mut Out) {
        let shows = self.selected_folder() == Some(&at.folder);
        let context = self.stash_context(true);
        let is_blocked = match &op {
            // Only of the folder on screen it is known what it has. `git` says what it
            // finds in another.
            _ if !shows => context.busy,
            Op::Push { .. } => context.push_blocked().is_some(),
            Op::Entry(..) => context.entries_blocked().is_some(),
        };
        if is_blocked {
            return;
        }
        let (asked, ticket) = Asked::new();
        let request = StashRequest::Run {
            folder: at.folder.clone(),
            op: op.clone(),
            ticket,
        };
        out.requests.push(Request::Stash(request));
        let stashes = self.on_screen.stashes_mut();
        stashes.shown.start(op.clone());
        stashes.run = Some(Run { asked, at, op });
    }

    /// Takes in how a command ended, and reads again what it moved. It is said in the
    /// panel of its thread, if that is still there.
    fn stash_ran(&mut self, answer: Answer<Ended>, out: &mut Out) {
        let stashes = self.on_screen.stashes_mut();
        let Some(result) = stashes.run.as_ref().and_then(|run| run.asked.open(answer)) else {
            return;
        };
        let Some(Run { at, op, .. }) = stashes.run.take() else {
            return;
        };
        stashes.shown.end();
        if self.folder_of(&at.thread).is_none() {
            return;
        }
        let result = result.unwrap_or_else(|reason| Err(Failure::Other(reason)));
        let StashPlace { thread, folder } = at;
        let stashes = self.on_screen.stashes_mut();
        stashes.shown.set_report(folder, op.clone(), result.clone());
        // Which stash the thread's Changes tab shows is for the window to look at.
        let followup = stash::followup(&op, &result, None);
        if followup.refresh_status {
            self.reread_git();
        }
        if followup.reload_list {
            self.read_stashes(out);
        }
        let ended = StashEnded { thread, op, result };
        let ended = GitEffect::StashEnded(Box::new(ended));
        out.effects.push(Effect::Git(ended));
    }

    /// Whether the server on screen runs on this computer, so that the folders it names
    /// are here.
    pub fn is_on_this_computer(&self) -> bool {
        let server = self.servers.active_key();
        server.is_some_and(|key| folders::picker(key.origin()) == Picker::Finder)
    }

    /// Where a command on the stashes shown goes.
    pub fn stash_place(&self) -> Option<StashPlace> {
        let thread = self.selected()?;
        Some(StashPlace {
            thread: thread.clone(),
            folder: self.folder_of(thread)?.to_owned(),
        })
    }

    /// What decides whether they can be listed, acted on and added to. `git_found` says
    /// whether this computer has a `git`.
    pub fn stash_context(&self, git_found: bool) -> Context<'_> {
        let folder = self.selected_folder();
        Context {
            local: self.is_on_this_computer(),
            git_found,
            status: self.git_status(),
            unsettled: folder.and_then(|folder| self.git_unsettled(folder)),
            busy: self.stashes().running().is_some(),
        }
    }

    /// The stashes of the folder on screen, the command that runs on some and what the
    /// last one came to.
    pub fn stashes(&self) -> &stash::Stashes {
        &self.on_screen.stashes().shown
    }

    /// Whether they are being read.
    pub fn reads_stashes(&self) -> bool {
        self.on_screen.stashes().list.is_some()
    }
}

/// How a command on the stashes ended, for the panel of its thread.
#[derive(Debug)]
pub struct StashEnded {
    pub thread: ThreadId,
    pub op: Op,
    pub result: Ended,
}
