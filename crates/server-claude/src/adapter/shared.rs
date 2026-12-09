//! What the adapter keeps for an instance across its sessions (`makeClaudeAdapterV2`'s state
//! outside `openSession`).

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::usage::tokens::ModelLedger;

/// An instance's state that outlives its sessions.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    state: Mutex<SharedState>,
}

#[derive(Debug, Default)]
pub(crate) struct SharedState {
    /// The window Claude Code compacts against, as results report it by model id: outside the
    /// catalog it is the only source (`reportedContextWindows`).
    pub reported_context_windows: HashMap<String, f64>,
    /// A resumed session's result totals include its earlier turns; this anchor outlives idle
    /// release (`modelLedgers`).
    pub model_ledgers: HashMap<String, ModelLedger>,
    /// Threads told their Full access runs with approval checks, oldest first
    /// (`announcedBypassDowngrades`).
    announced_bypass_downgrades: VecDeque<String>,
}

/// How many threads [`SharedState::announce_bypass_downgrade`] remembers.
const ANNOUNCED_LIMIT: usize = 1000;

impl SharedState {
    /// Whether the thread is yet to be told; it is remembered as told.
    pub fn announce_bypass_downgrade(&mut self, thread_id: String) -> bool {
        if self.announced_bypass_downgrades.contains(&thread_id) {
            return false;
        }
        self.announced_bypass_downgrades.push_back(thread_id);
        if self.announced_bypass_downgrades.len() > ANNOUNCED_LIMIT {
            self.announced_bypass_downgrades.pop_front();
        }
        true
    }
}

impl Shared {
    pub(crate) fn lock(&self) -> MutexGuard<'_, SharedState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
