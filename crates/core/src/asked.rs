use std::marker::PhantomData;
use std::pin::Pin;

use tokio::sync::oneshot;

use crate::Unique;

/// A pending question. Dropping it tells a read that nobody waits for it.
pub struct Asked<T> {
    number: Unique,
    _alive: oneshot::Sender<()>,
    _of: PhantomData<fn() -> T>,
}

/// Travels with the request, once, to identify its answer.
#[must_use = "a question nobody sends is never answered"]
pub struct Ticket<T> {
    number: Unique,
    gone: oneshot::Receiver<()>,
    _of: PhantomData<fn() -> T>,
}

/// Only the [`Asked`] that issued the ticket can open this result.
#[must_use]
pub struct Answer<T> {
    number: Unique,
    value: Result<T, String>,
}

/// Work that returns an input unless a read was cancelled.
#[must_use = "work nobody runs is never done"]
pub struct Job<I>(pub Pin<Box<dyn Future<Output = Option<I>> + Send>>);

impl<T: Send + 'static> Asked<T> {
    pub fn new() -> (Self, Ticket<T>) {
        let number = Unique::fresh();
        let (alive, gone) = oneshot::channel();
        (
            Self {
                number,
                _alive: alive,
                _of: PhantomData,
            },
            Ticket {
                number,
                gone,
                _of: PhantomData,
            },
        )
    }

    /// Returns `None` for an answer to another question, even of the same type.
    pub fn open(&self, answer: Answer<T>) -> Option<Result<T, String>> {
        (answer.number == self.number).then_some(answer.value)
    }
}

impl<T: Send + 'static> Ticket<T> {
    pub fn answer(self, value: Result<T, String>) -> Answer<T> {
        Answer {
            number: self.number,
            value,
        }
    }

    /// Stop polling the read once its owner is gone, even if it hasn't started.
    pub fn read<I: 'static>(
        self,
        work: impl Future<Output = Result<T, String>> + Send + 'static,
        done: impl FnOnce(Answer<T>) -> I + Send + 'static,
    ) -> Job<I> {
        let number = self.number;
        Job(Box::pin(async move {
            tokio::select! {
                biased;
                _ = self.gone => None,
                value = work => Some(done(Answer { number, value })),
            }
        }))
    }

    /// Finish the write even if the question goes away. Dropping a file save
    /// halfway through could leave a partial file on disk.
    pub fn write<I: 'static>(
        self,
        work: impl Future<Output = Result<T, String>> + Send + 'static,
        done: impl FnOnce(Answer<T>) -> I + Send + 'static,
    ) -> Job<I> {
        Job(Box::pin(async move { Some(done(self.answer(work.await))) }))
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};

    use futures_util::FutureExt as _;

    use super::*;

    #[test]
    fn only_the_original_question_accepts_its_answer() {
        let (asked, ticket) = Asked::new();
        let (other, other_ticket) = Asked::new();
        assert_eq!(other.open(ticket.answer(Ok(42))), None);
        drop(asked);
        let failure = Err("unavailable".to_owned());
        assert_eq!(
            other.open(other_ticket.answer(failure.clone())),
            Some(failure)
        );
    }

    #[test]
    fn a_read_returns_its_result_while_the_owner_waits() {
        let (asked, ticket) = Asked::new();
        let job = ticket.read(ready(Ok(42)), |answer| answer);
        assert_eq!(
            job.0.now_or_never().flatten().and_then(|a| asked.open(a)),
            Some(Ok(42))
        );
    }

    #[test]
    fn a_pending_read_stops_when_the_question_goes_away() {
        let (asked, ticket) = Asked::<()>::new();
        let mut job = ticket.read(pending(), |answer| answer);
        assert!(job.0.as_mut().now_or_never().is_none());
        drop(asked);
        assert!(matches!(job.0.now_or_never(), Some(None)));
    }

    #[test]
    fn a_read_does_not_start_after_the_question_goes_away() {
        let (asked, ticket) = Asked::new();
        let job = ticket.read(ready(Ok(42)), |answer| answer);
        drop(asked);
        assert!(matches!(job.0.now_or_never(), Some(None)));
    }

    #[test]
    fn a_pending_write_finishes_after_the_question_goes_away() {
        let (asked, ticket) = Asked::new();
        let (finish, wait) = oneshot::channel();
        let mut job = ticket.write(async move { wait.await.unwrap() }, |answer| answer);
        assert!(job.0.as_mut().now_or_never().is_none());
        drop(asked);
        assert!(job.0.as_mut().now_or_never().is_none());
        finish.send(Ok(42)).unwrap();
        let answer = job.0.now_or_never().flatten().unwrap();
        assert_eq!(answer.value, Ok(42));
    }
}
