//! Viewer grids and resizing the PTY to the shared grid.

use std::sync::Arc;

use crate::util::LockExt;
use crate::viewers::{Grid, Viewers};

use super::{
    TerminalManager, error::TerminalError, event::TerminalEvent, input::ResizeInput,
    session::SessionKey, session::SessionStatus,
};

impl TerminalManager {
    pub(super) fn retain_viewer(&self, viewer_key: &str, viewer_id: &str, grid: Option<Grid>) {
        let mut viewers = self.viewers.lock_unpoisoned();
        viewers
            .entry(viewer_key.to_owned())
            .or_default()
            .retain(viewer_id, grid);
    }

    pub(super) fn release_viewer(&self, viewer_key: &str, viewer_id: &str) -> bool {
        let mut viewers = self.viewers.lock_unpoisoned();
        let Some(entry) = viewers.get_mut(viewer_key) else {
            return false;
        };
        let left = entry.release(viewer_id);
        if entry.shared_grid().is_none() {
            // Keep map clean only when empty; `Viewers` tracks stream counts internally.
        }
        left
    }

    pub(super) fn shared_grid(&self, viewer_key: &str) -> Option<Grid> {
        self.viewers
            .lock_unpoisoned()
            .get(viewer_key)
            .and_then(Viewers::shared_grid)
    }

    pub(super) fn accepts_query_reply(&self, viewer_key: &str, viewer_id: Option<&str>) -> bool {
        let mut viewers = self.viewers.lock_unpoisoned();
        match viewers.get_mut(viewer_key) {
            Some(entry) => entry.accepts_reply(viewer_id),
            None => viewer_id.is_none(),
        }
    }

    pub(super) fn apply_shared_grid(&self, thread_id: &str, terminal_id: &str) {
        let key = SessionKey::new(thread_id, terminal_id);
        let Some(shared) = self.shared_grid(&key.viewer_key()) else {
            return;
        };
        {
            let mut sessions = self.sessions.lock_unpoisoned();
            let Some(session) = sessions.get_mut(&key) else {
                return;
            };
            let Some(pty) = session.pty.as_ref() else {
                return;
            };
            if session.status != SessionStatus::Running
                || (session.cols == shared.cols && session.rows == shared.rows)
            {
                return;
            }
            if pty.resize(shared).is_err() {
                return;
            }
            session.cols = shared.cols;
            session.rows = shared.rows;
            let seq = session.advance_sequence();
            self.publish_event(TerminalEvent::Activity {
                thread_id: session.thread_id.clone(),
                terminal_id: session.terminal_id.clone(),
                sequence: seq,
                has_running_subprocess: session.has_running_subprocess,
                label: session.label(),
                cols: Some(shared.cols),
                rows: Some(shared.rows),
            });
        }
    }

    pub async fn resize(
        self: &Arc<Self>,
        input: ResizeInput,
        viewer_id: Option<&str>,
    ) -> Result<(), TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let _guard = lock.lock().await;
        self.resize_locked(input, viewer_id)
    }

    pub(super) fn resize_locked(
        &self,
        input: ResizeInput,
        viewer_id: Option<&str>,
    ) -> Result<(), TerminalError> {
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let viewer_key = key.viewer_key();
        let grid = Grid {
            cols: input.cols,
            rows: input.rows,
        };
        let target_grid = {
            let mut viewers = self.viewers.lock_unpoisoned();
            match viewers.get_mut(&viewer_key) {
                Some(entry) => match entry.resize(viewer_id, grid) {
                    Some(g) => g,
                    None => return Ok(()),
                },
                None => grid,
            }
        };

        {
            let mut sessions = self.sessions.lock_unpoisoned();
            let Some(session) = sessions.get_mut(&key) else {
                return Ok(());
            };
            let Some(pty) = session.pty.as_ref() else {
                return Ok(());
            };
            if session.status != SessionStatus::Running
                || (session.cols == target_grid.cols && session.rows == target_grid.rows)
            {
                return Ok(());
            }
            if let Err(err) = pty.resize(target_grid) {
                return Err(TerminalError::Resize {
                    thread_id: session.thread_id.clone(),
                    terminal_id: session.terminal_id.clone(),
                    terminal_pid: pty.pid,
                    cols: target_grid.cols,
                    rows: target_grid.rows,
                    cause: err.to_string(),
                });
            }
            session.cols = target_grid.cols;
            session.rows = target_grid.rows;
            let seq = session.advance_sequence();
            self.publish_event(TerminalEvent::Activity {
                thread_id: session.thread_id.clone(),
                terminal_id: session.terminal_id.clone(),
                sequence: seq,
                has_running_subprocess: session.has_running_subprocess,
                label: session.label(),
                cols: Some(target_grid.cols),
                rows: Some(target_grid.rows),
            });
        }
        Ok(())
    }
}
