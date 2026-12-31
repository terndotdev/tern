//! What runs for each server the window follows: its connection, and what of the
//! server has not moved to `tern-state` yet. It ends once the state no longer
//! has the server.

use std::collections::HashMap;

use tern_backend::Backend;

use super::*;
use crate::state::{self, ServerId, WatchId};

pub(super) struct Run {
    pub(super) backend: Backend,
    pub(super) old: Server,
    _follow: Task<()>,
    /// The streams it is asked for while something shows them.
    watches: HashMap<WatchId, Task<()>>,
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
        }
    }
}

#[derive(Default)]
pub(super) struct Runs(HashMap<ServerId, Run>);

impl Runs {
    pub(super) fn insert(&mut self, id: ServerId, run: Run) {
        self.0.insert(id, run);
    }

    pub(super) fn of(&self, server: &state::Server) -> Option<&Run> {
        self.0.get(&server.id())
    }

    pub(super) fn of_mut(&mut self, server: &state::Server) -> Option<&mut Run> {
        self.0.get_mut(&server.id())
    }

    pub(super) fn backend(&self, server: ServerId) -> Option<&Backend> {
        self.0.get(&server).map(|run| &run.backend)
    }

    /// Has `task` take in what `server` streams for `id` until nothing needs that.
    pub(super) fn watch(&mut self, server: ServerId, id: WatchId, task: Task<()>) {
        if let Some(run) = self.0.get_mut(&server) {
            run.watches.insert(id, task);
        }
    }

    /// Drops the connections and the streams nothing needs any more.
    pub(super) fn keep(&mut self, connected: &[ServerId], watches: &[WatchId]) {
        self.0.retain(|id, _| connected.contains(id));
        for run in self.0.values_mut() {
            run.watches.retain(|id, _| watches.contains(id));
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
