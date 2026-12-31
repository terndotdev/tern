//! The archived threads of the server on screen, for as long as the archive is open.

use tern_core::{Answer, Asked, RpcError, Ticket, Unique};
use tern_protocol::shell::ArchivedShellSnapshot;
use tern_sidebar::archive::{self, ShownArchive};

use super::pages::OfServer;
use super::{LayerId, Out, Request, State};

pub(super) struct Archive {
    /// As it was read last, which stays while it is read again.
    read: Option<ArchivedShellSnapshot>,
    /// Why the last read failed.
    error: Option<String>,
    asked: Option<Asked<ArchivedShellSnapshot>>,
    /// The rows of the server as it was asked for last. The archive has no stream of its
    /// own, but what comes out of it or goes shows among the rows.
    of_rows: Option<Unique>,
}

impl Archive {
    pub(super) fn new() -> Self {
        Self {
            read: None,
            error: None,
            asked: None,
            of_rows: None,
        }
    }

    /// Has it read again, whatever the rows are.
    pub(super) fn forget_read(&mut self) {
        self.of_rows = None;
    }

    fn ask(&mut self, rows: Unique) -> Ticket<ArchivedShellSnapshot> {
        let (asked, ticket) = Asked::new();
        self.asked = Some(asked);
        self.of_rows = Some(rows);
        ticket
    }

    fn take(&mut self, answer: Answer<ArchivedShellSnapshot>) {
        let result = self.asked.as_ref().and_then(|asked| asked.open(answer));
        match result {
            Some(Ok(read)) => {
                self.read = Some(read);
                self.error = None;
            }
            Some(Err(reason)) => self.error = Some(reason),
            // It was asked for again since.
            None => return,
        }
        self.asked = None;
    }
}

impl State {
    /// Has the archive that is open read again with each change of the rows.
    pub(super) fn follow_archive(&mut self, out: &mut Out) {
        let page = self.on_screen.page_mut().as_mut();
        let Some(archive) = page.and_then(OfServer::archive_mut) else {
            return;
        };
        let Some(server) = self.servers.active() else {
            archive.error = Some(RpcError::Interrupted.to_string());
            return;
        };
        let rows = server.rows_revision();
        if archive.of_rows != Some(rows) {
            let (server, ticket) = (server.id(), archive.ask(rows));
            out.requests.push(Request::ReadArchive { server, ticket });
        }
    }

    pub(super) fn archive_came(&mut self, answer: Answer<ArchivedShellSnapshot>) {
        let page = self.on_screen.page_mut().as_mut();
        if let Some(archive) = page.and_then(OfServer::archive_mut) {
            archive.take(answer);
        }
    }

    /// What the archive that is open shows.
    pub fn shown_archive(&self) -> Option<(LayerId, ShownArchive)> {
        let Some(OfServer::Archive(id, archive)) = self.on_screen.page() else {
            return None;
        };
        let Archive {
            read,
            error,
            asked,
            of_rows: _,
        } = archive;
        let projects = self.servers.active().map(|server| &server.shell().projects);
        let projects = projects.map_or(&[][..], Vec::as_slice);
        let shown = ShownArchive {
            projects: read.as_ref().map(|read| archive::projects(read, projects)),
            error: error.clone(),
            reads: asked.is_some(),
        };
        Some((*id, shown))
    }
}
