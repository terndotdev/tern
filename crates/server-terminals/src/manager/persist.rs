//! Debounced history persistence.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::time::Instant;

use tokio::sync::{mpsc, oneshot};

use crate::util::LockExt;

use super::TerminalManager;
use super::session::SessionKey;

const PERSIST_DEBOUNCE: Duration = Duration::from_millis(250);

pub(super) enum PersistCommand {
    Schedule(SessionKey),
    Flush(SessionKey, oneshot::Sender<()>),
}

pub(super) fn spawn_persist_worker(
    manager: std::sync::Weak<TerminalManager>,
    mut rx: mpsc::UnboundedReceiver<PersistCommand>,
) {
    tokio::spawn(async move {
        let mut scheduled: HashMap<SessionKey, Instant> = HashMap::new();
        loop {
            let next_deadline = scheduled.values().copied().min();
            tokio::select! {
                cmd = rx.recv() => {
                    let Some(cmd) = cmd else { return };
                    match cmd {
                        PersistCommand::Schedule(key) => {
                            scheduled.entry(key).or_insert_with(|| Instant::now() + PERSIST_DEBOUNCE);
                        }
                        PersistCommand::Flush(key, done) => {
                            scheduled.remove(&key);
                            if let Some(m) = manager.upgrade() {
                                m.persist_now(&key);
                            }
                            let _ = done.send(());
                        }
                    }
                }
                () = async {
                    match next_deadline {
                        Some(deadline) => tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    let now = Instant::now();
                    let due: Vec<SessionKey> = scheduled
                        .iter()
                        .filter(|(_, d)| **d <= now)
                        .map(|(k, _)| k.clone())
                        .collect();
                    let Some(m) = manager.upgrade() else { return };
                    for key in due {
                        scheduled.remove(&key);
                        m.persist_now(&key);
                    }
                }
            }
        }
    });
}

impl TerminalManager {
    pub(super) fn queue_persist(&self, key: SessionKey) {
        self.ensure_workers_started();
        let _ = self.persist_tx.send(PersistCommand::Schedule(key));
    }

    pub(super) async fn flush_persist(&self, key: &SessionKey) {
        self.ensure_workers_started();
        let (tx, rx) = oneshot::channel();
        if self
            .persist_tx
            .send(PersistCommand::Flush(key.clone(), tx))
            .is_ok()
        {
            let _ = rx.await;
        }
    }

    pub(super) fn persist_lock(&self, key: &SessionKey) -> Arc<Mutex<()>> {
        self.persist_locks
            .lock_unpoisoned()
            .entry(key.clone())
            .or_default()
            .clone()
    }

    pub(super) fn persist_now(&self, key: &SessionKey) {
        let lock = self.persist_lock(key);
        let _guard = lock.lock_unpoisoned();
        let prev = self.persisted_cursors.lock_unpoisoned().remove(key);
        let update = {
            let sessions = self.sessions.lock_unpoisoned();
            sessions
                .get(key)
                .map(|s| s.history.persistence_update(prev))
        };
        let Some(update) = update else {
            return;
        };
        match self
            .history_store
            .write_update(&key.thread_id, &key.terminal_id, update)
        {
            Ok(cursor) => {
                self.persisted_cursors
                    .lock_unpoisoned()
                    .insert(key.clone(), cursor);
            }
            Err(error) => {
                tracing::warn!(
                    thread_id = key.thread_id,
                    terminal_id = key.terminal_id,
                    %error,
                    "failed to persist terminal history"
                );
            }
        }
    }
}
