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
