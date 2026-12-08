//! Writes, including split and bracketed pastes and their idle timeout.

use std::future::Future;
use std::ops::Deref;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use crate::pty::PtyHandle;
use crate::util::{LockExt, utf8_tail};

use super::TerminalManager;
use super::error::TerminalError;
use super::input::{WriteInput, WritePhase};
use super::session::{SessionKey, SessionStatus};

const BRACKETED_PASTE_END: &str = "\x1b[201~";
const BRACKETED_PASTE_START: &str = "\x1b[200~";
const PASTE_IDLE_TIMEOUT: Duration = Duration::from_millis(15_000);

/// The split write one process is taking, shared by its writes and its idle timeout.
pub(super) type PasteSlot = Arc<tokio::sync::Mutex<Option<ActivePaste>>>;

pub(super) struct ActivePaste {
    pub(super) owner: String,
    pub(super) bracketed: bool,
    pub(super) last_write: Instant,
    pub(super) trailing_data: String,
    pub(super) finished: Arc<Notify>,
}

impl ActivePaste {
    /// Whether this is the paste that `finished` belongs to, rather than one started after it.
    fn is(&self, finished: &Arc<Notify>) -> bool {
        Arc::ptr_eq(&self.finished, finished)
    }

    /// Ends the paste in `slot`, if any, and wakes the writes waiting for it.
    fn finish(slot: &mut Option<Self>) {
        if let Some(paste) = slot.take() {
            paste.finished.notify_waiters();
        }
    }
}

/// The tail of a paste that could begin the closing marker split across writes.
fn paste_end_overlap(data: &str) -> &str {
    utf8_tail(data, BRACKETED_PASTE_END.len() - 1)
}

/// Waits until the paste `guard` holds finishes. It registers while the slot is still locked,
/// so a `notify_waiters()` between unlocking and awaiting cannot be missed.
async fn wait_for_paste(guard: impl Deref<Target = Option<ActivePaste>>) {
    let Some(active) = guard.as_ref() else {
        return;
    };
    let notify = active.finished.clone();
    let notified = notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    drop(guard);
    notified.await;
}

/// Writes one request's data to its PTY and counts each write as terminal input.
struct PtyWriter<'a> {
    manager: &'a TerminalManager,
    key: &'a SessionKey,
    pty: &'a Arc<PtyHandle>,
}

impl PtyWriter<'_> {
    fn error(&self, cause: impl Into<String>) -> TerminalError {
        TerminalError::Write {
            thread_id: self.key.thread_id.clone(),
            terminal_id: self.key.terminal_id.clone(),
            terminal_pid: self.pty.pid,
            cause: cause.into(),
        }
    }

    /// Counts the input now and returns the write, which owns what it needs so it can outlive
    /// the request.
    fn write(
        &self,
        data: &str,
        binary: bool,
    ) -> impl Future<Output = Result<(), TerminalError>> + Send + use<> {
        if let Some(session) = self.manager.sessions.lock_unpoisoned().get_mut(self.key) {
            session.input_count += 1;
        }
        let bytes: Vec<u8> = if binary {
            data.encode_utf16().map(|u| (u & 0xff) as u8).collect()
        } else {
            data.as_bytes().to_vec()
        };
        let pty = self.pty.clone();
        let key = self.key.clone();
        async move {
            pty.write_bytes(bytes)
                .await
                .map_err(|e| TerminalError::Write {
                    thread_id: key.thread_id,
                    terminal_id: key.terminal_id,
                    terminal_pid: pty.pid,
                    cause: e.to_string(),
                })
        }
    }
}

