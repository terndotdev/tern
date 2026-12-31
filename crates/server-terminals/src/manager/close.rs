//! Clearing, closing and shutting down sessions.

use std::sync::Arc;
use std::time::Duration;

use crate::process::inspect_terminal_subprocess;
use crate::pty::PtyHandle;
use crate::util::LockExt;

use super::TerminalManager;
use super::error::TerminalError;
use super::event::TerminalEvent;
use super::input::{ClearInput, CloseInput};
use super::session::SessionKey;
use super::subprocess::process_table;

/// How long the server waits for its terminals as it stops. It is twice what one that lingers gets
/// before it is ended by force, and all of them end side by side.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(12);

impl TerminalManager {
    pub async fn clear(self: &Arc<Self>, input: ClearInput) -> Result<(), TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let _guard = lock.lock().await;
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        {
            let mut sessions = self.sessions.lock_unpoisoned();
            let Some(session) = sessions.get_mut(&key) else {
                return Err(key.lookup_error());
            };
            session.history.clear();
            let seq = session.advance_sequence();
            // Publish `Cleared` while still holding `sessions` (and before awaiting persistence)
            // so concurrent PTY output can never be published ahead of this clear event.
            self.publish_event(TerminalEvent::Cleared {
                thread_id: session.thread_id.clone(),
                terminal_id: session.terminal_id.clone(),
                sequence: seq,
                pending_control_sequence: session.pending_history_control_sequence.clone(),
            });
        }
        self.flush_persist(&key).await;
        Ok(())
    }

    pub async fn close(self: &Arc<Self>, input: CloseInput) -> Result<(), TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let _guard = lock.lock().await;
        if let Some(terminal_id) = input.terminal_id {
            self.close_session(&input.thread_id, &terminal_id, input.delete_history)
                .await;
            return Ok(());
        }
        let terminal_ids: Vec<String> = {
            self.sessions
                .lock_unpoisoned()
                .keys()
                .filter(|k| k.thread_id == input.thread_id)
                .map(|k| k.terminal_id.clone())
                .collect()
        };
        for terminal_id in terminal_ids {
            self.close_session(&input.thread_id, &terminal_id, false)
                .await;
        }
        if input.delete_history
            && let Err(error) = self.history_store.delete_all_for_thread(&input.thread_id)
        {
            tracing::warn!(
                thread_id = input.thread_id,
                %error,
                "failed to delete terminal histories for thread"
            );
        }
        Ok(())
    }

    async fn close_session(&self, thread_id: &str, terminal_id: &str, delete_history: bool) {
        let key = SessionKey::new(thread_id, terminal_id);
        let closed_seq = self
            .sessions
            .lock_unpoisoned()
            .get(&key)
            .map_or(0, |s| s.event_sequence + 1);
        self.stop_process(&key).await;
        self.ports.unregister_terminal(thread_id, terminal_id);
        self.flush_persist(&key).await;

        {
            let mut sessions = self.sessions.lock_unpoisoned();
            self.closed_keys.lock_unpoisoned().insert(key.clone());
            if sessions.remove(&key).is_some() {
                self.publish_event(TerminalEvent::Closed {
                    thread_id: thread_id.to_owned(),
                    terminal_id: terminal_id.to_owned(),
                    sequence: closed_seq,
                });
            }
        }
        self.persist_locks.lock_unpoisoned().remove(&key);
        if delete_history && let Err(error) = self.history_store.delete(thread_id, terminal_id) {
            tracing::warn!(
                thread_id,
                terminal_id,
                %error,
                "failed to delete terminal history"
            );
        }
    }

    pub async fn close_idle(self: &Arc<Self>, thread_id: &str, terminal_id: Option<&str>) {
        let lock = self.thread_lock(thread_id);
        let _guard = lock.lock().await;
        let running = self.running_processes(|s| {
            s.thread_id == thread_id && terminal_id.is_none_or(|id| id == s.terminal_id)
        });
        if running.is_empty() {
            return;
        }
        let Some(table) = process_table().await else {
            return;
        };
        for process in running {
            let res =
                inspect_terminal_subprocess(&table, process.pid, process.shell.as_deref()).await;
            let same_mark = self
                .sessions
                .lock_unpoisoned()
                .get(&process.key)
                .is_some_and(|s| s.activity_mark() == process.mark);
            if !res.has_running_subprocess && same_mark {
                self.close_session(thread_id, &process.key.terminal_id, false)
                    .await;
            }
        }
    }

    pub async fn close_on_settle(self: &Arc<Self>, thread_id: &str) {
        {
            let lock = self.thread_lock(thread_id);
            let _guard = lock.lock().await;
            let stop_ids: Vec<String> = self
                .sessions
                .lock_unpoisoned()
                .values()
                .filter(|s| s.thread_id == thread_id && s.stop_on_settle)
                .map(|s| s.terminal_id.clone())
                .collect();
            for term_id in stop_ids {
                self.close_session(thread_id, &term_id, false).await;
            }
        }
        self.close_idle(thread_id, None).await;
    }

    /// Ends every terminal at once, and waits up to [`SHUTDOWN_GRACE`] for them and for the ones
    /// that were just closed: once the server is gone, nothing ends a shell that lingers.
    pub async fn shutdown(&self) {
        let taken: Vec<(SessionKey, Arc<PtyHandle>)> = {
            let mut sessions = self.sessions.lock_unpoisoned();
            sessions
                .iter_mut()
                .filter_map(|(k, s)| s.pty.take().map(|p| (k.clone(), p)))
                .collect()
        };
        for (key, pty) in taken {
            self.end_in_background(&pty, &key);
        }
        let endings = std::mem::take(&mut *self.endings.lock_unpoisoned());
        let ended = tokio::time::timeout(SHUTDOWN_GRACE, async {
            for ending in endings {
                // One that failed has said so.
                let _ = ending.await;
            }
        });
        if ended.await.is_err() {
            tracing::warn!("some terminals did not end in time, and their shells may still run");
        }
        // Flush every session (including exited ones still within the 250ms debounce window)
        // before draining state.
        let keys: Vec<SessionKey> = self.sessions.lock_unpoisoned().keys().cloned().collect();
        for key in keys {
            self.flush_persist(&key).await;
        }
        self.sessions.lock_unpoisoned().clear();
        self.persist_locks.lock_unpoisoned().clear();
    }
}
