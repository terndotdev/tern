//! A connection that can be cut from outside. It sits below HTTP, so it cuts whatever the
//! connection has become: a request, a response being sent, a WebSocket or a device stream, and one
//! that is just turning from the first into the last.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{mpsc, watch};

/// Resolves once the listener stops, also for one that already has.
pub(super) type Stopped = Pin<Box<dyn Future<Output = ()> + Send>>;

/// When the sender of `running` is dropped, which is how a listener stops. Nothing is ever sent.
pub(super) fn stopped(running: &watch::Receiver<()>) -> Stopped {
    let mut running = running.clone();
    Box::pin(async move { while running.changed().await.is_ok() {} })
}

/// `stream` until the listener stops. From then on it is closed, and reads and writes fail.
pub(super) struct Cut<S> {
    /// The stream, with what tells the listener that it is still open.
    open: Option<(S, mpsc::Sender<()>)>,
    /// One for each direction, since each may be waited for by a task of its own.
    reads: Stopped,
    writes: Stopped,
}

impl<S: Unpin> Cut<S> {
    pub fn new(stream: S, open: mpsc::Sender<()>, running: &watch::Receiver<()>) -> Self {
        Self {
            open: Some((stream, open)),
            reads: stopped(running),
            writes: stopped(running),
        }
    }

    fn reader(&mut self, context: &mut Context<'_>) -> io::Result<Pin<&mut S>> {
        Self::still_open(&mut self.open, &mut self.reads, context)
    }

    fn writer(&mut self, context: &mut Context<'_>) -> io::Result<Pin<&mut S>> {
        Self::still_open(&mut self.open, &mut self.writes, context)
    }

    /// The stream, unless the listener stopped, which wakes `context` when it does.
    fn still_open<'a>(
        open: &'a mut Option<(S, mpsc::Sender<()>)>,
        stopped: &mut Stopped,
        context: &mut Context<'_>,
    ) -> io::Result<Pin<&'a mut S>> {
        if open.is_some() && stopped.as_mut().poll(context).is_ready() {
            // Closed here, whoever else still holds the connection.
            *open = None;
        }
        match open {
            Some((stream, _)) => Ok(Pin::new(stream)),
            None => Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "the listener for remote clients was stopped",
            )),
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Cut<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.reader(context)?.poll_read(context, buffer)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Cut<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.writer(context)?.poll_write(context, bytes)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        parts: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.writer(context)?.poll_write_vectored(context, parts)
    }

    fn is_write_vectored(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|(stream, _)| stream.is_write_vectored())
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer(context)?.poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let Ok(stream) = self.writer(context) else {
            // It is closed already.
            return Poll::Ready(Ok(()));
        };
        ready!(stream.poll_shutdown(context))?;
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[tokio::test]
    async fn both_directions_end_when_the_listener_stops() {
        let (listener, running) = watch::channel(());
        let (open, mut closed) = mpsc::channel(1);
        // Room for one byte, so the second write waits.
        let (near, mut far) = tokio::io::duplex(1);
        let (mut reads, mut writes) = tokio::io::split(Cut::new(near, open, &running));
        writes.write_all(b"a").await.unwrap();
        assert_eq!(far.read_u8().await.unwrap(), b'a');
        let reading = tokio::spawn(async move { reads.read_u8().await.unwrap_err().kind() });
        let writing =
            tokio::spawn(async move { writes.write_all(b"bcd").await.unwrap_err().kind() });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!reading.is_finished() && !writing.is_finished());
        drop(listener);
        let ended = async {
            assert_eq!(reading.await.unwrap(), io::ErrorKind::ConnectionAborted);
            assert_eq!(writing.await.unwrap(), io::ErrorKind::ConnectionAborted);
            assert!(closed.recv().await.is_none(), "the stream itself is closed");
        };
        tokio::time::timeout(Duration::from_secs(5), ended)
            .await
            .expect("both tasks were woken");
    }

    #[tokio::test]
    async fn a_connection_taken_as_the_listener_stops_is_closed_from_the_start() {
        let (listener, running) = watch::channel(());
        let (open, _closed) = mpsc::channel(1);
        let (near, mut far) = tokio::io::duplex(8);
        far.write_all(b"GET").await.unwrap();
        drop(listener);
        let mut cut = Cut::new(near, open, &running);
        assert!(cut.read_u8().await.is_err());
        assert!(cut.write_all(b"a").await.is_err());
        cut.shutdown().await.unwrap();
    }
}
