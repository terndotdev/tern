//! One initialized app-server connection for an instance. Native threads have
//! their own lifetimes inside it and may outlive the connection.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_bridge::codec::RpcError;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::methods::{
    Initialize, Initialized, Request, Thread, ThreadResume, ThreadStart, Unsubscribe,
    UnsubscribeStatus,
};
use crate::{Client, Error, Event, Incoming};

const EVENT_BUFFER: usize = 128;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

type CloseOutcome = Result<(), RpcError>;
type CloseSignal = Arc<watch::Sender<Option<CloseOutcome>>>;
type CloseWaiter = watch::Receiver<Option<CloseOutcome>>;
type ThreadLock = tokio::sync::Mutex<()>;

#[derive(Default)]
struct ThreadLocks(Mutex<HashMap<String, Weak<ThreadLock>>>);

impl ThreadLocks {
    fn lock_for(&self, id: &str) -> Arc<ThreadLock> {
        let mut locks = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(lock) = locks.get(id).and_then(Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(ThreadLock::new(()));
        locks.insert(id.to_owned(), Arc::downgrade(&lock));
        lock
    }
}

#[derive(Default)]
struct ClosingThreads(Mutex<HashMap<String, CloseSignal>>);

impl ClosingThreads {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, CloseSignal>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn confirm_closed(&self, id: &str) {
        if let Some(signal) = self.lock().remove(id) {
            signal.send_replace(Some(Ok(())));
        }
    }

    fn take_if_current(&self, id: &str, signal: &CloseSignal) -> Option<CloseSignal> {
        let mut closing = self.lock();
        if closing
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, signal))
        {
            return closing.remove(id);
        }
        None
    }

    fn pending(&self, id: &str) -> Option<CloseWaiter> {
        self.lock().get(id).map(|signal| signal.subscribe())
    }
}

/// Withdraw a close if its request never made it onto the connection's queue.
struct UnqueuedClose<'a> {
    table: &'a ClosingThreads,
    thread_id: &'a str,
    signal: Option<CloseSignal>,
}

impl Drop for UnqueuedClose<'_> {
    fn drop(&mut self) {
        if let Some(signal) = &self.signal {
            self.table.take_if_current(self.thread_id, signal);
        }
    }
}

pub struct Session {
    client: Client,
    closing: Arc<ClosingThreads>,
    lifecycle: ThreadLocks,
}

impl Session {
    pub async fn open(
        command: Command,
        initialize: Initialize,
    ) -> Result<(Self, Initialized, Incoming), Error> {
        Self::open_with_guard(command, None, initialize).await
    }

