//! Clearing, closing and shutting down sessions.

use std::sync::Arc;

use crate::process::{escalate_kill, inspect_terminal_subprocess, snapshot_process_table};
use crate::pty::PtyHandle;
use crate::util::LockExt;

use super::{
    TerminalManager, error::TerminalError, event::TerminalEvent, input::ClearInput,
    input::CloseInput, session::SessionKey, session::SessionStatus,
};

impl TerminalManager {
    pub async fn clear(self: &Arc<Self>, input: ClearInput) -> Result<(), TerminalError> {
        let lock = self.thread_lock(&input.thread_id);
        let _guard = lock.lock().await;
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        {
            let mut sessions = self.sessions.lock_unpoisoned();
            let Some(session) = sessions.get_mut(&key) else {
                return Err(TerminalError::SessionLookup {
                    thread_id: input.thread_id,
                    terminal_id: input.terminal_id,
                });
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

    pub(super) async fn close_session(
        &self,
        thread_id: &str,
        terminal_id: &str,
        delete_history: bool,
    ) {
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
        let running: Vec<(String, u32, Option<String>, u64)> = {
            self.sessions
                .lock_unpoisoned()
                .values()
                .filter_map(|s| {
                    if s.thread_id == thread_id
                        && s.status == SessionStatus::Running
                        && let Some(pid) = s.pid
                        && terminal_id.is_none_or(|id| id == s.terminal_id)
                    {
                        Some((
                            s.terminal_id.clone(),
                            pid,
                            s.shell.clone(),
                            s.activity_mark(),
                        ))
                    } else {
                        None
                    }
                })
                .collect()
        };
        if running.is_empty() {
            return;
        }
        let Ok(table) = tokio::task::spawn_blocking(snapshot_process_table)
            .await
            .unwrap_or_else(|e| Err(anyhow::anyhow!(e)))
        else {
            return;
        };
        for (term_id, pid, shell, mark) in running {
            let res = inspect_terminal_subprocess(&table, pid, shell.as_deref()).await;
            let same_mark = self
                .sessions
                .lock_unpoisoned()
                .get(&SessionKey::new(thread_id, &term_id))
                .is_some_and(|s| s.activity_mark() == mark);
            if !res.has_running_subprocess && same_mark {
                self.close_session(thread_id, &term_id, false).await;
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

    pub async fn shutdown(&self) {
        let taken: Vec<(SessionKey, Arc<PtyHandle>)> = {
            let mut sessions = self.sessions.lock_unpoisoned();
            sessions
                .iter_mut()
                .filter_map(|(k, s)| s.pty.take().map(|p| (k.clone(), p)))
                .collect()
        };
        for (key, pty) in taken {
            let exited = pty.exited_receiver();
            escalate_kill(pty.pid, exited, &key.thread_id, &key.terminal_id).await;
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
