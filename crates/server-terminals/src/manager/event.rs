//! Terminal events and the attach stream wire form.

use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub enum TerminalEvent {
    Started {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        snapshot: Value,
    },
    Output {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        data: String,
    },
    Exited {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        exit_code: Option<i64>,
        exit_signal: Option<i64>,
    },
    Closed {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
    },
    Error {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        message: String,
    },
    Cleared {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        pending_control_sequence: String,
    },
    Restarted {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        snapshot: Value,
    },
    Activity {
        thread_id: String,
        terminal_id: String,
        sequence: u64,
        has_running_subprocess: bool,
        label: String,
        cols: Option<u16>,
        rows: Option<u16>,
    },
}

impl TerminalEvent {
    pub fn thread_id(&self) -> &str {
        match self {
            Self::Started { thread_id, .. }
            | Self::Output { thread_id, .. }
            | Self::Exited { thread_id, .. }
            | Self::Closed { thread_id, .. }
            | Self::Error { thread_id, .. }
            | Self::Cleared { thread_id, .. }
            | Self::Restarted { thread_id, .. }
            | Self::Activity { thread_id, .. } => thread_id,
        }
    }

    pub fn terminal_id(&self) -> &str {
        match self {
            Self::Started { terminal_id, .. }
            | Self::Output { terminal_id, .. }
            | Self::Exited { terminal_id, .. }
            | Self::Closed { terminal_id, .. }
            | Self::Error { terminal_id, .. }
            | Self::Cleared { terminal_id, .. }
            | Self::Restarted { terminal_id, .. }
            | Self::Activity { terminal_id, .. } => terminal_id,
        }
    }

    pub fn sequence(&self) -> u64 {
        match self {
            Self::Started { sequence, .. }
            | Self::Output { sequence, .. }
            | Self::Exited { sequence, .. }
            | Self::Closed { sequence, .. }
            | Self::Error { sequence, .. }
            | Self::Cleared { sequence, .. }
            | Self::Restarted { sequence, .. }
            | Self::Activity { sequence, .. } => *sequence,
        }
    }

    pub fn is_state_reset(&self) -> bool {
        matches!(
            self,
            Self::Started { .. }
                | Self::Restarted { .. }
                | Self::Error { .. }
                | Self::Closed { .. }
        )
    }

    pub fn to_attach_wire_json(&self) -> Value {
        match self {
            Self::Started { snapshot, .. } => json!({
                "type": "snapshot",
                "snapshot": snapshot,
            }),
            Self::Output {
                thread_id,
                terminal_id,
                sequence,
                data,
            } => json!({
                "type": "output",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "sequence": sequence,
                "data": data,
            }),
            Self::Exited {
                thread_id,
                terminal_id,
                sequence,
                exit_code,
                exit_signal,
            } => json!({
                "type": "exited",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "sequence": sequence,
                "exitCode": exit_code,
                "exitSignal": exit_signal,
            }),
            Self::Closed {
                thread_id,
                terminal_id,
                sequence,
            } => json!({
                "type": "closed",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "sequence": sequence,
            }),
            Self::Error {
                thread_id,
                terminal_id,
                sequence,
                message,
            } => json!({
                "type": "error",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "sequence": sequence,
                "message": message,
            }),
            Self::Cleared {
                thread_id,
                terminal_id,
                sequence,
                pending_control_sequence,
            } => {
                let mut value = json!({
                    "type": "cleared",
                    "threadId": thread_id,
                    "terminalId": terminal_id,
                    "sequence": sequence,
                });
                if !pending_control_sequence.is_empty() {
                    value["pendingControlSequence"] = json!(pending_control_sequence);
                }
                value
            }
            Self::Restarted {
                thread_id,
                terminal_id,
                sequence,
                snapshot,
            } => json!({
                "type": "restarted",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "sequence": sequence,
                "snapshot": snapshot,
            }),
            Self::Activity {
                thread_id,
                terminal_id,
                sequence,
                has_running_subprocess,
                label,
                cols,
                rows,
            } => {
                let mut value = json!({
                    "type": "activity",
                    "threadId": thread_id,
                    "terminalId": terminal_id,
                    "sequence": sequence,
                    "hasRunningSubprocess": has_running_subprocess,
                    "label": label,
                });
                if let Some(cols) = cols {
                    value["cols"] = json!(cols);
                }
                if let Some(rows) = rows {
                    value["rows"] = json!(rows);
                }
                value
            }
        }
    }
}
