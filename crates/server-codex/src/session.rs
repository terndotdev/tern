//! One initialized app-server connection for an instance. Native threads have
//! their own lifetimes inside it and may outlive the connection.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::methods::{
    Initialize, Initialized, Thread, ThreadResume, ThreadStart, Unsubscribe, UnsubscribeStatus,
};
use crate::{Client, Error, Event, Incoming};

const EVENT_BUFFER: usize = 128;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

type CloseSignal = Arc<watch::Sender<bool>>;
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
            signal.send_replace(true);
        }
    }

    fn clear_if_current(&self, id: &str, signal: &CloseSignal) {
        let mut closing = self.lock();
        if closing
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, signal))
        {
            closing.remove(id);
        }
    }

    fn pending(&self, id: &str) -> Option<watch::Receiver<bool>> {
        self.lock().get(id).map(|signal| signal.subscribe())
    }
}

/// Cleanup after timeout, request failure or cancellation. A later close may
/// already be waiting, so remove only this invocation's entry.
struct RemoveClose<'a> {
    table: &'a ClosingThreads,
    thread_id: &'a str,
    signal: CloseSignal,
}

impl Drop for RemoveClose<'_> {
    fn drop(&mut self) {
        self.table.clear_if_current(self.thread_id, &self.signal);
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
        let (client, mut native_events) = Client::spawn(command)?;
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
        Ok(self.client.call(ThreadStart { cwd }).await?.thread)
    }

    pub async fn resume_thread(&self, thread_id: &str, cwd: String) -> Result<Thread, Error> {
        let lifecycle = self.lifecycle.lock_for(thread_id);
        let _guard = lifecycle.lock().await;
        if let Some(closing) = self.closing.pending(thread_id) {
            wait_closed(closing).await?;
        }
        let resume = || ThreadResume {
            thread_id: thread_id.to_owned(),
            cwd: cwd.clone(),
            exclude_turns: true,
        };
        let resumed = match self.client.call(resume()).await {
            Err(Error::Rpc(error)) if archived(&error.message) => {
                self.client
                    .request("thread/unarchive", json!({ "threadId": thread_id }))
                    .await?;
                self.client.call(resume()).await?
            }
            Err(Error::Rpc(error)) if error.message.contains(" is closing") => {
                if let Some(closing) = self.closing.pending(thread_id) {
                    wait_closed(closing).await?;
                    self.client.call(resume()).await?
                } else {
                    return Err(Error::Rpc(error));
                }
            }
            result => result?,
        };
        if resumed.thread.id != thread_id {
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
                    let signal = Arc::new(watch::channel(false).0);
                    closing.insert(thread_id.to_owned(), signal.clone());
                    Ok(signal)
                }
            }
        };
        let signal = match close {
            Ok(signal) => signal,
            Err(pending) => return wait_closed(pending).await,
        };
        let _remove = RemoveClose {
            table: &self.closing,
            thread_id,
            signal: signal.clone(),
        };
        let reply = self.client.call(Unsubscribe(thread_id)).await?;
        match reply.status {
            UnsubscribeStatus::NotLoaded | UnsubscribeStatus::NotSubscribed => {
                self.closing.confirm_closed(thread_id);
                Ok(())
            }
            UnsubscribeStatus::Unsubscribed => wait_closed(signal.subscribe()).await,
        }
    }
}

async fn wait_closed(mut closing: watch::Receiver<bool>) -> Result<(), Error> {
    tokio::time::timeout(CLOSE_TIMEOUT, closing.wait_for(|closed| *closed))
        .await
        .map_err(|_| Error::ThreadCloseTimeout)?
        .map(|_| ())
        .map_err(|_| Error::Closed)
}

fn archived(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("codex unarchive")
        || (message.contains("session ") && message.contains(" is archived"))
}
