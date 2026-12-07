use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::sync::oneshot;

use crate::viewers::Grid;

use super::attach::{AttachGuard, apply_attach_snapshot_retention};
use super::streams::should_forward_stream_event;
use super::*;

mod attach;
mod history;
mod paste;

fn manager_in(dir: &Path) -> Arc<TerminalManager> {
    TerminalManager::new(dir.join("logs"), None, PortDiscovery::new()).unwrap()
}

fn open_input(thread_id: &str, terminal_id: &str, cwd: &Path) -> OpenInput {
    OpenInput {
        thread_id: thread_id.into(),
        terminal_id: terminal_id.into(),
        cwd: cwd.to_string_lossy().into_owned(),
        worktree_path: None,
        cols: Some(80),
        rows: Some(24),
        env: None,
        provider_instance_id: None,
        stop_on_settle: false,
    }
}

fn attach_input(thread_id: &str, terminal_id: &str, cwd: &Path) -> AttachInput {
    AttachInput {
        thread_id: thread_id.into(),
        terminal_id: terminal_id.into(),
        cwd: Some(cwd.to_string_lossy().into_owned()),
        worktree_path: None,
        cols: Some(80),
        rows: Some(24),
        env: None,
        provider_instance_id: None,
        stop_on_settle: None,
        restart_if_not_running: false,
        resume: false,
        max_history_bytes: None,
        supports_snapshot_sequence_state: false,
    }
}

fn write_input(thread_id: &str, terminal_id: &str, data: impl Into<String>) -> WriteInput {
    WriteInput {
        thread_id: thread_id.into(),
        terminal_id: terminal_id.into(),
        data: data.into(),
        bracketed_paste: None,
        plain_write: None,
        binary: false,
        reply: false,
        expected_pid: None,
    }
}

fn split_write(
    thread_id: &str,
    terminal_id: &str,
    data: impl Into<String>,
    phase: WritePhase,
) -> WriteInput {
    WriteInput {
        plain_write: Some(phase),
        ..write_input(thread_id, terminal_id, data)
    }
}
