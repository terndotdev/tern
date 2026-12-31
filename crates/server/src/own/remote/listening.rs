//! Starting and stopping the listener for clients on other computers while the server runs.
//!
//! Only one runs at a time, and one call changes that at a time. Stopping it closes every
//! connection that came in through it ([`Cut`]) and nothing else: what the agents, terminals and
//! workflows do belongs to the server, not to a connection.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use hyper::Request;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Semaphore, mpsc, watch};
use tokio::task::JoinHandle;

use super::cut::{Cut, stopped};
use super::{Attempts, Own, answer, spawn_boxed};

/// Connections served at once. A socket that opened no longer counts, so this many clients
/// that have not shown a credential yet can wait on the server, and no more.
const MAX_CONNECTIONS: usize = 256;
/// How long a connection may take to send a request's headers, or stay idle between two.
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to wait after a connection could not be accepted, such as with too many files open.
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);
/// How long stopping waits for the connections to close. They do as soon as their tasks run.
const CLOSING: Duration = Duration::from_secs(5);

/// Why the listener did not start. What ran before still does.
#[derive(Debug)]
pub enum StartError {
    /// The text names no address.
    Invalid(String),
    /// Other computers can reach the address, and a session would cross the network in plain text.
    NotLoopback,
    /// It listens already, on this other address.
    Elsewhere(SocketAddr),
    /// Something else listens on the address, in the system's words.
    Taken(String),
    Failed(String),
}

/// The listener of a running server, and what outlives it.
#[derive(Default)]
pub struct Remote {
    /// Kept while the listener is off, so turning it off and on forgives nobody who guessed codes.
    attempts: Arc<Attempts>,
    running: Mutex<Option<Running>>,
}

struct Running {
    address: SocketAddr,
    accepting: JoinHandle<()>,
    /// Dropped to stop the listener and cut its connections, so one that is lost stops too.
    alive: watch::Sender<()>,
    /// Ends once the listener and all of its connections have closed.
    open: mpsc::Receiver<()>,
}

/// The addresses `text` names, all of them on this computer.
pub(super) async fn resolve(text: &str) -> Result<Vec<SocketAddr>, StartError> {
    let addresses: Vec<SocketAddr> = tokio::net::lookup_host(text)
        .await
        .map_err(|error| StartError::Invalid(error.to_string()))?
        .collect();
    if addresses.is_empty() || !addresses.iter().all(|address| address.ip().is_loopback()) {
        return Err(StartError::NotLoopback);
    }
    Ok(addresses)
}

pub(super) async fn listen(addresses: &[SocketAddr]) -> Result<TcpListener, StartError> {
    TcpListener::bind(addresses)
        .await
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AddrInUse => StartError::Taken(error.to_string()),
            _ => StartError::Failed(error.to_string()),
        })
}

impl Remote {
    /// For tests: runs the waits of those who guessed on `clock`, in milliseconds.
    pub fn set_clock(&self, clock: fn() -> i64) {
        *self
            .attempts
            .clock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = clock;
    }

    /// Where it listens, if it does. While a call starts or stops it, this waits for the outcome.
    pub async fn address(&self) -> Option<SocketAddr> {
        let running = self.running.lock().await;
        running.as_ref().map(|running| running.address)
    }

    /// Listens on `address`. One that listens there already goes on as it is.
    pub async fn start(&self, own: &Arc<Own>, address: &str) -> Result<SocketAddr, StartError> {
        let wanted = resolve(address).await?;
        let mut running = self.running.lock().await;
        if let Some(running) = running.as_ref() {
            let on = running.address;
            // Port 0 asks for any port.
            let same = |wanted: &SocketAddr| {
                wanted.ip() == on.ip() && (wanted.port() == 0 || wanted.port() == on.port())
            };
            return if wanted.iter().any(same) {
                Ok(on)
            } else {
                Err(StartError::Elsewhere(on))
            };
        }
        let started = self.run(own, listen(&wanted).await?)?;
        Ok(running.insert(started).address)
    }

    /// Serves on `listener`, which is bound already. One that ran before is cut off.
    pub async fn serve(&self, own: &Arc<Own>, listener: TcpListener) -> Result<(), StartError> {
        let started = self.run(own, listener)?;
        *self.running.lock().await = Some(started);
        Ok(())
    }

    /// Stops the listener and closes its connections. When it returns, its address is free again.
    /// One that is off stays off.
    pub async fn stop(&self) {
        let mut running = self.running.lock().await;
        let Some(mut stopping) = running.take() else {
            return;
        };
        drop(stopping.alive);
        let _ = stopping.accepting.await;
        let closed = tokio::time::timeout(CLOSING, stopping.open.recv()).await;
        if closed.is_err() {
            tracing::warn!("remote connections are still closing");
        }
        tracing::info!(address = %stopping.address, "stopped listening for remote clients");
    }

    fn run(&self, own: &Arc<Own>, listener: TcpListener) -> Result<Running, StartError> {
        let address = listener
            .local_addr()
            .map_err(|error| StartError::Failed(error.to_string()))?;
        let (alive, running) = watch::channel(());
        let (opened, open) = mpsc::channel(1);
        let (own, attempts) = (own.clone(), self.attempts.clone());
        let accepting = spawn_boxed(Box::pin(async move {
            tokio::select! {
                biased;
                () = stopped(&running) => {}
                () = accept(&listener, own, attempts, &running, opened) => {}
            }
        }));
        tracing::info!(%address, "listening for remote clients");
        Ok(Running {
            address,
            accepting,
            alive,
            open,
        })
    }
}

/// Accepts connections for good. Each lasts as long as `running` at most.
async fn accept(
    listener: &TcpListener,
    own: Arc<Own>,
    attempts: Arc<Attempts>,
    running: &watch::Receiver<()>,
    opened: mpsc::Sender<()>,
) {
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        // The semaphore is never closed.
        let Ok(connection) = connections.clone().acquire_owned().await else {
            return;
        };
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::warn!(%error, "could not accept a remote client");
                tokio::time::sleep(ACCEPT_PAUSE).await;
                continue;
            }
        };
        let (own, attempts) = (own.clone(), attempts.clone());
        let stopped = stopped(running);
        let stream = Cut::new(stream, opened.clone(), running);
        spawn_boxed(Box::pin(async move {
            let _connection = connection;
            let service = service_fn(move |request: Request<Incoming>| {
                let (own, attempts) = (own.clone(), attempts.clone());
                async move { Ok::<_, Infallible>(answer(request, own, &attempts, peer.ip()).await) }
            });
            let serving = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades();
            let served = tokio::select! {
                biased;
                // A request that waits for its answer neither reads nor writes meanwhile.
                () = stopped => return,
                served = serving => served,
            };
            if let Err(error) = served
                && !error.is_incomplete_message()
            {
                tracing::debug!(%error, "a remote connection ended with an error");
            }
        }));
    }
}
