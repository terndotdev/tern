//! Starting and ending what runs in a terminal on Unix.

use std::time::Duration;

use super::{Master, PtyHandle};
use crate::process::escalate_kill;

/// A terminal needs nothing readied for it.
pub(super) fn prepare() {}

/// How long the reader may still take for the output left when the shell has
/// ended. A program in the background may keep the terminal open past it.
pub(super) const DRAIN: Duration = Duration::from_millis(75);

/// The terminal closes with its last handle, which hangs up what is left.
pub(super) fn close(_master: &Master) {}

impl PtyHandle {
    /// Hangs up on the shell and asks it to end, then makes it. It does not
    /// keep the terminal open meanwhile.
    pub fn end(
        &self,
        thread_id: &str,
        terminal_id: &str,
    ) -> impl Future<Output = ()> + Send + use<> {
        let (pid, exited) = (self.pid, self.exited_receiver());
        let (thread_id, terminal_id) = (thread_id.to_owned(), terminal_id.to_owned());
        async move { escalate_kill(pid, exited, &thread_id, &terminal_id).await }
    }
}
