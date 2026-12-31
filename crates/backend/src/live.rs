//! An RPC tied to the socket on which the user chose its destination.

use super::*;
use tern_protocol::server::EnvironmentDescriptor;

#[derive(Debug, Clone)]
pub(super) struct Advertised {
    pub(super) id: Arc<()>,
    pub(super) environment: Option<EnvironmentDescriptor>,
}

/// A specific connected session of a backend. It cannot send to a later
/// connection, even if that connection has the same saved server address.
#[derive(Debug, Clone)]
pub struct Session {
    backend: Backend,
    advertised: Advertised,
}

impl Backend {
    /// The live session once it has sent its config snapshot.
    pub fn session(&self) -> Option<Session> {
        self.sessions.has_changed().ok()?;
        Some(Session {
            advertised: self.sessions.borrow().clone()?,
            backend: self.clone(),
        })
    }
}

/// The connection that a backend made with [`Backend::record_live`] has while its test
/// says so, and what that is asked.
#[cfg(feature = "testing")]
pub struct RecordedLive {
    sessions: watch::Sender<Option<Advertised>>,
    received: mpsc::UnboundedReceiver<Request>,
}

#[cfg(feature = "testing")]
impl RecordedLive {
    /// Begins another connection, over which its config came.
    pub fn connect(&self) {
        self.sessions.send_replace(Some(Advertised {
            id: Arc::new(()),
            environment: None,
        }));
    }

    pub fn disconnect(&self) {
        self.sessions.send_replace(None);
    }

    /// How many streams and calls were asked for on a [`Session`] since the last time.
    pub fn asked(&mut self) -> usize {
        std::iter::from_fn(|| self.received.try_recv().ok())
            .filter(|request| matches!(request, Request::CallOn(..)))
            .count()
    }
}

#[cfg(feature = "testing")]
impl Backend {
    /// A backend that records what is asked on its [`Session`], which it has as its test
    /// says, without opening a connection.
    pub fn record_live() -> (Self, RecordedLive) {
        let (requests, received) = mpsc::unbounded_channel();
        let (live, sessions) = watch::channel(None);
        let backend = Self {
            requests,
            sessions,
            ..Self::unconnected()
        };
        let recorded = RecordedLive {
            sessions: live,
            received,
        };
        (backend, recorded)
    }
}

impl Session {
    pub fn same_connection(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.advertised.id, &other.advertised.id)
    }

    pub fn environment(&self) -> Option<&EnvironmentDescriptor> {
        self.advertised.environment.as_ref()
    }

    pub fn is_connected(&self) -> bool {
        self.backend.sessions.has_changed().is_ok()
            && self
                .backend
                .sessions
                .borrow()
                .as_ref()
                .is_some_and(|live| Arc::ptr_eq(&self.advertised.id, &live.id))
    }

    /// Waits for the session to end, even if its address reconnects.
    pub async fn disconnected(&self) {
        let mut current = self.backend.sessions.clone();
        loop {
            if !current
                .borrow_and_update()
                .as_ref()
                .is_some_and(|live| Arc::ptr_eq(&self.advertised.id, &live.id))
                || current.changed().await.is_err()
            {
                return;
            }
        }
    }

    /// Follows a stream on this connection until the receiver is dropped or the
    /// stream ends. Slow consumers see the latest item.
    pub fn latest<I, T>(&self, method: &'static str, input: I) -> watch::Receiver<Option<T>>
    where
        I: Serialize + Send + 'static,
        T: DeserializeOwned + Send + Sync + 'static,
    {
        self.latest_mapped(method, input, Result::ok)
    }

    /// Like `latest`, but also delivers the RPC's terminal error.
    pub fn latest_result<I, T>(
        &self,
        method: &'static str,
        input: I,
    ) -> watch::Receiver<Option<Result<T, RpcError>>>
    where
        I: Serialize + Send + 'static,
        T: DeserializeOwned + Send + Sync + 'static,
    {
        self.latest_mapped(method, input, Some)
    }

    fn latest_mapped<I, T, U>(
        &self,
        method: &'static str,
        input: I,
        map: impl Fn(Result<T, RpcError>) -> Option<U> + Send + 'static,
    ) -> watch::Receiver<Option<U>>
    where
        I: Serialize + Send + 'static,
        T: DeserializeOwned + Send + Sync + 'static,
        U: Send + Sync + 'static,
    {
        let (updates, receiver) = watch::channel(None);
        let session = self.clone();
        let call: Call = Box::new(move |connection| {
            if updates.is_closed() {
                return;
            }
            let mut stream = match connection.subscribe::<T>(method, input) {
                Ok(stream) => stream,
                Err(error) => {
                    if let Some(value) = map(Err(error)) {
                        updates.send_replace(Some(value));
                    }
                    return;
                }
            };
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        () = updates.closed() => break,
                        () = session.disconnected() => break,
                        item = stream.next() => {
                            let Some(item) = item else { break };
                            let failed = item.is_err();
                            if let Some(value) = map(item) {
                                updates.send_replace(Some(value));
                            }
                            if failed {
                                break;
                            }
                        },
                    }
                }
            });
        });
        let _ = self
            .backend
            .requests
            .send(Request::CallOn(self.advertised.id.clone(), call));
        receiver
    }

    /// Calls on this connection only, with a deadline even if the server
    /// still answers pings. Dropping the caller interrupts an in-flight RPC.
    pub async fn call<I, O>(&self, method: &'static str, input: I) -> Result<O, RpcError>
    where
        I: Serialize + Send + 'static,
        O: DeserializeOwned + Send + 'static,
    {
        let (mut reply, answer) = oneshot::channel();
        let call: Call = Box::new(move |connection| {
            let connection = connection.clone();
            tokio::spawn(async move {
                let request = connection.call(method, input);
                tokio::select! {
                    () = reply.closed() => {}
                    result = tokio::time::timeout(Duration::from_secs(20), request) => {
                        let result = result.unwrap_or(Err(RpcError::Interrupted));
                        let _ = reply.send(result);
                    }
                }
            });
        });
        self.backend
            .requests
            .send(Request::CallOn(self.advertised.id.clone(), call))
            .map_err(|_| RpcError::Interrupted)?;
        tokio::select! {
            biased;
            () = self.disconnected() => Err(RpcError::Interrupted),
            result = answer => result.unwrap_or(Err(RpcError::Interrupted)),
        }
    }
}

#[cfg(test)]
mod tests;
