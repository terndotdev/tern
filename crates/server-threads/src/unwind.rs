//! A panic in the work a thread waits on, taken as a failure of that work.
//!
//! The effects, the turns and a launch's preparation run detached: nobody hears of a panic in
//! one, and the thread it ran for would stay at `starting` or `running` until the server
//! restarted. So the panic is caught where the work's failures are handled, and goes the way an
//! error goes. The panic hook has run by then, so the server's log says what happened and where;
//! what is made of it here says only that something did, for a panic's own words can quote anything.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use futures_util::FutureExt;
use tokio::task::JoinError;

#[cfg(not(panic = "unwind"))]
compile_error!("a panic must unwind, in a release build too: a thread it leaves is settled here");

/// The work panicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Panicked;

impl fmt::Display for Panicked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "The server ran into an internal error. Try again; if it keeps failing, check the server log.",
        )
    }
}

/// Waits for `work`, which a panic ends with `Err`. What the work changed before it panicked may
/// be half done, so the caller lets go of it or puts it right.
pub(crate) async fn caught<T>(work: impl Future<Output = T>) -> Result<T, Panicked> {
    AssertUnwindSafe(work)
        .catch_unwind()
        .await
        .map_err(|_| Panicked)
}

/// [`caught`] for work that blocks.
pub(crate) fn caught_blocking<T>(work: impl FnOnce() -> T) -> Result<T, Panicked> {
    catch_unwind(AssertUnwindSafe(work)).map_err(|_| Panicked)
}

/// Runs `work` off the async threads. A panic in it goes on in the caller, so a [`caught`] around
/// the caller takes it as one of the caller's own.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    match tokio::task::spawn_blocking(work).await {
        Ok(done) => Ok(done),
        Err(ended) => Err(match ended.try_into_panic() {
            Ok(panic) => resume_unwind(panic),
            Err(ended) => unfinished(ended),
        }),
    }
}

/// Why a task did not finish, for a caller that shows it: a [`JoinError`] quotes the panic.
pub(crate) fn unfinished(ended: JoinError) -> String {
    if ended.is_panic() {
        Panicked.to_string()
    } else {
        "The server is stopping.".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_panic_off_the_async_threads_is_caught_around_the_caller() {
        let ended = caught(blocking(|| panic!("synthetic secret"))).await;
        assert_eq!(ended.map(|done: Result<(), _>| done), Err(Panicked));
        let ended = tokio::spawn(async { panic!("synthetic secret") }).await;
        assert_eq!(unfinished(ended.unwrap_err()), Panicked.to_string());
    }
}
