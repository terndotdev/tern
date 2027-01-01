//! What the server on screen is asked of its files: to read one for a panel, and to search
//! the text of them all. The window has the text that comes, and hears here who it is for.
//! The notice that a file could not open is here as well, wherever that was to come from.

use std::time::Duration;

use tern_core::panel::owners::Owner;
use tern_core::{Instant, Unique};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::project::SearchContentsInput;

use super::{Out, Reply, Request, Server, ServerId, Slot, State};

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

/// The files that a server was asked to read and has not answered, in the order it was asked.
/// Each has one answer, also where the window left the server meanwhile, so these are the
/// server's: what is asked for after the window came back does not take an older answer.
pub(super) struct Reads(Vec<Read>);

struct Read {
    file: FileAsked,
    /// Whose panel it is for, wherever the user is by then. Nobody's once the window left the
    /// server.
    owner: Option<Owner>,
}

impl Reads {
    pub(super) fn none() -> Self {
        Self(Vec::new())
    }

    /// The server answered for `file`. Gives who still waits for that.
    fn answered(&mut self, file: &FileAsked) -> Option<Owner> {
        let at = self.0.iter().position(|read| read.file == *file)?;
        self.0.remove(at).owner
    }

    /// The new thread of `project` became `thread`, which gets what that asked for.
    pub(super) fn start(&mut self, project: &ProjectId, thread: &ThreadId) {
        for owner in self.0.iter_mut().filter_map(|read| read.owner.as_mut()) {
            if matches!(owner, Owner::Draft(draft) if draft == project) {
                *owner = Owner::Thread(thread.clone());
            }
        }
    }

    /// The window leaves the server, with the panels that waited.
    pub(super) fn give_up(&mut self) {
        for read in &mut self.0 {
            read.owner = None;
        }
    }
}

/// What the server on screen was asked of its files besides.
pub(super) struct FilesAsked {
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
        Self { search: None }
    }
}

/// What becomes of what is asked of the files.
pub enum FileChange {
    /// This one is to open in `owner`'s panel, whichever shows as it comes.
    Ask { owner: Owner, file: FileAsked },
    /// This server read this one, or could not. [`Reply::ReadFor`] says for whom, if anybody
    /// still waits for it.
    Came { server: ServerId, file: FileAsked },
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
                if let Some(server) = self.servers.active_mut() {
                    let FileAsked { cwd, path, line } = &file;
                    out.requests.push(Request::ReadFile {
                        server: server.id(),
                        cwd: cwd.clone(),
                        path: path.clone(),
                        line: *line,
                    });
                    let owner = Some(owner);
                    server.reads_mut().0.push(Read { file, owner });
                }
            }
            FileChange::Came { server, file } => {
                let server = self.server_mut(server);
                let owner = server.and_then(|server| server.reads_mut().answered(&file));
                out.reply = owner.map(Reply::ReadFor);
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