    pub(crate) async fn open_with_guard(
        command: Command,
        guard: Option<Box<dyn Send>>,
        initialize: Initialize,
    ) -> Result<(Self, Initialized, Incoming), Error> {
        let (client, mut native_events) = Client::spawn_with_guard(command, guard)?;
        let closing = Arc::<ClosingThreads>::default();
        let closed = closing.clone();
        let (forward, events) = mpsc::channel(EVENT_BUFFER);
        tokio::spawn(async move {
            while let Some(event) = native_events.recv().await {
                if let Event::Notification { method, params } = &event
                    && method == "thread/closed"
                    && let Some(id) = params["threadId"].as_str()
                {
                    closed.confirm_closed(id);
                }
                if forward.send(event).await.is_err() {
                    break;
                }
            }
            closed.lock().clear();
        });
        let initialized = client.call(initialize).await?;
        client.notify("initialized", Value::Null).await?;
        Ok((
            Self {
                client,
                closing,
                lifecycle: ThreadLocks::default(),
            },
            initialized,
            events,
        ))
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub async fn start_thread(&self, cwd: String) -> Result<Thread, Error> {
        self.start_thread_with(ThreadStart {
            cwd,
            model: None,
            config: None,
        })
        .await
    }

    pub(crate) async fn start_thread_with(&self, start: ThreadStart) -> Result<Thread, Error> {
        Ok(self.client.call(start).await?.thread)
    }

    pub async fn resume_thread(&self, thread_id: &str, cwd: String) -> Result<Thread, Error> {
        self.resume_thread_with(ThreadResume {
            thread_id: thread_id.to_owned(),
            cwd,
            exclude_turns: true,
            model: None,
            config: None,
        })
        .await
    }

    pub(crate) async fn resume_thread_with(&self, resume: ThreadResume) -> Result<Thread, Error> {
        let thread_id = &resume.thread_id;
        let lifecycle = self.lifecycle.lock_for(thread_id);
        let _guard = lifecycle.lock().await;
        if let Some(closing) = self.closing.pending(thread_id) {
            // If unsubscribe was rejected, no close from this session can
            // still race the resume.
            let _ = wait_for_close(closing).await?;
        }
        let resumed = match self.client.call(resume.clone()).await {
            Err(Error::Rpc(error)) if archived(&error.message) => {
                self.client
                    .request("thread/unarchive", json!({ "threadId": thread_id }))
                    .await?;
                self.client.call(resume.clone()).await?
            }
            Err(Error::Rpc(error)) if error.message.contains(" is closing") => {
                if let Some(closing) = self.closing.pending(thread_id) {
                    let _ = wait_for_close(closing).await?;
                    self.client.call(resume.clone()).await?
                } else {
                    return Err(Error::Rpc(error));
                }
            }
            result => result?,
        };
        if resumed.thread.id != *thread_id {
            return Err(Error::ThreadMismatch);
        }
        Ok(resumed.thread)
    }

    pub async fn close_thread(&self, thread_id: &str) -> Result<(), Error> {
        let lifecycle = self.lifecycle.lock_for(thread_id);
        let _guard = lifecycle.lock().await;
        let close = {
            let mut closing = self.closing.lock();
            match closing.get(thread_id) {
                Some(signal) => Err(signal.subscribe()),
                None => {
                    let signal = Arc::new(watch::channel(None).0);
                    closing.insert(thread_id.to_owned(), signal.clone());
                    Ok(signal)
                }
            }
        };
        let signal = match close {
            Ok(signal) => signal,
            Err(pending) => return wait_for_close(pending).await?.map_err(Error::Rpc),
        };
        let mut unqueued = UnqueuedClose {
            table: &self.closing,
            thread_id,
            signal: Some(signal.clone()),
        };
        let (deadline, reply) = self
            .client
            .begin_call(Unsubscribe {
                thread_id: thread_id.to_owned(),
            })
            .await?;
        unqueued.signal = None;

        // Process the reply beyond the caller's wait. A native close
        // notification can also settle the thread and release the handler.
        let pending = signal.subscribe();
        let mut confirmation = pending.clone();
        let closing = self.closing.clone();
        let thread_id = thread_id.to_owned();
        let handler = tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                result = reply => result,
                outcome = confirmation.wait_for(Option::is_some) => {
                    return outcome.map(|_| ()).map_err(|_| Error::Closed);
                }
            };
            match &result {
                Ok(reply)
                    if matches!(
                        reply.status,
                        UnsubscribeStatus::NotLoaded | UnsubscribeStatus::NotSubscribed
                    ) =>
                {
                    if let Some(signal) = closing.take_if_current(&thread_id, &signal) {
                        signal.send_replace(Some(Ok(())));
                    }
                }
                Err(Error::Rpc(error)) => {
                    if let Some(signal) = closing.take_if_current(&thread_id, &signal) {
                        signal.send_replace(Some(Err(error.clone())));
                    }
                }
                _ => {}
            }
            result.map(|_| ())
        });
        tokio::time::timeout_at(deadline, handler)
            .await
            .map_err(|_| Error::Timeout(Unsubscribe::METHOD.to_owned()))?
            .map_err(|_| Error::Closed)??;
        // A close whose confirmation times out remains pending until the
        // app-server emits thread/closed or the connection ends.
        wait_for_close(pending).await?.map_err(Error::Rpc)
    }
}

async fn wait_for_close(mut closing: CloseWaiter) -> Result<CloseOutcome, Error> {
    let outcome = tokio::time::timeout(CLOSE_TIMEOUT, closing.wait_for(Option::is_some))
        .await
        .map_err(|_| Error::ThreadCloseTimeout)?
        .map_err(|_| Error::Closed)?;
    outcome.clone().ok_or(Error::Closed)
}

pub(crate) fn archived(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("codex unarchive")
        || (message.contains("session ") && message.contains(" is archived"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn close_waiter_preserves_rpc_failure_and_distinguishes_disconnect() {
        let remote_error = RpcError::new(RpcError::FAILED, "the app-server refused to close");
        let (sender, receiver) = watch::channel(Some(Err(remote_error.clone())));
        drop(sender);
        assert_eq!(wait_for_close(receiver).await.unwrap(), Err(remote_error));

        let (sender, receiver) = watch::channel(None);
        drop(sender);
        assert!(matches!(wait_for_close(receiver).await, Err(Error::Closed)));
    }
}
