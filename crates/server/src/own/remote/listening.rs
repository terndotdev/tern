//! Starting and stopping the listener for clients on other computers while the server runs.
//!
//! Only one runs for a proxy of the user's at a time, and one call changes that at a time. The one
//! for the tailnet helper is apart from it and belongs to who runs the helper
//! ([`Remote::listen_to_helper`]). Stopping either closes every connection that came in through it
//! ([`Cut`]) and nothing else: what the agents, terminals and workflows do belongs to the server,
//! not to a connection.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use hyper::Request;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tern_server_auth::remote::proxy_header::{self, Secret};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Semaphore, mpsc, watch};
use tokio::task::JoinHandle;

use super::cut::{Cut, stopped};
use super::{Attempts, Front, Own, Visitor, answer, spawn_boxed};

/// Connections served at once. A socket that opened no longer counts, so this many clients
/// that have not shown a credential yet can wait on the server, and no more.
const MAX_CONNECTIONS: usize = 256;
/// How long a connection may take to send a request's headers, or stay idle between two.
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the helper may take to say whom a connection is from. It writes that first thing, so
/// whoever takes longer is another program.
const INTRODUCTION: Duration = Duration::from_secs(5);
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

/// The listeners of a running server, and what outlives them.
#[derive(Default)]
pub struct Remote {
    /// Kept while a listener is off, so turning it off and on forgives nobody who guessed codes.
    /// Both listeners count here, so nobody who must wait at one goes on at the other.
    attempts: Arc<Attempts>,
    /// The listener behind a proxy of the user's.
    running: Mutex<Option<Listening>>,
}

/// A listener that runs, until this is dropped.
pub struct Listening {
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
        let started = self.run(own, listen(&wanted).await?, Front::Proxy)?;
        Ok(running.insert(started).address)
    }

    /// Serves on `listener`, which is bound already. One that ran before is cut off.
    pub async fn serve(&self, own: &Arc<Own>, listener: TcpListener) -> Result<(), StartError> {
        let started = self.run(own, listener, Front::Proxy)?;
        *self.running.lock().await = Some(started);
        Ok(())
    }

    /// Stops the listener and closes its connections. When it returns, its address is free again.
    /// One that is off stays off.
    pub async fn stop(&self) {
        let mut running = self.running.lock().await;
        if let Some(stopping) = running.take() {
            stopping.stop().await;
        }
    }

    /// Listens for the tailnet helper, on any port that is free. It serves only connections that
    /// begin with the helper's header and `secret`, and takes each visitor to be who that says.
    /// Every start of the helper gets a listener and a secret of its own.
    pub async fn listen_to_helper(
        &self,
        own: &Arc<Own>,
        secret: Secret,
    ) -> Result<Listening, StartError> {
        let listener = listen(&[(Ipv4Addr::LOCALHOST, 0).into()]).await?;
        self.run(own, listener, Front::Helper(secret))
    }

    fn run(
        &self,
        own: &Arc<Own>,
        listener: TcpListener,
        front: Front,
    ) -> Result<Listening, StartError> {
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
                () = accept(&listener, front, own, attempts, &running, opened) => {}
            }
        }));
        tracing::info!(%address, "listening for remote clients");
        Ok(Listening {
            address,
            accepting,
            alive,
            open,
        })
    }
}

impl Listening {
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Stops listening and closes the connections. When it returns, the address is free again.
    pub async fn stop(mut self) {
        drop(self.alive);
        let _ = self.accepting.await;
        let closed = tokio::time::timeout(CLOSING, self.open.recv()).await;
        if closed.is_err() {
            tracing::warn!("remote connections are still closing");
        }
        tracing::info!(address = %self.address, "stopped listening for remote clients");
    }
}

/// The visitor that the helper's header at the start of `stream` names, or `None` when there is no
/// header with `secret`. Nothing after the header is read.
async fn introduced(stream: &mut (impl AsyncRead + Unpin), secret: &Secret) -> Option<IpAddr> {
    let reading = async {
        let mut start = [0; proxy_header::START];
        stream.read_exact(&mut start).await.ok()?;
        let mut rest = vec![0; proxy_header::rest(&start)?];
        stream.read_exact(&mut rest).await.ok()?;
        proxy_header::visitor(&start, &rest, secret)
    };
    tokio::time::timeout(INTRODUCTION, reading).await.ok()?
}

/// Accepts connections for good. Each lasts as long as `running` at most.
async fn accept(
    listener: &TcpListener,
    front: Front,
    own: Arc<Own>,
    attempts: Arc<Attempts>,
    running: &watch::Receiver<()>,
    opened: mpsc::Sender<()>,
) {
    let front = Arc::new(front);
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
        let (own, attempts, front) = (own.clone(), attempts.clone(), front.clone());
        let stopped = stopped(running);
        let mut stream = Cut::new(stream, opened.clone(), running);
        spawn_boxed(Box::pin(async move {
            let _connection = connection;
            let visitor = match &*front {
                Front::Proxy => Visitor::Behind(peer.ip()),
                Front::Helper(secret) => {
                    let Some(address) = introduced(&mut stream, secret).await else {
                        // Closed without an answer, which would tell a program what listens here.
                        tracing::debug!("refused a connection that is not from the tailnet helper");
                        return;
                    };
                    Visitor::At(address)
                }
            };
            let service = service_fn(move |request: Request<Incoming>| {
                let (own, attempts) = (own.clone(), attempts.clone());
                async move { Ok::<_, Infallible>(answer(request, own, &attempts, visitor).await) }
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

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;
    use tokio::time::Instant;

    use super::*;

    const SECRET: [u8; proxy_header::SECRET] = [7; proxy_header::SECRET];

    /// The helper's header for a visitor at 203.0.113.7.
    fn header() -> Vec<u8> {
        let mut header = b"\r\n\r\n\0\r\nQUIT\n\x21\x11\0\x2f".to_vec();
        header.extend([
            203, 0, 113, 7, 127, 0, 0, 1, 0xC3, 0x50, 0x0E, 0xC5, 0xE0, 0, 32,
        ]);
        header.extend(SECRET);
        header
    }

    #[tokio::test]
    async fn a_header_in_pieces_is_read_and_nothing_after_it() {
        let (mut near, mut far) = tokio::io::duplex(1);
        let writing = tokio::spawn(async move {
            far.write_all(&header()).await.unwrap();
            far.write_all(b"GET /").await.unwrap();
        });
        let visitor = introduced(&mut near, &SECRET.into()).await;
        assert_eq!(visitor, Some(Ipv4Addr::new(203, 0, 113, 7).into()));
        let mut request = String::new();
        near.read_to_string(&mut request).await.unwrap();
        assert_eq!(request, "GET /");
        writing.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn whoever_does_not_finish_a_header_is_not_waited_for() {
        let header = header();
        for sent in [0, 1, proxy_header::START, header.len() - 1] {
            let (mut near, mut far) = tokio::io::duplex(header.len());
            far.write_all(&header[..sent]).await.unwrap();
            let began = Instant::now();
            assert_eq!(introduced(&mut near, &SECRET.into()).await, None);
            assert_eq!(began.elapsed(), INTRODUCTION, "{sent} bytes");
        }
    }
}
