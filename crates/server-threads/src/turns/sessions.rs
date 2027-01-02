//! Letting go of provider sessions, ported from `ProviderSessionManager.ts` (`detach`,
//! `releaseEntry`, `scheduleIdleReleaseInternal`, `releaseIfStillIdle`, `markBusy`, `markIdle`)
//! and `ProviderTurnControlService.applyThreadTitle`.
//!
//! - **Detach.** The `provider-session.detach` effect a command queued (archive, settle, a runtime
//!   mode change, delete) takes the thread off its live session. Own mode's sessions serve one
//!   thread each (`supportsMultipleProviderThreadsPerSession` is false for the bridge's drivers),
//!   so the session is then released: closed in the bridge, with no record, since no thread is
//!   attached to it any more.
//! - **Idle release.** Once a session's turn ends it is released after it stayed idle for
//!   `idleTimeoutFor`: as long as the user set (`idleAgentReleaseMinutes`), and 30 minutes at
//!   least for a driver without native resume, such as the ACP agents. A change of that holds for
//!   the sessions idle by then too. A turn that starts on it first keeps it. The release writes
//!   `provider-session.updated` with the session `stopped` for its thread, then closes it.
//! - **Titles.** A rename asks the session that holds the thread's active provider thread to
//!   take the title, when its driver has `applyThreadTitle`.
//!
//! - **Requests.** The approvals and questions a released session asked that nobody answered
//!   expire, no longer answerable, with their nodes and items cancelled.
//!
//! - **Background work.** When a session's background tasks and tool calls end with its process
//!   (`backgroundTasksEndWithProcess`, as Claude and Codex report), its release clears the task
//!   list of each provider thread it held and interrupts the tool calls and native subagents they
//!   left open.
//!
//! What the release leaves out: the pin that keeps an idle session with pending background work, which own mode does not
//! need, since a run keeps reading a session's events, and so keeps it busy, while its provider
//! thread reports background work.
//!
//! What a release decides from what it reads is `tern_server_threads_model`'s `turns::sessions`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::OptionalExtension;
use serde_json::{Map, Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tokio::time::Instant;

use super::batch::Batch;
use super::schemas;
use super::start::write_events;
use super::subagents::{self, Dying};
use super::write::{Domain, Writer};
use super::{Session, Turns};
use crate::settings::limits;
use crate::threads::thread::iso;
use crate::unwind::caught;
use tern_server_provider::{Operation, SessionRuntime};
use tern_server_threads_model::turns::sessions::{
    self as decide, cleared_tasks, expired, interrupted_tool_call, released, started_before,
};

#[derive(Debug, Clone, Copy)]
pub enum BackgroundWaitError {
    Unavailable,
    Unsupported,
    Failed,
}

struct ClosingSession<'a> {
    turns: &'a Turns,
    id: &'a str,
    _done: watch::Sender<()>,
}

impl Drop for ClosingSession<'_> {
    fn drop(&mut self) {
        if let Ok(mut closing) = self.turns.closing_sessions.lock() {
            closing.remove(self.id);
        }
        // Dropping the sender wakes every opener, including after poison.
    }
}

impl Session {
    pub(super) fn reported(&self) -> Result<Map<String, Value>, String> {
        self.provider_session
            .lock()
            .map(|payload| payload.clone())
            .map_err(|_| {
                "The provider session report is poisoned. Restart the server before retrying."
                    .to_owned()
            })
    }

    fn idle_release(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, Option<tokio::task::AbortHandle>>, String> {
        self.idle_release.lock().map_err(|_| {
            let error =
                "The provider session idle timer is poisoned. Restart the server before retrying.";
            tracing::error!(session = self.id, "{error}");
            error.to_owned()
        })
    }

    /// Whether the session's runtime has the operation.
    pub fn has_operation(&self, operation: Operation) -> bool {
        self.runtime.supports(operation)
    }

    fn cancel_idle_release(&self) {
        if let Ok(mut timer) = self.idle_release()
            && let Some(release) = timer.take()
        {
            release.abort();
        }
    }
}

impl Turns {
    /// Sets how long an idle session stays before it is released, for every driver and whatever
    /// the settings say; the harness's runs use it to see a release without waiting half an hour.
    pub fn set_session_idle_timeout(&self, timeout: Duration) {
        match self.idle_timeout.lock() {
            Ok(mut configured) => *configured = Some(timeout),
            Err(_) => tracing::error!("the provider idle timeout configuration is poisoned"),
        }
    }

    /// How long the session stays idle as it is set now, `None` until something else ends it.
    fn idle_timeout(&self, session: &Session) -> Option<Duration> {
        let set = match self.idle_timeout.lock() {
            Ok(configured) => *configured,
            Err(_) => {
                tracing::error!(
                    "the provider idle timeout configuration is poisoned; using the settings"
                );
                None
            }
        };
        if set.is_some() {
            return set;
        }
        let minutes = limits::IDLE_AGENTS.of(&self.settings());
        decide::idle_timeout(minutes, || match session.reported() {
            Ok(payload) => decide::supports_native_resume(&payload),
            Err(error) => {
                tracing::warn!(session = session.id, %error);
                false
            }
        })
    }

    /// `markBusy`: a turn starts on the session, which keeps it.
    pub(super) fn mark_busy(&self, session: &Session) -> Result<(), String> {
        let mut idle = session.idle_release()?;
        session.busy.store(true, Ordering::SeqCst);
        if let Some(release) = idle.take() {
            release.abort();
        }
        Ok(())
    }

