//! What runs for each server the window follows: its connection, and what of the
//! server has not moved to `tern-state` yet. It ends once the state no longer
//! has the server.

use std::collections::HashMap;

use tern_backend::Backend;

use super::*;
use crate::state::ServerId;

pub(super) struct Run {
    pub(super) backend: Backend,
    pub(super) old: Server,
    _follow: Task<()>,
}

impl Run {
    /// `follow` takes in what comes over `backend`. Dropping both stops the
    /// server's thread.
    pub(super) fn new(backend: Backend, follow: Task<()>) -> Self {
        Self {
            backend,
            old: Server::new(),
            _follow: follow,
        }
    }
}

#[derive(Default)]
pub(super) struct Runs(HashMap<ServerId, Run>);

impl Runs {
    pub(super) fn insert(&mut self, id: ServerId, run: Run) {
        self.0.insert(id, run);
    }

    pub(super) fn of(&self, server: &Said) -> Option<&Run> {
        self.0.get(&server.id)
    }

    pub(super) fn of_mut(&mut self, server: &Said) -> Option<&mut Run> {
        self.0.get_mut(&server.id)
    }

    /// Drops the runs of the servers that are not among `followed`.
    pub(super) fn keep(&mut self, followed: impl Fn(&ServerId) -> bool) {
        self.0.retain(|id, _| followed(id));
    }
}

impl Workspace {
    pub(super) fn run(&self, server: &ServerKey) -> Option<&Run> {
        self.runs.of(self.servers.get(server)?)
    }

    pub(super) fn run_mut(&mut self, server: &ServerKey) -> Option<&mut Run> {
        self.runs.of_mut(self.servers.get(server)?)
    }

    /// The run of the server on screen.
    pub(super) fn active_run(&self) -> Option<&Run> {
        self.runs.of(self.servers.active()?)
    }

    pub(super) fn active_run_mut(&mut self) -> Option<&mut Run> {
        self.runs.of_mut(self.servers.active()?)
    }
}
