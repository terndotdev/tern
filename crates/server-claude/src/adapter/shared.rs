//! What the adapter keeps for an instance across its sessions (`makeClaudeAdapterV2`'s state
//! outside `openSession`).

use std::collections::HashMap;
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
    #[allow(dead_code)]
    pub model_ledgers: HashMap<String, ModelLedger>,
}

impl Shared {
    pub(crate) fn lock(&self) -> MutexGuard<'_, SharedState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
