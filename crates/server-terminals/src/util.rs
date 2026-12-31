//! Small helpers the terminal modules share.

use std::process::{Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::process::Command;

/// Locks a mutex and keeps using its data after a holder panicked.
pub(crate) trait LockExt<T> {
    fn lock_unpoisoned(&self) -> MutexGuard<'_, T>;
}

impl<T> LockExt<T> for Mutex<T> {
    fn lock_unpoisoned(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The current time as the wire writes it, in UTC with milliseconds.
pub(crate) fn now_iso() -> String {
    jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// The last `max_bytes` of `text` or fewer, starting on a character boundary.
pub(crate) fn utf8_tail(text: &str, max_bytes: usize) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(max_bytes))..]
}

/// Why a bounded command gave no output.
pub(crate) enum CommandFailure {
    TimedOut,
    Io(std::io::Error),
}

/// Runs `command` to completion with no input, killing it if it still runs after `timeout`.
pub(crate) async fn output_within(
    command: &mut Command,
    timeout: Duration,
) -> Result<Output, CommandFailure> {
    command.stdin(Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(timeout, command.output()).await {
        Ok(result) => result.map_err(CommandFailure::Io),
        Err(_) => Err(CommandFailure::TimedOut),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_tail_never_splits_a_character() {
        assert_eq!(utf8_tail("abc", 5), "abc");
        assert_eq!(utf8_tail("abc", 2), "bc");
        assert_eq!(utf8_tail("a界", 2), "");
        assert_eq!(utf8_tail("a界", 3), "界");
    }
}