impl TerminalManager {
    pub(super) async fn release_paste(&self, instance_id: u64) {
        let slot = self.active_pastes.lock_unpoisoned().remove(&instance_id);
        if let Some(slot) = slot {
            ActivePaste::finish(&mut *slot.lock().await);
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
        let Some((pty, instance_id)) = self.write_target(&key, input.expected_pid)? else {
            return Ok(());
        };
        if input.reply && !self.accepts_query_reply(&key.viewer_key(), viewer_id) {
            return Ok(());
        }
        let writer = PtyWriter {
            manager: self,
            key: &key,
            pty: &pty,
        };
        if phase.is_some()
            && (viewer_id.is_none()
                || input.binary
                || input.reply
                || (input.bracketed_paste.is_some() && input.plain_write.is_some()))
        {
            return Err(writer.error("Invalid split terminal write"));
        }

        let Some(phase) = phase else {
            return self
                .write_between_pastes(instance_id, &key, || {
                    writer.write(&input.data, input.binary)
                })
                .await;
        };
        let viewer = viewer_id.expect("checked above");
        let Some(slot) = self
            .active_pastes
            .lock_unpoisoned()
            .get(&instance_id)
            .cloned()
        else {
            return Err(key.not_running());
        };
        if phase == WritePhase::Start {
            self.start_paste(&writer, slot, instance_id, viewer, bracketed, &input.data)
                .await
        } else {
            continue_paste(&writer, &slot, viewer, bracketed, phase, &input.data).await
        }
    }

    /// The PTY and process instance a write goes to, or `None` when the terminal already
    /// exited and the write is dropped.
    fn write_target(
        &self,
        key: &SessionKey,
        expected_pid: Option<u32>,
    ) -> Result<Option<(Arc<PtyHandle>, u64)>, TerminalError> {
        let sessions = self.sessions.lock_unpoisoned();
        let Some(session) = sessions.get(key) else {
            return Err(if expected_pid.is_some() {
                TerminalError::ProcessChanged
            } else {
                key.lookup_error()
            });
        };
        if let Some(expected) = expected_pid
            && (session.pid != Some(expected) || session.status != SessionStatus::Running)
        {
            return Err(TerminalError::ProcessChanged);
        }
        match &session.pty {
            Some(pty) if session.status == SessionStatus::Running => {
                Ok(Some((pty.clone(), session.process_instance_id)))
            }
            _ if session.status == SessionStatus::Exited => Ok(None),
            _ => Err(key.not_running()),
        }
    }

    fn is_running_instance(&self, key: &SessionKey, instance_id: u64) -> bool {
        self.sessions
            .lock_unpoisoned()
            .get(key)
            .is_some_and(|s| s.runs_instance(instance_id))
    }

    /// Starts `viewer`'s split write once no other viewer's paste holds the process.
    async fn start_paste(
        self: &Arc<Self>,
        writer: &PtyWriter<'_>,
        slot: PasteSlot,
        instance_id: u64,
        viewer: &str,
        bracketed: bool,
        data: &str,
    ) -> Result<(), TerminalError> {
        // Checked under the guard: the process can exit while this waits for the slot.
        let mut guard = loop {
            let guard = slot.clone().lock_owned().await;
            if !self.is_running_instance(writer.key, instance_id) {
                return Err(writer.key.not_running());
            }
            match guard.as_ref() {
                None => break guard,
                Some(active) if active.owner == viewer => {
                    return Err(writer.error("Split terminal write already active"));
                }
                Some(_) => wait_for_paste(guard).await,
            }
        };
        if bracketed && !data.starts_with(BRACKETED_PASTE_START) {
            return Err(writer.error("Missing start of bracketed paste"));
        }
        // A cancelled request must not leave the opening marker written without an owner
        // or a timeout to close it, so the write and the paste setup run as one task.
        let initial_write = writer.write(data, false);
        let trailing_data = paste_end_overlap(data).to_owned();
        let owner = viewer.to_owned();
        let timeout = IdlePaste {
            manager: Arc::downgrade(self),
            slot,
            key: writer.key.clone(),
            pty: writer.pty.clone(),
            instance_id,
        };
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
            tokio::spawn(timeout.expire(finished));
            Ok(())
        });
        setup
            .await
            .unwrap_or_else(|error| Err(writer.error(error.to_string())))
    }

    /// Runs a normal write once no paste holds the process. The slot stays locked until the
    /// write is done, as upstream checks and writes in one synchronous step, so another
    /// viewer's paste cannot start between the check and the write and take this input inside.
    pub(super) async fn write_between_pastes<W>(
        &self,
        instance_id: u64,
        key: &SessionKey,
        write: impl FnOnce() -> W,
    ) -> Result<(), TerminalError>
    where
        W: Future<Output = Result<(), TerminalError>>,
    {
        let Some(slot) = self
            .active_pastes
            .lock_unpoisoned()
            .get(&instance_id)
            .cloned()
        else {
            return write().await;
        };
        loop {
            let guard = slot.lock().await;
            if !self.is_running_instance(key, instance_id) {
                return Err(key.not_running());
            }
            if guard.is_none() {
                let written = write().await;
                drop(guard);
                return written;
            }
            wait_for_paste(guard).await;
        }
    }
}

