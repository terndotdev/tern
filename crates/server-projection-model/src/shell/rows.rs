//! The rows the shell's read model projects, as `tern-server-projection` reads them from
//! upstream's projection tables.

/// A value read as upstream's row would hold it. `node:sqlite` gives SQLite's own types back, so
/// a column that holds another type than the code expects is a row Rust does not answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
}

impl Cell {
    /// A text column, `None` for SQL `NULL`, and `None` again for another
    /// type, which upstream's row schema refuses.
    pub fn text(&self) -> Option<Option<&str>> {
        match self {
            Self::Null => Some(None),
            Self::Text(text) => Some(Some(text)),
            _ => None,
        }
    }

    /// A flag upstream compares with `=== 1`.
    pub fn is_one(&self) -> bool {
        matches!(self, Self::Integer(1))
    }
}

/// `ShellThreadRow`.
#[derive(Debug, Clone)]
pub struct ThreadRow {
    pub thread_id: String,
    pub payload_json: String,
    pub fork_run_ids_json: Cell,
    pub forked_from_run_source_thread_id: Cell,
    pub worktree_path: Cell,
    pub latest_run_id: Cell,
    pub latest_run_status: Cell,
    pub latest_run_requested_at: Cell,
    pub latest_run_started_at: Cell,
    pub latest_run_completed_at: Cell,
    pub latest_run_stop_requested: Cell,
    pub latest_run_background_wake: Cell,
    pub active_run_id: Cell,
    pub active_run_status: Cell,
    pub activity_run_status: Cell,
    pub activity_run_started_at: Cell,
    pub last_error: Cell,
    pub terminal_failure_payload_json: Cell,
    pub blocking_run_id: Cell,
    pub blocking_run_requested_at: Cell,
    pub blocking_run_started_at: Cell,
    pub blocking_run_completed_at: Cell,
    pub blocking_run_stop_requested: Cell,
    pub blocking_run_background_wake: Cell,
    pub blocking_failure_payload_json: Cell,
    pub pending_request_payload_json: Cell,
    pub pending_secret_request_payload_json: Cell,
    pub pending_link_request_payload_json: Cell,
    pub latest_user_message_at: Cell,
    pub latest_user_authored_message_at: Cell,
    pub has_actionable_proposed_plan: Cell,
}

impl ThreadRow {
    /// The thread a run fork inherits from, when the row names one.
    pub fn fork_source(&self) -> Option<&str> {
        match &self.forked_from_run_source_thread_id {
            Cell::Text(id) => Some(id),
            _ => None,
        }
    }
}
