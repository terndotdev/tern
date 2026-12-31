//! Ports of tests that close a listener and then look at its port, or listen on it again.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::ops::Range;

use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};

/// Below the ports a system gives to whoever asks for any, with port 0 or by connecting to
/// something: those start at 32768 on Linux, and at 49152 on macOS and Windows.
const NEVER_GIVEN: Range<u16> = 20_000..30_000;

/// A port on 127.0.0.1 that stays the test's own while its listener is closed. One that the system
/// picked could go to another test meanwhile.
pub struct OwnPort {
    pub address: SocketAddr,
    /// The UDP port of the same number, which nothing here talks to. Another test that looks for a
    /// port of its own cannot bind it, and takes the next one.
    _claim: UdpSocket,
}

impl OwnPort {
    /// The port, and a listener on it.
    pub async fn listen() -> io::Result<(Self, TcpListener)> {
        let mut refused = io::Error::from(io::ErrorKind::AddrInUse);
        for port in NEVER_GIVEN {
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            // The claim comes first: a port whose listener is closed right now looks free.
            let claimed = match UdpSocket::bind(address).await {
                Ok(claim) => TcpListener::bind(address).await.map(|tcp| (claim, tcp)),
                Err(error) => Err(error),
            };
            match claimed {
                Ok((claim, listener)) => {
                    let port = Self {
                        address,
                        _claim: claim,
                    };
                    return Ok((port, listener));
                }
                Err(error) => refused = error,
            }
        }
        Err(refused)
    }
}

/// Waits until nothing accepts connections on `address`, an [`OwnPort`]'s. On Unix, a process that
/// is being started, by this test or another, holds a copy of this process's sockets until its
/// exec, so a listener closed meanwhile takes connections a moment longer. Nobody answers those:
/// they end when the last copy closes.
pub async fn refused(address: SocketAddr) {
    while let Ok(mut held) = TcpStream::connect(address).await {
        let _ = held.read(&mut [0]).await;
    }
}
