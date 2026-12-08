//! Per-terminal session state and its snapshot and summary.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::buffer::History;
use crate::pty::PtyHandle;
use crate::sanitize::{snapshot_history, wire_label};
use crate::util::now_iso;
use crate::viewers::Grid;

use super::error::TerminalError;
use super::event::TerminalEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionStatus {
    Starting,
    Running,
    Exited,
    Error,
}

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) struct SessionKey {
    pub(super) thread_id: String,
    pub(super) terminal_id: String,
}

impl SessionKey {
    pub(super) fn new(thread_id: &str, terminal_id: &str) -> Self {
        Self {
            thread_id: thread_id.to_owned(),
            terminal_id: terminal_id.to_owned(),
        }
    }

    pub(super) fn viewer_key(&self) -> String {
        format!("{}\0{}", self.thread_id, self.terminal_id)
    }

    pub(super) fn lookup_error(&self) -> TerminalError {
        TerminalError::SessionLookup {
            thread_id: self.thread_id.clone(),
            terminal_id: self.terminal_id.clone(),
        }
    }

    pub(super) fn not_running(&self) -> TerminalError {
        TerminalError::NotRunning {
            thread_id: self.thread_id.clone(),
            terminal_id: self.terminal_id.clone(),
        }
    }
}

pub(super) struct SessionState {
    pub(super) thread_id: String,
    pub(super) terminal_id: String,
    pub(super) cwd: String,
    pub(super) worktree_path: Option<String>,
    pub(super) status: SessionStatus,
    pub(super) pid: Option<u32>,
    pub(super) process_instance_id: u64,
    pub(super) pty: Option<Arc<PtyHandle>>,
    pub(super) shell: Option<String>,
    pub(super) history: History,
    pub(super) pending_history_control_sequence: String,
    pub(super) exit_code: Option<i64>,
    pub(super) exit_signal: Option<i64>,
    pub(super) updated_at: String,
    pub(super) event_sequence: u64,
    pub(super) input_count: u64,
    pub(super) cols: u16,
    pub(super) rows: u16,
    pub(super) has_running_subprocess: bool,
    pub(super) child_command_label: Option<String>,
    pub(super) runtime_env: Option<BTreeMap<String, String>>,
    pub(super) stop_on_settle: bool,
    pub(super) startup_error: Option<String>,
}

impl SessionState {
    pub(super) fn label(&self) -> String {
        wire_label(
            &self.terminal_id,
            self.has_running_subprocess,
            self.child_command_label.as_deref(),
        )
    }

    /// Whether the session is still running process `instance_id`.
    pub(super) fn runs_instance(&self, instance_id: u64) -> bool {
        self.process_instance_id == instance_id && self.status == SessionStatus::Running
    }

    /// Whether the session is still running process `instance_id` as `pid`.
    pub(super) fn runs(&self, pid: u32, instance_id: u64) -> bool {
        self.runs_instance(instance_id) && self.pid == Some(pid)
    }

    /// Forgets the session's process once it stopped, leaving the session in `status`.
    pub(super) fn detach_process(&mut self, status: SessionStatus) {
        self.status = status;
        self.pty = None;
        self.pid = None;
        self.has_running_subprocess = false;
        self.child_command_label = None;
    }

    pub(super) fn activity_mark(&self) -> u64 {
        self.event_sequence + self.input_count
    }

    pub(super) fn advance_sequence(&mut self) -> u64 {
        self.event_sequence += 1;
        self.updated_at = now_iso();
        self.event_sequence
    }

    /// Advances the sequence for an activity change and returns its event. `grid` is the new
    /// size when the change is a resize.
    pub(super) fn activity_event(&mut self, grid: Option<Grid>) -> TerminalEvent {
        let sequence = self.advance_sequence();
        TerminalEvent::Activity {
            thread_id: self.thread_id.clone(),
            terminal_id: self.terminal_id.clone(),
            sequence,
            has_running_subprocess: self.has_running_subprocess,
            label: self.label(),
            cols: grid.map(|g| g.cols),
            rows: grid.map(|g| g.rows),
        }
    }

    pub(super) fn snapshot(&self, supports_snapshot_sequence_state: bool) -> Value {
        let history_out = snapshot_history(
            &self.history.value(),
            &self.pending_history_control_sequence,
            supports_snapshot_sequence_state,
        );
        let mut snap = json!({
            "threadId": self.thread_id,
            "terminalId": self.terminal_id,
            "cwd": self.cwd,
            "worktreePath": self.worktree_path,
            "status": self.status,
            "pid": self.pid,
            "supportsConditionalWrites": true,
            "history": history_out.history,
            "exitCode": self.exit_code,
            "exitSignal": self.exit_signal,
            "label": self.label(),
            "updatedAt": self.updated_at,
            "sequence": self.event_sequence,
            "cols": self.cols,
            "rows": self.rows,
        });
        if let Some(state) = history_out.sequence_state {
            snap["historySequenceState"] = json!(state);
        }
        if let Some(error) = &self.startup_error {
            snap["error"] = json!(error);
        }
        snap
    }

    pub(super) fn summary(&self) -> Value {
        json!({
            "threadId": self.thread_id,
            "terminalId": self.terminal_id,
            "cwd": self.cwd,
            "worktreePath": self.worktree_path,
            "status": self.status,
            "pid": self.pid,
            "exitCode": self.exit_code,
            "exitSignal": self.exit_signal,
            "hasRunningSubprocess": self.has_running_subprocess,
            "label": self.label(),
            "updatedAt": self.updated_at,
        })
    }
}
