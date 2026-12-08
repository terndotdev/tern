//! Attaching viewers: opening or reusing a session for a stream.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::OwnedMutexGuard;

use crate::util::LockExt;
use crate::viewers::Grid;

use super::TerminalManager;
use super::error::TerminalError;
use super::input::{AttachInput, OpenInput};
use super::session::{SessionKey, SessionStatus};
use super::streams::AttachStream;

pub(super) fn apply_attach_snapshot_retention(
    mut snapshot: Value,
    max_history_bytes: Option<usize>,
    supports_snapshot_sequence_state: bool,
) -> Value {
    let Some(max_bytes) = max_history_bytes else {
        return snapshot;
    };
    let Some(history) = snapshot.get("history").and_then(Value::as_str) else {
        return snapshot;
    };
    let retained = crate::history::retain_snapshot(history, max_bytes);
    snapshot["history"] = json!(retained.history);
    if supports_snapshot_sequence_state && let Some(state) = retained.sequence_state {
        snapshot["historySequenceState"] = json!(state);
    }
    snapshot
}

pub(super) struct AttachGuard {
    pub(super) manager: Arc<TerminalManager>,
    pub(super) sub_id: u64,
    pub(super) viewer_key: String,
    pub(super) viewer_id: String,
    pub(super) thread_id: String,
    pub(super) terminal_id: String,
    pub(super) armed: bool,
}

impl Drop for AttachGuard {
    fn drop(&mut self) {
        if self.armed {
            self.manager.remove_subscriber(self.sub_id);
            if self
                .manager
                .release_viewer(&self.viewer_key, &self.viewer_id)
            {
                self.manager
                    .apply_shared_grid(&self.thread_id, &self.terminal_id);
            }
        }
    }
}

impl TerminalManager {
    pub async fn attach_stream(
        self: &Arc<Self>,
        input: AttachInput,
        viewer_id: &str,
    ) -> Result<AttachStream, TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let guard = lock.lock_owned().await;
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let viewer_key = key.viewer_key();
        let grid = input
            .cols
            .zip(input.rows)
            .map(|(cols, rows)| Grid { cols, rows });
        // Register viewer and subscriber under a cancellation-safe guard so dropping this future
        // mid-flight releases both instead of leaving a phantom viewer grid behind.
        self.retain_viewer(&viewer_key, viewer_id, grid);
        let (sub_id, raw_rx) = self.register_raw_subscriber();
        let mut attach_guard = AttachGuard {
            manager: self.clone(),
            sub_id,
            viewer_key: viewer_key.clone(),
            viewer_id: viewer_id.to_owned(),
            thread_id: input.thread_id.clone(),
            terminal_id: input.terminal_id.clone(),
            armed: true,
        };
        let (initial_snapshot, _thread_guard) = self.attach_locked_inner(&input, guard).await?;
        let stream = self.open_stream_subscription(
            sub_id,
            raw_rx,
            input.thread_id,
            input.terminal_id,
            initial_snapshot,
            Some((viewer_key, viewer_id.to_owned())),
        );
        attach_guard.armed = false;
        Ok(stream)
    }

    async fn attach_locked_inner(
        self: &Arc<Self>,
        input: &AttachInput,
        guard: OwnedMutexGuard<()>,
    ) -> Result<(Option<Value>, OwnedMutexGuard<()>), TerminalError> {
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let existing = self.sessions.lock_unpoisoned().get(&key).map(|s| {
            (
                s.pty.is_some(),
                s.status,
                s.snapshot(input.supports_snapshot_sequence_state),
            )
        });
        let Some((has_pty, status, snap)) = existing else {
            if input.resume && self.closed_keys.lock_unpoisoned().contains(&key) {
                return Ok((None, guard));
            }
            let cwd = input.cwd.clone().ok_or_else(|| key.lookup_error())?;
            return self.open_for_attach(input, cwd, guard).await;
        };
        if !input.resume
            && !has_pty
            && input.restart_if_not_running
            && let Some(cwd) = input.cwd.clone()
        {
            return self.open_for_attach(input, cwd, guard).await;
        }

        let snap = if has_pty && status == SessionStatus::Running {
            self.apply_shared_grid(&input.thread_id, &input.terminal_id);
            self.sessions
                .lock_unpoisoned()
                .get(&key)
                .map(|s| s.snapshot(input.supports_snapshot_sequence_state))
                .unwrap_or(snap)
        } else {
            snap
        };
        Ok((Some(input.retained_snapshot(snap)), guard))
    }

    /// Opens or restarts the session an attach asked for, keeping the thread lock.
    async fn open_for_attach(
        self: &Arc<Self>,
        input: &AttachInput,
        cwd: String,
        guard: OwnedMutexGuard<()>,
    ) -> Result<(Option<Value>, OwnedMutexGuard<()>), TerminalError> {
        let env =
            self.resolve_launch_env(input.provider_instance_id.as_deref(), input.env.clone())?;
        let open = OpenInput {
            thread_id: input.thread_id.clone(),
            terminal_id: input.terminal_id.clone(),
            cwd,
            worktree_path: input.worktree_path.clone(),
            cols: input.cols,
            rows: input.rows,
            env,
            provider_instance_id: input.provider_instance_id.clone(),
            stop_on_settle: input.stop_on_settle.unwrap_or(false),
        };
        let (snap, guard) = self
            .open_locked_detached(open, input.supports_snapshot_sequence_state, guard)
            .await?;
        Ok((Some(input.retained_snapshot(snap)), guard))
    }
}

impl AttachInput {
    /// The snapshot cut down to the history this attach asked for.
    fn retained_snapshot(&self, snapshot: Value) -> Value {
        apply_attach_snapshot_retention(
            snapshot,
            self.max_history_bytes,
            self.supports_snapshot_sequence_state,
        )
    }
}
