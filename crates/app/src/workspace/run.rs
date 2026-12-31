//! What runs for each server the window follows: its connection, and what of the
//! server has not moved to `tern-state` yet. It ends once the state no longer
//! has the server.

use std::collections::HashMap;

use tern_backend::{Backend, Session};

use super::*;
use crate::app_nap::Awake;
use crate::claude_accounts::ListWrites;
use crate::state::{self, AccessId, ServerId, WatchId};

pub(super) struct Run {
    pub(super) backend: Backend,
    pub(super) old: Server,
    _follow: Task<()>,
    /// The streams it is asked for while something shows them.
    watches: HashMap<WatchId, Task<()>>,
    /// The connection the user was last asked for whether the server may read a
    /// provider's usage, and the question.
    asked: Option<(AccessId, Session)>,
}

impl Run {
    /// `follow` takes in what comes over `backend`. Dropping both stops the
    /// server's thread.
    pub(super) fn new(backend: Backend, follow: Task<()>) -> Self {
        Self {
            backend,
            old: Server::new(),
            _follow: follow,
            watches: HashMap::new(),
            asked: None,
        }
    }
}

pub(super) struct Runs {
    servers: HashMap<ServerId, Run>,
    /// Those of the Claude accounts, which are one list for all of them.
    pub(super) account_writes: ListWrites,
    /// Out of App Nap while every Claude account is at its limit.
    awake: Option<Awake>,
    /// They look for a sign-in or a sign-out on this computer outside tern.
    _sign_in_watches: [Task<()>; 2],
}

impl Runs {
    pub(super) fn new(sign_in_watches: [Task<()>; 2]) -> Self {
        Self {
            servers: HashMap::new(),
            account_writes: ListWrites::default(),
            awake: None,
            _sign_in_watches: sign_in_watches,
        }
    }

    pub(super) fn insert(&mut self, id: ServerId, run: Run) {
        self.servers.insert(id, run);
    }

    pub(super) fn of(&self, server: &state::Server) -> Option<&Run> {
        self.servers.get(&server.id())
    }

    pub(super) fn of_mut(&mut self, server: &state::Server) -> Option<&mut Run> {
        self.servers.get_mut(&server.id())
    }

    pub(super) fn backend(&self, server: ServerId) -> Option<&Backend> {
        self.servers.get(&server).map(|run| &run.backend)
    }

    /// Has `task` take in what `server` streams for `id` until nothing needs that.
    pub(super) fn watch(&mut self, server: ServerId, id: WatchId, task: Task<()>) {
        if let Some(run) = self.servers.get_mut(&server) {
            run.watches.insert(id, task);
        }
    }

    /// Notes that the user is asked `question` for `session`, the connection to `server`.
    pub(super) fn ask_on(&mut self, server: ServerId, question: AccessId, session: Session) {
        if let Some(run) = self.servers.get_mut(&server) {
            run.asked = Some((question, session));
        }
    }

    /// The connection that `question` was asked for, while it is the one to `server`.
    pub(super) fn asked_on(&self, server: ServerId, question: AccessId) -> Option<Session> {
        let run = self.servers.get(&server)?;
        let (asked, session) = run.asked.as_ref()?;
        let current = run.backend.session()?;
        (*asked == question && current.same_connection(session)).then_some(current)
    }

    /// Drops the connections and the streams nothing needs any more, and keeps tern `awake`
    /// or lets it nap.
    pub(super) fn keep(&mut self, connected: &[ServerId], watches: &[WatchId], awake: bool) {
        self.servers.retain(|id, _| connected.contains(id));
        for run in self.servers.values_mut() {
            run.watches.retain(|id, _| watches.contains(id));
        }
        if !awake {
            self.awake = None;
        } else if self.awake.is_none() {
            let awake = Awake::begin("Waiting for a Claude usage limit to reset");
            self.awake = Some(awake);
        }
    }
}

impl Workspace {
    pub(super) fn run(&self, server: &ServerKey) -> Option<&Run> {
        self.runs.of(self.servers().get(server)?)
    }

    pub(super) fn run_mut(&mut self, server: &ServerKey) -> Option<&mut Run> {
        self.runs.of_mut(self.state.servers().get(server)?)
    }

    /// The run of the server on screen.
    pub(super) fn active_run(&self) -> Option<&Run> {
        self.runs.of(self.servers().active()?)
    }

    pub(super) fn active_run_mut(&mut self) -> Option<&mut Run> {
        self.runs.of_mut(self.state.servers().active()?)
    }
}
