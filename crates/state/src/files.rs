//! What the server on screen is asked of its files: to read one for a panel, and to search
//! the text of them all. The window has the text that comes, and hears here who it is for.
//! The notice that a file could not open is here as well, wherever that was to come from.

use std::time::{Duration, Instant};

use tern_core::Unique;
use tern_core::panel::owners::Owner;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::project::SearchContentsInput;

use super::{Out, Reply, Request, Server, Slot, State};

/// How long the notice that a file could not open stays before it goes on its own.
pub(super) const NOTICE_FOR: Duration = Duration::from_secs(8);

/// A file that could not open, and why.
#[derive(Debug, PartialEq, Eq)]
pub struct FileNotice {
    pub path: String,
    pub reason: String,
    until: Instant,
}

impl FileNotice {
    pub(super) fn until(&self) -> Instant {
        self.until
    }
}

/// A file on its way to a panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileAsked {
    pub cwd: String,
    pub path: String,
    /// The line to show, which a link can name.
    pub line: Option<u32>,
}

/// What the server on screen was asked of its files and has not answered.
pub(super) struct FilesAsked {
    /// Each with whose panel it is for, wherever the user is by then.
    reads: Vec<(Owner, FileAsked)>,
    /// The text search that runs, of which a server has one at a time.
    search: Option<Search>,
}

struct Search {
    number: Unique,
    /// The panel whose Search tab asked, and that tab's own number for it.
    slot: Slot,
    ticket: u64,
}

impl FilesAsked {
    pub(super) fn none() -> Self {
        Self {
            reads: Vec::new(),
            search: None,
        }
    }

    /// The new thread of `project` became `thread`, which gets what that asked for.
    pub(super) fn start(&mut self, project: &ProjectId, thread: &ThreadId) {
        for (owner, _) in &mut self.reads {
            if matches!(owner, Owner::Draft(draft) if draft == project) {
                *owner = Owner::Thread(thread.clone());
            }
        }
    }
}

/// What becomes of what is asked of the files.
pub enum FileChange {
    /// This one is to open in `owner`'s panel, whichever shows as it comes.
    Ask { owner: Owner, file: FileAsked },
    /// The server on screen read this one, or could not. [`Reply::ReadFor`] says for whom.
    Came(FileAsked),
    /// This one could not open.
    Refused { path: String, reason: String },
    /// The user put the notice of that away, or it is of no use any more.
    NoticeGone,
    /// The Search tab of a panel searches for this, in place of what is searched for now.
    /// `ticket` is its own number for that.
    Search {
        slot: Slot,
        ticket: u64,
        input: SearchContentsInput,
    },
    /// The Search tab of this panel no longer needs what it searches for.
    StopSearch(Slot),
    /// The server on screen ended the search with this number. [`Reply::FoundFor`] says
    /// whose it was, if that is still wanted.
    Found(Unique),
}

impl State {
    /// The notice that a file could not open, while it shows.
    pub fn file_notice(&self) -> Option<&FileNotice> {
        self.window.file_notice()
    }

    /// The panel whose Search tab waits for the search that runs.
    pub fn searching_panel(&self) -> Option<Slot> {
        let search = self.on_screen.files().search.as_ref();
        search.map(|search| search.slot)
    }

    pub(super) fn change_files(&mut self, change: FileChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        let server = self.servers.active().map(Server::id);
        let asked = self.on_screen.files_mut();
        match change {
            FileChange::Ask { owner, file } => {
                if let Some(server) = server {
                    let FileAsked { cwd, path, line } = &file;
                    out.requests.push(Request::ReadFile {
                        server,
                        cwd: cwd.clone(),
                        path: path.clone(),
                        line: *line,
                    });
                    asked.reads.push((owner, file));
                }
            }
            FileChange::Came(file) => {
                let at = asked.reads.iter().position(|(_, read)| *read == file);
                let owner = at.map(|at| asked.reads.remove(at).0);
                let owner = owner.unwrap_or_else(|| self.panel_owner().clone());
                out.reply = Some(Reply::ReadFor(owner));
            }
            FileChange::Refused { path, reason } => {
                let until = now + NOTICE_FOR;
                self.window.notice_file(Some(FileNotice {
                    path,
                    reason,
                    until,
                }));
            }
            FileChange::NoticeGone => self.window.notice_file(None),
            FileChange::Search {
                slot,
                ticket,
                input,
            } => {
                if let Some(server) = server {
                    let number = Unique::fresh();
                    asked.search = Some(Search {
                        number,
                        slot,
                        ticket,
                    });
                    out.requests.push(Request::SearchFiles {
                        server,
                        number,
                        input,
                    });
                }
            }
            FileChange::StopSearch(slot) => self.stop_search_if(|search| search == slot, &mut out),
            FileChange::Found(number) => {
                let search = asked.search.take_if(|search| search.number == number);
                out.reply = search.map(|search| Reply::FoundFor {
                    slot: search.slot,
                    ticket: search.ticket,
                });
            }
        }
        out
    }

    /// Stops the search that runs if it is for a panel that `ends` holds for.
    pub(super) fn stop_search_if(&mut self, ends: impl FnOnce(Slot) -> bool, out: &mut Out) {
        let search = self
            .on_screen
            .files_mut()
            .search
            .take_if(|search| ends(search.slot));
        if let (Some(_), Some(server)) = (search, self.servers.active()) {
            let server = server.id();
            out.requests.push(Request::StopSearch { server });
        }
    }
}