/// Continues, ends or aborts the split write `viewer` started.
async fn continue_paste(
    writer: &PtyWriter<'_>,
    slot: &PasteSlot,
    viewer: &str,
    bracketed: bool,
    phase: WritePhase,
    data: &str,
) -> Result<(), TerminalError> {
    let mut guard = slot.clone().lock_owned().await;
    let Some(paste) = guard
        .as_mut()
        .filter(|paste| paste.owner == viewer && paste.bracketed == bracketed)
    else {
        if phase == WritePhase::Abort {
            return Ok(());
        }
        return Err(writer.error("Split terminal write is no longer active"));
    };
    if bracketed
        && phase == WritePhase::End
        && !format!("{}{data}", paste.trailing_data).ends_with(BRACKETED_PASTE_END)
    {
        return Err(writer.error("Missing end of bracketed paste"));
    }
    paste.last_write = Instant::now();
    let trailing_data = paste_end_overlap(&format!("{}{data}", paste.trailing_data)).to_owned();
    let payload = match phase {
        WritePhase::Abort if bracketed => Some(BRACKETED_PASTE_END),
        WritePhase::Abort => None,
        _ => Some(data),
    };
    // A cancelled request must not leave its write queued while the paste stays as it was,
    // with an End written but the slot still held, so the write and the change run as one task.
    let write = payload.map(|payload| writer.write(payload, false));
    let done = tokio::spawn(async move {
        if let Some(write) = write {
            write.await?;
        }
        if phase == WritePhase::Continue {
            if let Some(paste) = guard.as_mut() {
                paste.trailing_data = trailing_data;
            }
        } else {
            ActivePaste::finish(&mut guard);
        }
        Ok(())
    });
    done.await
        .unwrap_or_else(|error| Err(writer.error(error.to_string())))
}

/// What a paste's idle timeout needs to close the paste on its process.
pub(super) struct IdlePaste {
    pub(super) manager: Weak<TerminalManager>,
    pub(super) slot: PasteSlot,
    pub(super) key: SessionKey,
    pub(super) pty: Arc<PtyHandle>,
    pub(super) instance_id: u64,
}

impl IdlePaste {
    /// Closes the paste `finished` belongs to once its writer stopped: after
    /// `PASTE_IDLE_TIMEOUT` without a write, a bracketed paste gets its closing marker and the
    /// slot is freed, under one guard so no End or Start can come between. It stops when the
    /// paste finishes or another takes the slot, and releases it when the process is replaced,
    /// as upstream's `activePastes.get(process) === paste` checks.
    pub(super) async fn expire(self, finished: Arc<Notify>) {
        loop {
            // Registered before the slot is read, so a finish in between is not missed.
            let notified = finished.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let sleep_for = {
                let mut guard = self.slot.lock().await;
                let Some(paste) = guard.as_ref().filter(|paste| paste.is(&finished)) else {
                    return;
                };
                let elapsed = paste.last_write.elapsed();
                if elapsed >= PASTE_IDLE_TIMEOUT {
                    if paste.bracketed {
                        let _ = self
                            .pty
                            .write_bytes(BRACKETED_PASTE_END.as_bytes().to_vec())
                            .await;
                    }
                    ActivePaste::finish(&mut guard);
                    return;
                }
                PASTE_IDLE_TIMEOUT - elapsed
            };
            tokio::select! {
                () = tokio::time::sleep(sleep_for) => {}
                () = notified => return,
            }
            let Some(manager) = self.manager.upgrade() else {
                return;
            };
            if !manager.is_running_instance(&self.key, self.instance_id) {
                break;
            }
        }
        let mut guard = self.slot.lock().await;
        if guard.as_ref().is_some_and(|paste| paste.is(&finished)) {
            ActivePaste::finish(&mut guard);
        }
    }
}
