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
//!   `idleTimeoutFor`: 30 minutes for a driver without native resume, such as the ACP agents,
//!   2 minutes for the others. A turn that starts on it first keeps it. The release writes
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

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::OptionalExtension;
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use super::batch::Batch;
use super::schemas;
use super::start::write_events;
use super::subagents::{self, Dying};
use super::write::{Domain, Writer};
use super::{Session, Turns};
use crate::threads::thread::iso;
use tern_server_provider::{Operation, SessionRuntime};

/// `DEFAULT_IDLE_TIMEOUT_MS`.
const IDLE_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// `NO_NATIVE_RESUME_IDLE_TIMEOUT_MS`: a released session comes back as a summary of the
/// thread, so it stays longer.
const NO_NATIVE_RESUME_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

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

/// `writeReleasedSessionEvents`' payload: the session as it opened, stopped.
fn released(mut payload: Map<String, Value>, now: &str) -> Map<String, Value> {
    payload.shift_remove("startupPhase");
    payload.shift_remove("startupPhaseThreadId");
    payload.insert("status".into(), json!("stopped"));
    if payload.contains_key("extensionStatuses") {
        payload.insert("extensionStatuses".into(), json!([]));
    }
    payload.insert("updatedAt".into(), json!(now));
    payload.insert("lastError".into(), Value::Null);
    payload
}

impl Turns {
    /// Sets how long an idle session stays before it is released, for every driver; the
    /// harness's runs use it to see a release without waiting half an hour.
    pub fn set_session_idle_timeout(&self, timeout: Duration) {
        match self.idle_timeout.lock() {
            Ok(mut configured) => *configured = Some(timeout),
            Err(_) => tracing::error!("the provider idle timeout configuration is poisoned"),
        }
    }

