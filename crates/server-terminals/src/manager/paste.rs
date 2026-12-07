//! Writes, including split and bracketed pastes and their idle timeout.

use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use tokio::sync::Notify;

use crate::util::{LockExt, utf8_tail};

use super::{
    TerminalManager, error::TerminalError, input::WriteInput, input::WritePhase,
    session::SessionKey, session::SessionStatus,
};

const BRACKETED_PASTE_END: &str = "\x1b[201~";
const BRACKETED_PASTE_START: &str = "\x1b[200~";
const PASTE_IDLE_TIMEOUT: Duration = Duration::from_millis(15_000);

pub(super) struct ActivePaste {
    pub(super) owner: String,
    pub(super) bracketed: bool,
    pub(super) last_write: Instant,
    pub(super) trailing_data: String,
    pub(super) finished: Arc<Notify>,
}

/// The tail of a paste that could begin the closing marker split across writes.
pub(super) fn paste_end_overlap(data: &str) -> &str {
    utf8_tail(data, BRACKETED_PASTE_END.len() - 1)
}

impl TerminalManager {
    pub(super) async fn release_paste(&self, instance_id: u64) {
        let lock = self.active_pastes.lock_unpoisoned().remove(&instance_id);
        if let Some(lock) = lock {
            let mut guard = lock.lock().await;
            if let Some(paste) = guard.take() {
                paste.finished.notify_waiters();
            }
        }
    }

