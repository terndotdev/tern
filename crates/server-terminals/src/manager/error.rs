//! The errors terminal requests fail with and their wire form.

use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub enum TerminalError {
    CwdNotFound {
        cwd: String,
    },
    CwdNotDirectory {
        cwd: String,
    },
    CwdStat {
        cwd: String,
        cause: String,
    },
    History {
        operation: &'static str,
        thread_id: String,
        terminal_id: String,
        cause: String,
    },
    SessionLookup {
        thread_id: String,
        terminal_id: String,
    },
    ProviderInstanceNotFound {
        provider_instance_id: String,
    },
    ProviderEnvironment {
        provider_instance_id: String,
        cause: String,
    },
    NotRunning {
        thread_id: String,
        terminal_id: String,
    },
    ProcessChanged,
    Write {
        thread_id: String,
        terminal_id: String,
        terminal_pid: u32,
        cause: String,
    },
    Resize {
        thread_id: String,
        terminal_id: String,
        terminal_pid: u32,
        cols: u16,
        rows: u16,
        cause: String,
    },
    Defect(String),
}

impl TerminalError {
    /// The message its wire form carries.
    pub fn message(&self) -> String {
        self.to_wire_json()["message"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    pub fn to_wire_json(&self) -> Value {
        match self {
            Self::CwdNotFound { cwd } => json!({
                "_tag": "TerminalCwdNotFoundError",
                "cwd": cwd,
                "message": format!("Terminal folder does not exist: {cwd}. If you moved the project, choose Change Folder… in its menu. Otherwise restore the folder at this path, then try again."),
            }),
            Self::CwdNotDirectory { cwd } => json!({
                "_tag": "TerminalCwdNotDirectoryError",
                "cwd": cwd,
                "message": format!("Terminal cwd is not a directory: {cwd}"),
            }),
            Self::CwdStat { cwd, cause } => json!({
                "_tag": "TerminalCwdStatError",
                "cwd": cwd,
                "cause": cause,
                "message": format!("Failed to access terminal cwd: {cwd}"),
            }),
            Self::History {
                operation,
                thread_id,
                terminal_id,
                cause,
            } => json!({
                "_tag": "TerminalHistoryError",
                "operation": operation,
                "threadId": thread_id,
                "terminalId": terminal_id,
                "cause": cause,
                "message": format!("Failed to {operation} terminal history for thread: {thread_id}, terminal: {terminal_id}"),
            }),
            Self::SessionLookup {
                thread_id,
                terminal_id,
            } => json!({
                "_tag": "TerminalSessionLookupError",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "message": format!("Unknown terminal thread: {thread_id}, terminal: {terminal_id}"),
            }),
            Self::ProviderInstanceNotFound {
                provider_instance_id,
            } => json!({
                "_tag": "TerminalProviderInstanceNotFoundError",
                "providerInstanceId": provider_instance_id,
                "message": format!("Provider instance is not available: {provider_instance_id}"),
            }),
            Self::ProviderEnvironment {
                provider_instance_id,
                cause,
            } => json!({
                "_tag": "TerminalProviderEnvironmentError",
                "providerInstanceId": provider_instance_id,
                "cause": cause,
                "message": format!("Could not prepare the terminal environment for provider instance: {provider_instance_id}"),
            }),
            Self::NotRunning {
                thread_id,
                terminal_id,
            } => json!({
                "_tag": "TerminalNotRunningError",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "message": format!("Terminal is not running for thread: {thread_id}, terminal: {terminal_id}"),
            }),
            Self::ProcessChanged => json!({
                "_tag": "TerminalProcessChangedError",
                "message": "",
            }),
            Self::Write {
                thread_id,
                terminal_id,
                terminal_pid,
                cause,
            } => json!({
                "_tag": "TerminalWriteError",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "terminalPid": terminal_pid,
                "cause": cause,
                "message": format!("Failed to write to terminal for thread: {thread_id}, terminal: {terminal_id}, PID: {terminal_pid}"),
            }),
            Self::Resize {
                thread_id,
                terminal_id,
                terminal_pid,
                cols,
                rows,
                cause,
            } => json!({
                "_tag": "TerminalResizeError",
                "threadId": thread_id,
                "terminalId": terminal_id,
                "terminalPid": terminal_pid,
                "cols": cols,
                "rows": rows,
                "cause": cause,
                "message": format!("Failed to resize terminal for thread: {thread_id}, terminal: {terminal_id}, PID: {terminal_pid} to {cols}x{rows}"),
            }),
            Self::Defect(msg) => json!({
                "_tag": "Defect",
                "message": msg,
            }),
        }
    }
}