    fn idle_timeout(&self, session: &Session) -> Duration {
        let set = match self.idle_timeout.lock() {
            Ok(configured) => *configured,
            Err(_) => {
                tracing::error!(
                    "the provider idle timeout configuration is poisoned; using the default"
                );
                None
            }
        };
        let fallback = || match session.reported() {
            Ok(payload) if payload["capabilities"]["turns"]["supportsNativeResume"] == true => {
                IDLE_TIMEOUT
            }
            Ok(_) => NO_NATIVE_RESUME_IDLE_TIMEOUT,
            Err(error) => {
                tracing::warn!(session = session.id, %error);
                NO_NATIVE_RESUME_IDLE_TIMEOUT
            }
        };
        set.unwrap_or_else(fallback).max(Duration::from_millis(1))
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
        let timeout = self.idle_timeout(session);
        let turns = Arc::downgrade(self);
        let (thread_id, held) = (thread_id.to_owned(), Arc::downgrade(session));
        let release = tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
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
    async fn close(&self, session: &Session) {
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
        if let Err(error) = session.runtime.close().await {
            tracing::warn!(session = session.id, %error, "a provider session did not close");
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
        if request["providerSessionId"] != session_id.as_str()
            || request["providerThreadId"] != provider_thread_id.as_str()
        {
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
    let event = |kind: &'static str, run: Option<&Value>, node: Option<&Value>, payload| Domain {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run.and_then(Value::as_str).map(str::to_owned),
        node_id: node.and_then(Value::as_str).map(str::to_owned),
        driver: Some(session.driver.clone()),
        occurred_at: now.clone(),
        payload,
        ..Domain::default()
    };
    for request in requests {
        let node_id = request["nodeId"].as_str().unwrap_or_default().to_owned();
        let mut expired = request.clone();
        expired.insert("status".into(), json!("expired"));
        expired.insert(
            "responseCapability".into(),
            json!({
                "type": "not_resumable",
                "reason": "Provider session was closed before this runtime request was resolved.",
            }),
        );
        expired.insert("resolvedAt".into(), json!(now));
        events.push(event(
            "runtime-request.updated",
            None,
            Some(&request["nodeId"]),
            expired,
        ));
        let node: Option<String> = transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_nodes \
                 WHERE thread_id = ?1 AND node_id = ?2",
            )?
            .query_row([thread_id, node_id.as_str()], |row| row.get(0))
            .optional()?;
        if let Some(mut node) = node.and_then(decode) {
            node.insert("status".into(), json!("cancelled"));
            node.insert("completedAt".into(), json!(now));
            let (run, id) = (node["runId"].clone(), node["id"].clone());
            events.push(event("node.updated", Some(&run), Some(&id), node));
        }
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
        if let Some(mut item) = item.and_then(decode) {
            item.insert("status".into(), json!("cancelled"));
            item.insert("completedAt".into(), json!(now));
            item.insert("updatedAt".into(), json!(now));
            let (run, node) = (item["runId"].clone(), item["nodeId"].clone());
            events.push(event("turn-item.updated", Some(&run), Some(&node), item));
        }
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
        let driver = provider_thread["driver"].as_str().map(str::to_owned);
        let now = iso(Timestamp::now().as_millisecond());
        // Dead processes cannot report task endings; stale lists keep threads waiting.
        let listed = provider_thread
            .get("pendingBackgroundTasks")
            .and_then(Value::as_array)
            .is_some_and(|tasks| !tasks.is_empty());
        if listed {
            let mut cleared = provider_thread.clone();
            cleared.insert("pendingBackgroundTasks".into(), json!([]));
            cleared.insert("updatedAt".into(), json!(now));
            events.push(Domain {
                kind: "provider-thread.updated",
                thread_id: thread_id.to_owned(),
                driver: driver.clone(),
                provider_instance_id: provider_thread["providerInstanceId"]
                    .as_str()
                    .map(str::to_owned),
                occurred_at: now.clone(),
                payload: cleared,
                ..Domain::default()
            });
        }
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
            .filter(|item| {
                let started = item
                    .get("startedAt")
                    .filter(|at| !at.is_null())
                    .or_else(|| item.get("updatedAt"))
                    .and_then(Value::as_str)
                    .and_then(|at| at.parse::<jiff::Timestamp>().ok());
                match (started, released) {
                    (Some(started), Some(released)) => started <= released,
                    _ => true,
                }
            })
            .collect();
        for mut item in items {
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
            let text = |value: &Value| value.as_str().map(str::to_owned);
            if let Some(mut node) = node.filter(|node| {
                matches!(
                    node["status"].as_str(),
                    Some("pending" | "running" | "waiting")
                )
            }) {
                node.insert("status".into(), json!("interrupted"));
                node.insert("completedAt".into(), json!(now));
                events.push(Domain {
                    kind: "node.updated",
                    thread_id: thread_id.to_owned(),
                    run_id: text(&node["runId"]),
                    node_id: text(&node["id"]),
                    driver: driver.clone(),
                    occurred_at: now.clone(),
                    payload: node,
                    ..Domain::default()
                });
            }
            item.insert("status".into(), json!("interrupted"));
            item.insert("completedAt".into(), json!(now));
            item.insert("updatedAt".into(), json!(now));
            events.push(Domain {
                kind: "turn-item.updated",
                thread_id: thread_id.to_owned(),
                run_id: text(&item["runId"]),
                node_id: text(&item["nodeId"]),
                driver: driver.clone(),
                occurred_at: now,
                payload: item,
                ..Domain::default()
            });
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
            let result = tokio::time::timeout(Duration::from_secs(5), future)
                .await
                .unwrap();
            let Err(error) = result else {
                panic!("the opener must reject poisoned state");
            };
            assert!(error.contains("close registry is poisoned"));
        }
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

        let deadline = Duration::from_secs(5);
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
            mcp_credential: Default::default(),
            ends_work_with_process,
            _agent_guard: None,
        }
    }

    #[test]
    fn a_released_session_is_stopped_without_its_startup_phase() {
        let opened = json!({
            "id": "s",
            "status": "ready",
            "capabilities": {},
            "extensionStatuses": [{ "id": "x" }],
            "startupPhase": "ready",
            "startupPhaseThreadId": "t",
            "updatedAt": "2026-12-01T00:00:00.000Z",
            "lastError": "old",
        });
        let session = held(opened, false);
        let payload = released(session.reported().unwrap(), "2026-12-03T00:00:00.000Z");
        assert_eq!(
            Value::Object(payload).to_string(),
            json!({
                "id": "s",
                "status": "stopped",
                "capabilities": {},
                "extensionStatuses": [],
                "updatedAt": "2026-12-03T00:00:00.000Z",
                "lastError": null,
            })
            .to_string()
        );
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