    pub async fn write(
        self: &Arc<Self>,
        input: WriteInput,
        viewer_id: Option<&str>,
    ) -> Result<(), TerminalError> {
        let key = SessionKey::new(&input.thread_id, &input.terminal_id);
        let phase = input.bracketed_paste.or(input.plain_write);
        let bracketed = input.bracketed_paste.is_some();

        let (pty, pid, instance_id) = {
            let sessions = self.sessions.lock_unpoisoned();
            let Some(session) = sessions.get(&key) else {
                return Err(if input.expected_pid.is_some() {
                    TerminalError::ProcessChanged
                } else {
                    TerminalError::SessionLookup {
                        thread_id: input.thread_id,
                        terminal_id: input.terminal_id,
                    }
                });
            };
            if let Some(expected) = input.expected_pid
                && (session.pid != Some(expected) || session.status != SessionStatus::Running)
            {
                return Err(TerminalError::ProcessChanged);
            }
            let Some(pty) = session.pty.as_ref() else {
                if session.status == SessionStatus::Exited {
                    return Ok(());
                }
                return Err(TerminalError::NotRunning {
                    thread_id: input.thread_id,
                    terminal_id: input.terminal_id,
                });
            };
            if session.status != SessionStatus::Running {
                if session.status == SessionStatus::Exited {
                    return Ok(());
                }
                return Err(TerminalError::NotRunning {
                    thread_id: input.thread_id,
                    terminal_id: input.terminal_id,
                });
            }
            (pty.clone(), pty.pid, session.process_instance_id)
        };

        if input.reply && !self.accepts_query_reply(&key.viewer_key(), viewer_id) {
            return Ok(());
        }

        let write_err = |cause: String| TerminalError::Write {
            thread_id: input.thread_id.clone(),
            terminal_id: input.terminal_id.clone(),
            terminal_pid: pid,
            cause,
        };

        if phase.is_some()
            && (viewer_id.is_none()
                || input.binary
                || input.reply
                || (input.bracketed_paste.is_some() && input.plain_write.is_some()))
        {
            return Err(write_err("Invalid split terminal write".to_owned()));
        }

        let write_data = |data: &str, binary: bool| {
            {
                let mut sessions = self.sessions.lock_unpoisoned();
                if let Some(s) = sessions.get_mut(&key) {
                    s.input_count += 1;
                }
            }
            let bytes: Vec<u8> = if binary {
                data.encode_utf16().map(|u| (u & 0xff) as u8).collect()
            } else {
                data.as_bytes().to_vec()
            };
            let pty = pty.clone();
            let thread_id = input.thread_id.clone();
            let terminal_id = input.terminal_id.clone();
            async move {
                pty.write_bytes(bytes)
                    .await
                    .map_err(|e| TerminalError::Write {
                        thread_id,
                        terminal_id,
                        terminal_pid: pid,
                        cause: e.to_string(),
                    })
            }
        };

        let Some(phase) = phase else {
            // Wait for any active paste on this process to finish before normal writes.
            self.wait_active_paste(instance_id, &key, pid).await?;
            return write_data(&input.data, input.binary).await;
        };

        let viewer = viewer_id.expect("checked above");
        let paste_lock = self
            .active_pastes
            .lock_unpoisoned()
            .get(&instance_id)
            .cloned();
        let Some(paste_lock) = paste_lock else {
            return Err(TerminalError::NotRunning {
                thread_id: input.thread_id,
                terminal_id: input.terminal_id,
            });
        };

        match phase {
            WritePhase::Continue | WritePhase::End | WritePhase::Abort => {
                let mut guard = paste_lock.lock().await;
                let Some(paste) = guard.as_mut() else {
                    if phase == WritePhase::Abort {
                        return Ok(());
                    }
                    return Err(write_err(
                        "Split terminal write is no longer active".to_owned(),
                    ));
                };
                if paste.owner != viewer || paste.bracketed != bracketed {
                    if phase == WritePhase::Abort {
                        return Ok(());
                    }
                    return Err(write_err(
                        "Split terminal write is no longer active".to_owned(),
                    ));
                }
                if bracketed
                    && phase == WritePhase::End
                    && !format!("{}{}", paste.trailing_data, input.data)
                        .ends_with(BRACKETED_PASTE_END)
                {
                    return Err(write_err("Missing end of bracketed paste".to_owned()));
                }
                paste.last_write = Instant::now();
                if phase == WritePhase::Continue {
                    write_data(&input.data, false).await?;
                    let combined = format!("{}{}", paste.trailing_data, input.data);
                    paste.trailing_data = paste_end_overlap(&combined).to_owned();
                    return Ok(());
                }
                if phase != WritePhase::Abort || bracketed {
                    let payload = if phase == WritePhase::Abort {
                        BRACKETED_PASTE_END
                    } else {
                        &input.data
                    };
                    write_data(payload, false).await?;
                }
                if let Some(finished_paste) = guard.take() {
                    finished_paste.finished.notify_waiters();
                }
                Ok(())
            }
            WritePhase::Start => {
                let mut guard = loop {
                    let guard = paste_lock.clone().lock_owned().await;
                    match guard.as_ref() {
                        Some(active) if active.owner == viewer => {
                            return Err(write_err(
                                "Split terminal write already active".to_owned(),
                            ));
                        }
                        Some(active) => {
                            let notify = active.finished.clone();
                            let notified = notify.notified();
                            tokio::pin!(notified);
                            // Register while `paste_lock` is held so `notify_waiters()` cannot fire
                            // between dropping the lock and starting to await.
                            notified.as_mut().enable();
                            drop(guard);
                            notified.await;
                        }
                        None => break guard,
                    }
                    let alive = self.sessions.lock_unpoisoned().get(&key).is_some_and(|s| {
                        s.process_instance_id == instance_id && s.status == SessionStatus::Running
                    });
                    if !alive {
                        return Err(TerminalError::NotRunning {
                            thread_id: input.thread_id,
                            terminal_id: input.terminal_id,
                        });
                    }
                };
                if bracketed && !input.data.starts_with(BRACKETED_PASTE_START) {
                    return Err(write_err("Missing start of bracketed paste".to_owned()));
                }
                // A cancelled request must not leave the opening marker written without an owner
                // or a timeout to close it, so the write and the paste setup run as one task.
                let initial_write = write_data(&input.data, false);
                let trailing_data = paste_end_overlap(&input.data).to_owned();
                let owner = viewer.to_owned();
                let manager = Arc::downgrade(self);
                let paste_lock_clone = paste_lock.clone();
                let key_clone = key.clone();
                let pty_clone = pty.clone();
                let setup = tokio::spawn(async move {
                    initial_write.await?;
                    let finished = Arc::new(Notify::new());
                    *guard = Some(ActivePaste {
                        owner,
                        bracketed,
                        last_write: Instant::now(),
                        trailing_data,
                        finished: finished.clone(),
                    });
                    drop(guard);
                    tokio::spawn(async move {
                        loop {
                            let sleep_for = {
                                let guard = paste_lock_clone.lock().await;
                                let Some(paste) = guard.as_ref() else {
                                    return;
                                };
                                let elapsed = paste.last_write.elapsed();
                                if elapsed >= PASTE_IDLE_TIMEOUT {
                                    if paste.bracketed {
                                        let _ = pty_clone
                                            .write_bytes(BRACKETED_PASTE_END.as_bytes().to_vec())
                                            .await;
                                    }
                                    break;
                                }
                                PASTE_IDLE_TIMEOUT - elapsed
                            };
                            tokio::select! {
                                () = tokio::time::sleep(sleep_for) => {}
                                () = finished.notified() => return,
                            }
                            let Some(manager) = manager.upgrade() else {
                                return;
                            };
                            let still_same = manager
                                .sessions
                                .lock_unpoisoned()
                                .get(&key_clone)
                                .is_some_and(|s| s.process_instance_id == instance_id);
                            if !still_same {
                                return;
                            }
                        }
                        let mut guard = paste_lock_clone.lock().await;
                        if let Some(paste) = guard.take() {
                            paste.finished.notify_waiters();
                        }
                    });
                    Ok(())
                });
                match setup.await {
                    Ok(result) => result,
                    Err(error) => Err(write_err(error.to_string())),
                }
            }
        }
    }

    pub(super) async fn wait_active_paste(
        &self,
        instance_id: u64,
        key: &SessionKey,
        _pid: u32,
    ) -> Result<(), TerminalError> {
        let Some(paste_lock) = self
            .active_pastes
            .lock_unpoisoned()
            .get(&instance_id)
            .cloned()
        else {
            return Ok(());
        };
        loop {
            let guard = paste_lock.lock().await;
            let Some(active) = guard.as_ref() else {
                return Ok(());
            };
            let notify = active.finished.clone();
            let notified = notify.notified();
            tokio::pin!(notified);
            // Register while `paste_lock` is held so `notify_waiters()` cannot fire
            // between dropping the lock and starting to await.
            notified.as_mut().enable();
            drop(guard);
            notified.await;
            let alive = self.sessions.lock_unpoisoned().get(key).is_some_and(|s| {
                s.process_instance_id == instance_id && s.status == SessionStatus::Running
            });
            if !alive {
                return Err(TerminalError::NotRunning {
                    thread_id: key.thread_id.clone(),
                    terminal_id: key.terminal_id.clone(),
                });
            }
        }
    }
}
