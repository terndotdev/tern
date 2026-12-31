//! A thread's shells: the PTYs the server runs in the thread's folder, the
//! stream of their output, and the input, sizes and closing tern sends them.
//!
//! Ported from `upstream/packages/contracts/src/terminal.ts`. Only the fields
//! tern reads or sends are here.

use serde::{Deserialize, Serialize};

use crate::ids::ThreadId;

/// The tag of the error a terminal is refused with when its folder, the `cwd`
/// of the error, is not there.
pub const TERMINAL_FOLDER_MISSING: &str = "TerminalCwdNotFoundError";

/// Opens a terminal, or follows one already open, as a stream of
/// [`AttachEvent`]s that starts with a snapshot. Takes an [`AttachInput`].
pub const TERMINAL_ATTACH: &str = "terminal.attach";
/// Types into a terminal. Takes a [`WriteInput`].
pub const TERMINAL_WRITE: &str = "terminal.write";
/// Takes a [`ResizeInput`].
pub const TERMINAL_RESIZE: &str = "terminal.resize";
/// Ends a terminal's shell. Takes a [`CloseInput`].
pub const TERMINAL_CLOSE: &str = "terminal.close";
/// Empties a terminal's history and screen, leaving its shell running; every
/// viewer gets [`AttachEvent::Cleared`]. Takes a [`ClearInput`].
pub const TERMINAL_CLEAR: &str = "terminal.clear";
/// Every terminal the server runs, as a stream of [`MetadataEvent`]s that
/// starts with a snapshot. Takes an empty object.
pub const SUBSCRIBE_TERMINAL_METADATA: &str = "subscribeTerminalMetadata";

/// The most history a snapshot carries, as upstream's clients keep.
pub const MAX_HISTORY_BYTES: u64 = 512 * 1024;
/// The longest `data` one write carries, in UTF-16 code units.
pub const WRITE_MAX_LENGTH: usize = 65_536;
/// The widest grid the server takes.
pub const MAX_COLS: u16 = 1000;
/// The tallest grid the server takes.
pub const MAX_ROWS: u16 = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachInput {
    pub thread_id: ThreadId,
    /// Chosen by the client, such as `term-1`; the server never makes one.
    pub terminal_id: String,
    /// Where a new shell starts.
    pub cwd: String,
    pub worktree_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cols: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<u16>,
    /// Set when following a terminal again, as after a reconnect: a shell
    /// that stopped stays stopped instead of starting again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_history_bytes: Option<u64>,
    /// Starts the shell with this provider instance's environment, such as
    /// its config folder, as upstream's sign-in terminal does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_instance_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteInput {
    pub thread_id: ThreadId,
    pub terminal_id: String,
    /// At most [`WRITE_MAX_LENGTH`] UTF-16 code units.
    pub data: String,
    /// Marks the emulator's answer to a query from the program, such as the
    /// cursor position, which the server takes from one viewer only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResizeInput {
    pub thread_id: ThreadId,
    pub terminal_id: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseInput {
    pub thread_id: ThreadId,
    /// Every terminal of the thread when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_history: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearInput {
    pub thread_id: ThreadId,
    pub terminal_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionStatus {
    Starting,
    Running,
    Exited,
    Error,
    #[serde(other)]
    Unknown,
}

/// A terminal as it is when a client starts following it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshot {
    pub thread_id: ThreadId,
    pub terminal_id: String,
    pub cwd: String,
    #[serde(default)]
    pub worktree_path: Option<String>,
    pub status: SessionStatus,
    #[serde(default)]
    pub pid: Option<i64>,
    /// The output so far, to replay into a fresh screen.
    pub history: String,
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub label: String,
    /// The grid the PTY has now, the smallest of its viewers'.
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
    /// Why the shell did not start.
    #[serde(default)]
    pub error: Option<String>,
}

/// One item of a [`TERMINAL_ATTACH`] stream.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AttachEvent {
    /// The terminal as it is now. A later one, as after the server fell
    /// behind, starts the screen over.
    Snapshot {
        snapshot: SessionSnapshot,
    },
    Output {
        data: String,
    },
    #[serde(rename_all = "camelCase")]
    Exited {
        #[serde(default)]
        exit_code: Option<i64>,
    },
    Closed,
    Error {
        message: String,
    },
    /// The history was cleared; the screen starts over empty.
    Cleared,
    /// The shell started again, with a new history.
    Restarted {
        snapshot: SessionSnapshot,
    },
    /// What runs in the terminal changed, or its grid did.
    #[serde(rename_all = "camelCase")]
    Activity {
        #[serde(default)]
        has_running_subprocess: bool,
        #[serde(default)]
        label: String,
        #[serde(default)]
        cols: Option<u16>,
        #[serde(default)]
        rows: Option<u16>,
    },
    #[serde(other)]
    Other,
}

/// A terminal in the server's list of them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSummary {
    pub thread_id: ThreadId,
    pub terminal_id: String,
    pub status: SessionStatus,
    #[serde(default)]
    pub has_running_subprocess: bool,
    #[serde(default)]
    pub label: String,
}

/// One item of a [`SUBSCRIBE_TERMINAL_METADATA`] stream.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum MetadataEvent {
    /// Every terminal, in place of what came before.
    Snapshot {
        terminals: Vec<TerminalSummary>,
    },
    Upsert {
        terminal: TerminalSummary,
    },
    #[serde(rename_all = "camelCase")]
    Remove {
        thread_id: ThreadId,
        terminal_id: String,
    },
    #[serde(other)]
    Other,
}