    /// `markIdle`: the session's turn ended, so its idle release is scheduled again.
    pub(super) fn mark_idle(self: &Arc<Self>, thread_id: &str, session: &Arc<Session>) {
        let Ok(mut idle) = session.idle_release() else {
            return;
        };
        session.busy.store(false, Ordering::SeqCst);
        if let Some(release) = idle.take() {
            release.abort();
        }
        if session.gone.load(Ordering::SeqCst) {
            let (turns, thread_id, session) = (self.clone(), thread_id.to_owned(), session.clone());
            tokio::spawn(async move { turns.write_release(&thread_id, &session).await });
            return;
        }
        let turns = Arc::downgrade(self);
        let (thread_id, held) = (thread_id.to_owned(), Arc::downgrade(session));
        let since = Instant::now();
        // Before the time is first read, so that no change of it is missed.
        let mut changes = self.subscribe_settings();
        let release = tokio::spawn(async move {
            loop {
                let timeout = match (turns.upgrade(), held.upgrade()) {
                    (Some(turns), Some(session)) => turns.idle_timeout(&session),
                    _ => return,
                };
                let over = async {
                    match timeout {
                        Some(timeout) => tokio::time::sleep_until(since + timeout).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    () = over => break,
                    // Any change, or more than it kept: what holds now is read again.
                    change = changes.recv() => if matches!(change, Err(RecvError::Closed)) {
                        return;
                    },
                }
            }
            if let (Some(turns), Some(session)) = (turns.upgrade(), held.upgrade()) {
                turns.release_if_still_idle(&thread_id, &session).await;
            }
        });
        *idle = Some(release.abort_handle());
    }

    /// Registers a close while holding the live sessions lock. A new runtime with this id
    /// can open only after the old runtime has released its native conversation.
    fn begin_close<'a>(&'a self, id: &'a str) -> Option<ClosingSession<'a>> {
        let (done, closing) = watch::channel(());
        let Ok(mut sessions) = self.closing_sessions.lock() else {
            tracing::error!(
                session = id,
                "the provider session close registry is poisoned; restart the server"
            );
            return None;
        };
        sessions.insert(id.to_owned(), closing);
        Some(ClosingSession {
            turns: self,
            id,
            _done: done,
        })
    }

    /// `releaseIfStillIdle`: releases the session unless a turn started on it or another
    /// session replaced it.
    async fn release_if_still_idle(&self, thread_id: &str, session: &Arc<Session>) {
        let _closing = {
            let mut sessions = self.sessions.lock().await;
            let current = sessions
                .get(&session.id)
                .is_some_and(|live| Arc::ptr_eq(live, session));
            let Ok(mut idle) = session.idle_release() else {
                return;
            };
            if !current
                || session.busy.load(Ordering::SeqCst)
                || idle.as_ref().map(tokio::task::AbortHandle::id) != Some(tokio::task::id())
            {
                return;
            }
            let Some(closing) = self.begin_close(&session.id) else {
                return;
            };
            // The timer owns this teardown now. `close` must not abort it during cleanup.
            idle.take();
            sessions.remove(&session.id);
            closing
        };
        self.release(thread_id, session).await;
    }

    /// `releaseEntry` for a session already taken off the live map: records it `stopped` for
    /// its thread, then closes it.
    async fn release(&self, thread_id: &str, session: &Arc<Session>) {
        self.write_release(thread_id, session).await;
        self.close(session).await;
    }

    /// `writeReleasedSessionEvents`: records the session stopped and expires its requests.
    async fn write_release(&self, thread_id: &str, session: &Arc<Session>) {
        let now = iso(Timestamp::now().as_millisecond());
        let reported = session.reported();
        let released_at = now.clone();
        let (db, thread_id_owned, session_for_write) =
            (self.db.clone(), thread_id.to_owned(), session.clone());
        let written = tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let payload = match reported {
                    Ok(payload) => payload,
                    Err(error) => {
                        tracing::warn!(session = session_for_write.id, %error, "reloading the stored session report");
                        let payload: String = transaction.query_row(
                            "SELECT payload_json FROM orchestration_v2_projection_provider_sessions
                             WHERE provider_session_id = ?1 AND thread_id = ?2",
                            [&session_for_write.id, &thread_id_owned],
                            |row| row.get(0),
                        )?;
                        serde_json::from_str(&payload)
                            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?
                    }
                };
                let mut events = [Domain {
                    kind: "provider-session.updated",
                    thread_id: thread_id_owned.clone(),
                    driver: Some(session_for_write.driver.clone()),
                    provider_instance_id: Some(session_for_write.instance_id.clone()),
                    payload: released(payload, &now),
                    occurred_at: now,
                    ..Domain::default()
                }];
                let writer = [Writer {
                    command_id: None,
                    event_command_id: None,
                    provider_session_id: Some(&session_for_write.id),
                }];
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, &mut events, &writer)?;
                expire_requests(
                    transaction,
                    &mut batch,
                    &thread_id_owned,
                    &session_for_write,
                )?;
                end_released_work(
                    transaction,
                    &mut batch,
                    &thread_id_owned,
                    &session_for_write,
                    &released_at,
                )?;
                batch.finish(transaction)
            })
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            tracing::warn!(
                session = session.id,
                "a released session's record was not written"
            );
        }
    }

    /// The sessions of an adapter that exited: each is released, once the turn under way on it
    /// ended, as the stream it read closed.
    pub(super) async fn end_sessions(&self, ended: HashMap<String, Arc<Session>>) {
        for session in ended.into_values() {
            session.cancel_idle_release();
            session.gone.store(true, Ordering::SeqCst);
            if !session.busy.load(Ordering::SeqCst) {
                self.write_release(&session.thread_id, &session).await;
            }
        }
    }

    /// Closes the session in the bridge and stops routing its events.
    pub(super) async fn close(&self, session: &Session) {
        session.cancel_idle_release();
        let credential = match session.mcp_credential.lock() {
            Ok(mut credential) => credential.take(),
            Err(_) => {
                tracing::error!(
                    session = session.id,
                    "the provider MCP credential slot is poisoned"
                );
                None
            }
        };
        if let Some((thread_id, credential)) = credential {
            self.mcp.release(&thread_id, &credential);
        }
        self.unroute(&session.id);
        // A panic here must not keep who waits for the session to be closed waiting.
        match caught(async { session.runtime.close().await }).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(session = session.id, %error, "a provider session did not close");
            }
            Err(panicked) => {
                tracing::error!(session = session.id, %panicked, "a provider session did not close");
            }
        }
    }

    /// The `provider-session.detach` effect: takes the thread off the session, which then serves
    /// no thread and is released. A session that is no longer live has nothing to release.
    pub async fn detach(&self, thread_id: &str, provider_session_id: &str) {
        let detached = {
            let mut sessions = self.sessions.lock().await;
            if sessions
                .get(provider_session_id)
                .is_none_or(|session| session.thread_id != thread_id)
            {
                return;
            }
            let Some(closing) = self.begin_close(provider_session_id) else {
                return;
            };
            sessions
                .remove(provider_session_id)
                .map(|session| (session, closing))
        };
        if let Some((session, _closing)) = detached {
            let released_at = iso(Timestamp::now().as_millisecond());
            let (db, thread, held) = (self.db.clone(), thread_id.to_owned(), session.clone());
            let expired = tokio::task::spawn_blocking(move || {
                db.write(|transaction| {
                    let mut batch = Batch::default();
                    expire_requests(transaction, &mut batch, &thread, &held)?;
                    batch.finish(transaction)
                })
            })
            .await;
            if !matches!(expired, Ok(Ok(()))) {
                tracing::warn!(
                    session = session.id,
                    "a released session's requests were not expired"
                );
            }
            self.close(&session).await;
            // The work the closed process ran ended with it.
            let (db, thread, held) = (self.db.clone(), thread_id.to_owned(), session.clone());
            let ended = tokio::task::spawn_blocking(move || {
                db.write(|transaction| {
                    let mut batch = Batch::default();
                    end_released_work(transaction, &mut batch, &thread, &held, &released_at)?;
                    batch.finish(transaction)
                })
            })
            .await;
            if !matches!(ended, Ok(Ok(()))) {
                tracing::warn!(
                    session = session.id,
                    "a released session's background work was not ended"
                );
            }
        }
    }

    /// The threads that hold a live session, which a changed provider sign-in may stop
    /// (`getRecoveryThreadIds("runtime")` as `ProviderAuthService` reads it).
    pub async fn threads_with_sessions(&self) -> Vec<String> {
        let mut threads: Vec<String> = self
            .sessions
            .lock()
            .await
            .values()
            .map(|session| session.thread_id.clone())
            .collect();
        threads.sort();
        threads.dedup();
        threads
    }

    /// A thread's provider sessions as their projection rows record them: each one's id,
    /// provider instance and status.
    pub fn thread_sessions(&self, thread_id: &str) -> rusqlite::Result<Vec<Value>> {
        self.db.read(|transaction| {
            let mut statement = transaction.prepare_cached(
                "SELECT provider_session_id, provider_instance_id, provider, status \
                 FROM orchestration_v2_projection_provider_sessions WHERE thread_id = ?1 \
                 ORDER BY updated_at, provider_session_id",
            )?;
            let rows = statement.query_map([thread_id], |row| {
                let instance: Option<String> = row.get(1)?;
                let provider: String = row.get(2)?;
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "providerInstanceId": instance.unwrap_or(provider),
                    "status": row.get::<_, String>(3)?,
                }))
            })?;
            rows.collect()
        })
    }

    /// `ProviderSessionManager.release`: stops a live session, as a changed provider sign-in
    /// does. A session that is not live has nothing to release.
    pub async fn release_session(&self, provider_session_id: &str) {
        let released = {
            let mut sessions = self.sessions.lock().await;
            if !sessions.contains_key(provider_session_id) {
                return;
            }
            let Some(closing) = self.begin_close(provider_session_id) else {
                return;
            };
            sessions
                .remove(provider_session_id)
                .map(|session| (session, closing))
        };
        if let Some((session, _closing)) = released {
            self.release(&session.thread_id, &session).await;
        }
    }

    /// Stops the live sessions of `threads` that no turn uses, so each thread's next turn opens
    /// one in the folder it works in by then. A session a turn uses goes on.
    pub(crate) async fn release_idle_sessions(&self, threads: &HashSet<String>) {
        let mut sessions = self.sessions.lock().await;
        let idle: Vec<String> = sessions
            .values()
            .filter(|session| {
                threads.contains(&session.thread_id) && !session.busy.load(Ordering::SeqCst)
            })
            .map(|session| session.id.clone())
            .collect();
        let released: Vec<_> = idle
            .iter()
            .filter_map(|id| Some((self.begin_close(id)?, id)))
            .filter_map(|(closing, id)| Some((sessions.remove(id)?, closing)))
            .collect();
        drop(sessions);
        for (session, _closing) in released {
            self.release(&session.thread_id, &session).await;
        }
    }

    /// What `McpSignIn.resolve` finds: the thread's provider thread `provider_thread_id` and the
    /// live session holding it. `Err` says why there is none: the session ended, or (`true`)
    /// its runtime has no MCP sign-in.
    pub async fn mcp_sign_in_target(
        &self,
        thread_id: &str,
        provider_thread_id: &str,
    ) -> Result<Result<(Map<String, Value>, Arc<dyn SessionRuntime>), bool>, String> {
        let db = self.db.clone();
        let (thread, id) = (thread_id.to_owned(), provider_thread_id.to_owned());
        let provider_thread = tokio::task::spawn_blocking(move || {
            db.read(|transaction| provider_thread(transaction, &thread, &id))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let Some(provider_thread) = provider_thread else {
            return Ok(Err(false));
        };
        let Some(session_id) = provider_thread
            .get("providerSessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Ok(Err(false));
        };
        let session = self
            .sessions
            .lock()
            .await
            .values()
            .find(|session| session.id == session_id)
            .cloned();
        match session {
            None => Ok(Err(false)),
            Some(session) if !session.has_operation(Operation::McpSignIn) => Ok(Err(true)),
            Some(session) => Ok(Ok((provider_thread, session.runtime.clone()))),
        }
    }

    /// Keep the owning session attached across a delegation or cancellation. Enter from a
    /// blocking worker before taking the database writer, as when opening a session.
    pub(crate) fn with_delegation_session<T>(
        &self,
        caller: &crate::mcp::ThreadCaller,
        write: impl FnOnce(&Session, &std::collections::HashSet<String>) -> T,
    ) -> Option<T> {
        let sessions = self.sessions.blocking_lock();
        let owner = sessions.values().find(|session| {
            session.thread_id == caller.thread_id
                && session.instance_id == caller.provider_instance_id
                && session
                    .mcp_credential
                    .lock()
                    .ok()
                    .as_deref()
                    .and_then(Option::as_ref)
                    .is_some_and(|(thread, id)| {
                        thread == &caller.thread_id && id == &caller.credential_id
                    })
        })?;
        Some(write(owner, &sessions.keys().cloned().collect()))
    }

    /// Marks background work on the active provider thread, even between runs. Only the
    /// credential issued to the session that holds that provider thread can change its waits.
    pub(crate) async fn await_background_tasks(
        &self,
        caller: &crate::mcp::ThreadCaller,
        task_ids: &[&str],
        waiting: bool,
    ) -> Result<Vec<String>, BackgroundWaitError> {
        use BackgroundWaitError::{Failed, Unavailable, Unsupported};

        if !caller.background_wait {
            return Err(Unsupported);
        }
        let db = self.db.clone();
        let thread = caller.thread_id.clone();
        let provider_thread = tokio::task::spawn_blocking(move || {
            db.read(|transaction| active_provider_thread(transaction, &thread, true))
        })
        .await
        .map_err(|_| Unavailable)?
        .map_err(|_| Unavailable)?
        .ok_or(Unavailable)?;
        let session_id = provider_thread
            .get("providerSessionId")
            .and_then(Value::as_str)
            .ok_or(Unavailable)?;
        let session = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .filter(|session| {
                session.thread_id == caller.thread_id
                    && session.instance_id == caller.provider_instance_id
                    && !session.gone.load(Ordering::SeqCst)
                    && !session.lost.load(Ordering::SeqCst)
                    && session.mcp_credential.lock().is_ok_and(|credential| {
                        credential
                            .as_ref()
                            .is_some_and(|(_, id)| *id == caller.credential_id)
                    })
            })
            .cloned()
            .ok_or(Unavailable)?;
        if !session.has_operation(Operation::AwaitBackgroundTasks) {
            return Err(Unsupported);
        }
        let mut result = tokio::time::timeout(
            Duration::from_secs(15),
            session.runtime.run(
                Operation::AwaitBackgroundTasks,
                json!({ "providerThread": provider_thread, "taskIds": task_ids, "awaited": waiting }),
            ),
        )
        .await
        .map_err(|_| Failed)?
        .map_err(|_| Failed)?;
        let matched = result.get_mut("matched").ok_or(Failed)?.take();
        serde_json::from_value(matched).map_err(|_| Failed)
    }

    /// The `provider-session.apply-thread-title` effect.
    pub async fn apply_title(&self, thread_id: &str, title: &str) -> Result<(), String> {
        let db = self.db.clone();
        let thread = thread_id.to_owned();
        let provider_thread = tokio::task::spawn_blocking(move || {
            db.read(|transaction| active_provider_thread(transaction, &thread, false))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let Some(provider_thread) = provider_thread else {
            return Ok(());
        };
        let Some(session_id) = provider_thread
            .get("providerSessionId")
            .and_then(Value::as_str)
        else {
            return Ok(());
        };
        let session = self
            .sessions
            .lock()
            .await
            .values()
            .find(|session| session.id == session_id)
            .cloned();
        let Some(session) = session else {
            return Ok(());
        };
        if !session.has_operation(Operation::ApplyThreadTitle) {
            return Ok(());
        }
        session
            .runtime
            .run(
                Operation::ApplyThreadTitle,
                json!({ "providerThread": provider_thread, "title": title }),
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

impl Turns {
    /// The `provider-session.apply-model-selection` effect: only while the turn it was queued for
    /// still runs on that session.
    pub async fn apply_model_selection(
        &self,
        thread_id: &str,
        request: &Value,
    ) -> Result<(), String> {
        let db = self.db.clone();
        let thread = thread_id.to_owned();
        let running = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                let Some((session_id, provider_thread_id)) =
                    crate::threads::records::running_turn_session(transaction, &thread)?
                else {
                    return Ok(None);
                };
                let stored: Option<String> = transaction
                    .prepare_cached(
                        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
                         WHERE provider_thread_id = ?1",
                    )?
                    .query_row([&provider_thread_id], |row| row.get(0))
                    .optional()?;
                Ok(stored
                    .and_then(|stored| serde_json::from_str::<Map<String, Value>>(&stored).ok())
                    .map(|stored| {
                        (
                            session_id,
                            provider_thread_id,
                            schemas::provider_thread(&stored).unwrap_or(stored),
                        )
                    }))
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())?;
        let Some((session_id, provider_thread_id, provider_thread)) = running else {
            return Ok(());
        };
        if !decide::targets_running_turn(request, &session_id, &provider_thread_id) {
            return Ok(());
        }
        let session = self.sessions.lock().await.get(&session_id).cloned();
        let Some(session) = session else {
            return Ok(());
        };
        if !session.has_operation(Operation::ApplyModelSelection) {
            return Ok(());
        }
        session
            .runtime
            .run(
                Operation::ApplyModelSelection,
                json!({
                    "providerThread": provider_thread,
                    "modelSelection": request["modelSelection"],
                }),
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

/// `writeReleasedRuntimeRequestEvents`: the requests a released session asked that nobody
/// answered can no longer be answered. Each expires with its node and its item cancelled.
fn expire_requests(
    transaction: &rusqlite::Transaction<'_>,
    batch: &mut Batch,
    thread_id: &str,
    session: &Session,
) -> rusqlite::Result<()> {
    let decode = |stored: String| serde_json::from_str::<Map<String, Value>>(&stored).ok();
    let requests: Vec<Map<String, Value>> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = ?1 AND status = 'pending' \
               AND json_extract(payload_json, '$.responseCapability.type') = 'live' \
               AND json_extract(payload_json, '$.responseCapability.providerSessionId') = ?2 \
             ORDER BY created_at ASC, runtime_request_id ASC",
        )?
        .query_map([thread_id, session.id.as_str()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(decode)
        .collect();
    if requests.is_empty() {
        return Ok(());
    }
    let now = iso(Timestamp::now().as_millisecond());
    let mut events = Vec::new();
    for request in requests {
        let node_id = request["nodeId"].as_str().unwrap_or_default().to_owned();
        let node: Option<String> = transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_nodes \
                 WHERE thread_id = ?1 AND node_id = ?2",
            )?
            .query_row([thread_id, node_id.as_str()], |row| row.get(0))
            .optional()?;
        let item: Option<String> = transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_turn_items \
                 WHERE thread_id = ?1 AND type IN ('approval_request', 'user_input_request') \
                   AND json_extract(payload_json, '$.requestId') = ?2 LIMIT 1",
            )?
            .query_row(
                [thread_id, request["id"].as_str().unwrap_or_default()],
                |row| row.get(0),
            )
            .optional()?;
        events.extend(expired(
            thread_id,
            &session.driver,
            request,
            node.and_then(decode),
            item.and_then(decode),
            &now,
        ));
    }
    let writers = vec![
        Writer {
            command_id: None,
            event_command_id: None,
            provider_session_id: Some(&session.id),
        };
        events.len()
    ];
    write_events(transaction, batch, &mut events, &writers)
}

/// `readReleasedProviderThreads`, `writeReleasedRosterEvents`, `writeReleasedToolCallEvents` and
/// `writeReleasedSubagentEvents`: when a session's background tasks and tool calls end with its
/// process (`backgroundTasksEndWithProcess`), its release clears the task list of each provider
/// thread it held and interrupts the tool calls and native subagents they left open, started
/// before `released_at`. App-owned delegated tasks run in their own thread and go on.
fn end_released_work(
    transaction: &rusqlite::Transaction<'_>,
    batch: &mut Batch,
    thread_id: &str,
    session: &Session,
    released_at: &str,
) -> rusqlite::Result<()> {
    if !session.ends_work_with_process {
        return Ok(());
    }
    let decode = |stored: String| serde_json::from_str::<Map<String, Value>>(&stored).ok();
    let provider_threads: Vec<Map<String, Value>> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE thread_id = ?1 AND provider_session_id = ?2 \
             ORDER BY provider_thread_id",
        )?
        .query_map([thread_id, session.id.as_str()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(decode)
        .map(|stored| schemas::provider_thread(&stored).unwrap_or(stored))
        .collect();
    let released = released_at.parse::<jiff::Timestamp>().ok();
    let mut events = Vec::new();
    let mut dying = Vec::new();
    for provider_thread in &provider_threads {
        let id = provider_thread["id"].as_str().unwrap_or_default();
        let driver = provider_thread["driver"].as_str();
        let now = iso(Timestamp::now().as_millisecond());
        // Dead processes cannot report task endings; stale lists keep threads waiting.
        events.extend(cleared_tasks(thread_id, provider_thread, &now));
        // Tool calls the dead process started never report an end either. Items started after
        // the release belong to a replacement session.
        let items: Vec<Map<String, Value>> = transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_turn_items \
                 WHERE thread_id = ?1 AND provider_thread_id = ?2 \
                   AND (type IN ('command_execution', 'dynamic_tool') \
                     OR (type = 'subagent' \
                       AND json_extract(payload_json, '$.origin') = 'provider_native')) \
                   AND status IN ('pending', 'running', 'waiting') \
                 ORDER BY ordinal ASC, turn_item_id ASC",
            )?
            .query_map([thread_id, id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(decode)
            .filter(|item| started_before(item, released))
            .collect();
        for item in items {
            if item["type"] == "subagent" {
                dying.push(Dying::of_item(&item));
                continue;
            }
            let now = iso(Timestamp::now().as_millisecond());
            let node: Option<Map<String, Value>> = match item["nodeId"].as_str() {
                Some(node_id) => transaction
                    .prepare_cached(
                        "SELECT payload_json FROM orchestration_v2_projection_nodes \
                         WHERE thread_id = ?1 AND node_id = ?2",
                    )?
                    .query_row([thread_id, node_id], |row| row.get::<_, String>(0))
                    .optional()?
                    .and_then(decode),
                None => None,
            };
            events.extend(interrupted_tool_call(thread_id, driver, item, node, &now));
        }
    }
    let mut ended = Vec::new();
    subagents::end_trees(
        transaction,
        dying,
        &mut HashSet::new(),
        &iso(Timestamp::now().as_millisecond()),
        &mut ended,
    )?;
    events.extend(ended.iter().map(|event| event.domain()));
    if events.is_empty() {
        return Ok(());
    }
    let writers = vec![
        Writer {
            command_id: None,
            event_command_id: None,
            provider_session_id: Some(&session.id),
        };
        events.len()
    ];
    write_events(transaction, batch, &mut events, &writers)
}

/// One of a thread's provider threads, decoded with its defaults.
fn provider_thread(
    transaction: &rusqlite::Transaction<'_>,
    thread_id: &str,
    provider_thread_id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stored: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE provider_thread_id = ?1 AND thread_id = ?2",
        )?
        .query_row([provider_thread_id, thread_id], |row| row.get(0))
        .optional()?;
    Ok(stored
        .and_then(|stored| serde_json::from_str::<Map<String, Value>>(&stored).ok())
        .map(|stored| schemas::provider_thread(&stored).unwrap_or(stored)))
}

/// The thread's active provider thread, decoded with its defaults.
fn active_provider_thread(
    transaction: &rusqlite::Transaction<'_>,
    thread_id: &str,
    require_open: bool,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stored: Option<String> = transaction
        .prepare_cached(
            "SELECT provider_thread.payload_json \
             FROM orchestration_v2_projection_threads AS thread \
             JOIN orchestration_v2_projection_provider_threads AS provider_thread \
               ON provider_thread.provider_thread_id = \
                 json_extract(thread.payload_json, '$.activeProviderThreadId') \
                 AND provider_thread.thread_id = thread.thread_id \
             WHERE thread.thread_id = ?1 \
               AND (NOT ?2 OR (thread.archived_at IS NULL AND thread.deleted_at IS NULL))",
        )?
        .query_row(rusqlite::params![thread_id, require_open], |row| row.get(0))
        .optional()?;
    Ok(stored
        .and_then(|stored| serde_json::from_str::<Map<String, Value>>(&stored).ok())
        .map(|stored| schemas::provider_thread(&stored).unwrap_or(stored)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use tern_server_provider::{AdapterError, Answer, Opened, ProviderAdapter, Registry};
    use tokio::sync::Notify;

    #[derive(Clone, Default)]
    struct FakeProvider {
        writer: Arc<AtomicBool>,
        closing: Arc<Notify>,
        finish_close: Arc<Notify>,
    }

    impl ProviderAdapter for FakeProvider {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn capabilities(&self, _: &str) -> Answer {
            Box::pin(async { Err(AdapterError::Closed) })
        }
        fn plan_selection_transition(&self, _: &str, _: Value) -> Answer {
            Box::pin(async { Err(AdapterError::Closed) })
        }
        fn open_session(&self, _: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>> {
            let provider = self.clone();
            Box::pin(async move {
                assert_eq!(input["initialNativeThreadId"], "native");
                if provider.writer.swap(true, Ordering::SeqCst) {
                    return Err(AdapterError::Unavailable("active writer".into()));
                }
                Ok(Arc::new(provider) as Arc<dyn SessionRuntime>)
            })
        }
    }

    impl SessionRuntime for FakeProvider {
        fn adapter(&self) -> &'static str {
            self.name()
        }
        fn id(&self) -> &str {
            "s"
        }
        fn opened(&self) -> &Opened {
            static OPENED: std::sync::OnceLock<Opened> = std::sync::OnceLock::new();
            OPENED.get_or_init(|| Opened {
                provider_session: json!({
                    "id": "s",
                    "driver": "codex",
                    "providerInstanceId": "codex",
                    "status": "ready",
                    "capabilities": { "turns": { "supportsNativeResume": true } },
                    "updatedAt": "2026-12-01T00:00:00.000Z",
                })
                .as_object()
                .unwrap()
                .clone(),
                ..Opened::default()
            })
        }
        fn supports(&self, _: Operation) -> bool {
            false
        }
        fn run(&self, _: Operation, _: Value) -> Answer {
            Box::pin(async { Err(AdapterError::Closed) })
        }
        fn context_window(&self, _: Value) -> Answer {
            Box::pin(async { Err(AdapterError::Closed) })
        }
        fn close(&self) -> Answer<()> {
            let provider = self.clone();
            Box::pin(async move {
                provider.closing.notify_one();
                provider.finish_close.notified().await;
                provider.writer.store(false, Ordering::SeqCst);
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn poisoned_close_registry_wakes_every_opener_and_refuses_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let turns = Turns::new(
            Arc::new(crate::db::Database::open(dir.path()).unwrap()),
            crate::settings::Settings::open(dir.path().join("settings.json")),
            Arc::default(),
        );
        let closing = turns.begin_close("s").unwrap();
        let thread = json!({ "providerSessionId": "s" });
        let thread = thread.as_object().unwrap();
        let first = turns.session("t", thread, "codex", &Value::Null, &Value::Null);
        let second = turns.session("t", thread, "codex", &Value::Null, &Value::Null);
        tokio::pin!(first, second);
        for future in [first.as_mut(), second.as_mut()] {
            assert!(
                std::future::Future::poll(
                    future,
                    &mut std::task::Context::from_waker(std::task::Waker::noop())
                )
                .is_pending()
            );
        }
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _held = turns.closing_sessions.lock().unwrap();
                panic!("synthetic close registry interruption");
            }))
            .is_err()
        );
        drop(closing);
        for future in [first, second] {
            let result = tokio::time::timeout(crate::PATIENCE, future).await.unwrap();
            let Err(error) = result else {
                panic!("the opener must reject poisoned state");
            };
            assert!(error.contains("close registry is poisoned"));
        }
    }

    /// A session whose turn just ended, on the paused clock.
    struct Idle {
        _dir: tempfile::TempDir,
        settings: Arc<crate::settings::Settings>,
        turns: Arc<Turns>,
        provider: Arc<FakeProvider>,
        session: Arc<Session>,
    }

    impl Idle {
        /// With agents stopped after `minutes`, `None` for never.
        async fn after(minutes: Option<u64>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let settings = crate::settings::Settings::open(dir.path().join("settings.json"));
            let turns = Turns::new(
                Arc::new(crate::db::Database::open(dir.path()).unwrap()),
                settings.clone(),
                Arc::default(),
            );
            let provider = Arc::new(FakeProvider::default());
            let registry = Registry::new().route("codex", provider.clone());
            assert!(turns.adapters.set(Arc::new(registry)).is_ok());
            let thread = json!({
                "providerSessionId": "s",
                "status": "idle",
                "nativeThreadRef": { "nativeId": "native" },
                "nativeMetadata": null,
            });
            let thread = thread.as_object().unwrap();
            let session = turns.session("t", thread, "codex", &Value::Null, &Value::Null);
            let session = session.await.unwrap();
            let idle = Self {
                _dir: dir,
                settings,
                turns,
                provider,
                session,
            };
            idle.set(minutes).await;
            idle.turns.mark_idle("t", &idle.session);
            idle
        }

        async fn set(&self, minutes: Option<u64>) {
            let patch = json!({ "patch": { limits::IDLE_AGENTS.key: minutes } });
            self.settings.update(&patch).await.unwrap();
        }

        /// Whether the session is released within `minutes` from now.
        async fn released_within(&self, minutes: f64) -> bool {
            let wait = Duration::from_secs_f64(minutes * 60.0);
            tokio::time::timeout(wait, self.provider.closing.notified())
                .await
                .is_ok()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_session_is_released_after_as_long_as_is_set() {
        for minutes in [2, 45] {
            let idle = Idle::after(Some(minutes)).await;
            assert!(!idle.released_within(minutes as f64 - 0.1).await);
            assert!(idle.released_within(0.2).await, "{minutes}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_shorter_time_holds_for_a_session_idle_by_then() {
        let idle = Idle::after(Some(240)).await;
        assert!(!idle.released_within(60.0).await);
        // What it was idle for counts, so not yet.
        idle.set(Some(90)).await;
        assert!(!idle.released_within(29.9).await);
        assert!(idle.released_within(0.2).await);

        let idle = Idle::after(Some(240)).await;
        assert!(!idle.released_within(60.0).await);
        idle.set(Some(2)).await;
        assert!(idle.released_within(0.1).await, "its time is long over");
    }

    #[tokio::test(start_paused = true)]
    async fn a_longer_time_holds_for_a_session_idle_by_then() {
        let idle = Idle::after(Some(2)).await;
        assert!(!idle.released_within(1.0).await);
        idle.set(Some(10)).await;
        assert!(!idle.released_within(8.9).await);
        assert!(idle.released_within(0.2).await);
    }

    #[tokio::test(start_paused = true)]
    async fn turned_off_the_release_waits_until_it_is_on_again() {
        let idle = Idle::after(Some(2)).await;
        assert!(!idle.released_within(1.0).await);
        idle.set(None).await;
        assert!(!idle.released_within(600.0).await);
        idle.set(Some(2)).await;
        assert!(idle.released_within(0.1).await);

        // The turn ended while it was off.
        let idle = Idle::after(None).await;
        assert!(!idle.released_within(5.0).await);
        idle.set(Some(10)).await;
        assert!(!idle.released_within(4.9).await);
        assert!(idle.released_within(0.2).await);
    }

    #[tokio::test(start_paused = true)]
    async fn another_setting_does_not_start_the_wait_anew() {
        let idle = Idle::after(Some(2)).await;
        for on in [true, false] {
            assert!(!idle.released_within(0.9).await);
            let patch = json!({ "patch": { "workflowsEnabled": on } });
            idle.settings.update(&patch).await.unwrap();
        }
        assert!(!idle.released_within(0.1).await);
        assert!(idle.released_within(0.2).await);
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_keeps_its_session_whatever_is_set_meanwhile() {
        let idle = Idle::after(Some(240)).await;
        assert!(!idle.released_within(60.0).await);
        // The time is over at once, and the turn starts before the release has its go.
        idle.set(Some(1)).await;
        idle.turns.mark_busy(&idle.session).unwrap();
        assert!(!idle.released_within(600.0).await);
        // It counts from the end of that turn.
        idle.set(Some(5)).await;
        idle.turns.mark_idle("t", &idle.session);
        assert!(!idle.released_within(4.9).await);
        assert!(idle.released_within(0.2).await);
    }

    #[tokio::test]
    async fn idle_release_closes_the_writer_before_reopening_the_same_session() {
        let dir = tempfile::tempdir().unwrap();
        let turns = Turns::new(
            Arc::new(crate::db::Database::open(dir.path()).unwrap()),
            crate::settings::Settings::open(dir.path().join("settings.json")),
            Arc::default(),
        );
        let provider = Arc::new(FakeProvider::default());
        assert!(
            turns
                .adapters
                .set(Arc::new(Registry::new().route("codex", provider.clone())))
                .is_ok()
        );
        turns.set_session_idle_timeout(Duration::from_millis(1));
        let thread = json!({
            "providerSessionId": "s",
            "status": "idle",
            "nativeThreadRef": { "nativeId": "native" },
            "nativeMetadata": null,
        });
        let thread = thread.as_object().unwrap();
        let first = turns
            .session("t", thread, "codex", &Value::Null, &Value::Null)
            .await
            .unwrap();
        turns.mark_idle("t", &first);

        let deadline = crate::PATIENCE;
        tokio::time::timeout(deadline, provider.closing.notified())
            .await
            .expect("idle timer must reach the provider's close");
        let reopen = turns.session("t", thread, "codex", &Value::Null, &Value::Null);
        tokio::pin!(reopen);
        assert!(
            std::future::Future::poll(
                reopen.as_mut(),
                &mut std::task::Context::from_waker(std::task::Waker::noop()),
            )
            .is_pending()
        );
        assert!(
            turns.sessions.try_lock().is_ok(),
            "reopen must leave other sessions available while the writer closes"
        );
        provider.finish_close.notify_one();

        let second = tokio::time::timeout(deadline, reopen)
            .await
            .unwrap()
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(second.id, first.id);
        assert!(provider.writer.load(Ordering::SeqCst));
    }

    fn held(opened: Value, ends_work_with_process: bool) -> Session {
        Session {
            id: "s".into(),
            thread_id: "t".into(),
            instance_id: "replay".into(),
            driver: "acpRegistry".into(),
            provider_session: std::sync::Mutex::new(opened.as_object().unwrap().clone()),
            runtime: Arc::new(FakeProvider::default()),
            loaded: Default::default(),
            hub: Default::default(),
            consumers: Default::default(),
            busy: Default::default(),
            idle_release: Default::default(),
            gone: Default::default(),
            lost: Default::default(),
            broken: Default::default(),
            mcp_credential: Default::default(),
            ends_work_with_process,
            _agent_guard: None,
        }
    }

    /// A change of model or runtime mode waits for a session's background work, so work a
    /// released session cannot report on must not stay open (#809).
    #[test]
    fn a_release_ends_the_native_subagents_it_cuts_off() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Database::open(dir.path()).unwrap();
        let session = held(json!({}), true);
        db.write(|tx| {
            tx.execute_batch(
                r#"INSERT INTO orchestration_v2_projection_provider_threads
                     (provider_thread_id, thread_id, provider, provider_session_id, status,
                      updated_at, payload_json)
                   VALUES ('pt', 't', 'claudeAgent', 's', 'idle', '',
                     '{"id":"pt","driver":"claudeAgent","providerSessionId":"s"}');"#,
            )?;
            for (id, origin, started) in [
                ("native", "provider_native", "2026-12-01T00:00:00.000Z"),
                ("delegated", "app_owned", "2026-12-01T00:00:00.000Z"),
                ("later", "provider_native", "2026-12-03T00:00:00.000Z"),
            ] {
                let subagent = json!({
                    "id": id, "threadId": "t", "runId": "r", "parentNodeId": "n", "origin": origin,
                    "driver": "claudeAgent", "providerInstanceId": "claude",
                    "childThreadId": null, "status": "running", "startedAt": started,
                    "updatedAt": started,
                });
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, \
                     run_id, parent_node_id, provider, origin, status, updated_at, payload_json) \
                     VALUES (?1, 't', 'r', 'n', 'claudeAgent', ?2, 'running', ?3, ?4)",
                    rusqlite::params![id, origin, started, subagent.to_string()],
                )?;
                let mut item = subagent;
                item["id"] = json!(format!("item-{id}"));
                item["subagentId"] = json!(id);
                item["type"] = json!("subagent");
                item["nodeId"] = json!(id);
                item["providerThreadId"] = json!("pt");
                item["ordinal"] = json!(1);
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, \
                     thread_id, run_id, node_id, provider_thread_id, type, status, ordinal, \
                     updated_at, payload_json) \
                     VALUES (?1, 't', 'r', ?2, 'pt', 'subagent', 'running', 1, ?3, ?4)",
                    rusqlite::params![format!("item-{id}"), id, started, item.to_string()],
                )?;
            }
            let mut batch = Batch::default();
            end_released_work(tx, &mut batch, "t", &session, "2026-12-02T00:00:00.000Z")?;
            batch.finish(tx)
        })
        .unwrap();
        let statuses = |table: &str, id: &str| -> Vec<(String, String)> {
            db.read(|tx| {
                tx.prepare(&format!("SELECT {id}, status FROM {table} ORDER BY {id}"))?
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()
            })
            .unwrap()
        };
        let row = |id: &str, status: &str| (id.to_owned(), status.to_owned());
        assert_eq!(
            statuses("orchestration_v2_projection_subagents", "subagent_id"),
            [
                row("delegated", "running"),
                row("later", "running"),
                row("native", "interrupted"),
            ]
        );
        assert_eq!(
            statuses("orchestration_v2_projection_turn_items", "turn_item_id"),
            [
                row("item-delegated", "running"),
                row("item-later", "running"),
                row("item-native", "interrupted"),
            ]
        );
    }
}
