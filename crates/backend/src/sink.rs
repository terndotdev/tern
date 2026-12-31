//! Where a source of events sends them.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio::sync::mpsc;

/// The end one source sends its events to: the backend, or a feature that
/// follows streams on the backend's thread.
///
/// The channel behind it belongs to whoever takes the events, and carries every
/// source's in the order they were sent. Its own type has a variant for each
/// source, so a source without one cannot be given a sink.
pub struct Sink<T>(Arc<dyn Channel<T>>);

/// The channel is gone with whoever took the events, and the event with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gone;

impl<T: 'static> Sink<T> {
    /// Sends into `channel`, each event wrapped as its source's.
    pub fn new<M: Send + 'static>(channel: &mpsc::UnboundedSender<M>, wrap: fn(T) -> M) -> Self {
        Self(Arc::new(Wrapped {
            channel: channel.clone(),
            wrap,
        }))
    }

    pub fn send(&self, event: T) -> Result<(), Gone> {
        self.0.send(event)
    }

    /// Waits until nobody takes the events any more.
    pub async fn closed(&self) {
        self.0.closed().await
    }
}

// Derived, it would ask the event to be `Clone` too.
impl<T> Clone for Sink<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// Hides the channel's own type, which a source does not know.
trait Channel<T>: Send + Sync {
    fn send(&self, event: T) -> Result<(), Gone>;
    fn closed(&self) -> BoxFuture<'_, ()>;
}

struct Wrapped<T, M> {
    channel: mpsc::UnboundedSender<M>,
    wrap: fn(T) -> M,
}

impl<T, M: Send> Channel<T> for Wrapped<T, M> {
    fn send(&self, event: T) -> Result<(), Gone> {
        self.channel.send((self.wrap)(event)).map_err(|_| Gone)
    }

    fn closed(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.channel.closed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    enum Taken {
        Number(u8),
        Text(&'static str),
    }

    #[tokio::test]
    async fn every_source_sends_into_one_channel_in_order() {
        let (to, mut taken) = mpsc::unbounded_channel();
        let numbers = Sink::new(&to, Taken::Number);
        let texts = Sink::new(&to, Taken::Text);
        drop(to);
        numbers.send(1).unwrap();
        texts.clone().send("a").unwrap();
        numbers.send(2).unwrap();
        // The channel ends with its last source.
        drop((numbers, texts));
        let mut all = Vec::new();
        while let Some(event) = taken.recv().await {
            all.push(event);
        }
        assert_eq!(all, [Taken::Number(1), Taken::Text("a"), Taken::Number(2)]);
    }

    #[tokio::test]
    async fn a_source_hears_that_nobody_takes_its_events() {
        let (to, taken) = mpsc::unbounded_channel();
        let numbers = Sink::new(&to, Taken::Number);
        drop(taken);
        numbers.closed().await;
        assert_eq!(numbers.send(1), Err(Gone));
    }
}
