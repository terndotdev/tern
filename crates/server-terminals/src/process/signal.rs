//! Signalling and killing terminal processes on Unix.

use std::time::Duration;

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

const DEFAULT_PROCESS_KILL_GRACE: Duration = Duration::from_millis(1_000);

pub fn signal_process(pid: u32, signal: Signal) -> Result<(), nix::errno::Errno> {
    let Ok(raw) = i32::try_from(pid) else {
        return Err(nix::errno::Errno::ESRCH);
    };
    kill(Pid::from_raw(raw), signal)
}

/// Sends SIGHUP + SIGTERM, waits up to `DEFAULT_PROCESS_KILL_GRACE` for `exited`, then SIGKILL.
pub async fn escalate_kill(
    pid: u32,
    mut exited: tokio::sync::watch::Receiver<bool>,
    thread_id: &str,
    terminal_id: &str,
) {
    let _ = signal_process(pid, Signal::SIGHUP);
    if let Err(error) = signal_process(pid, Signal::SIGTERM) {
        if error != nix::errno::Errno::ESRCH {
            tracing::warn!(thread_id, terminal_id, pid, %error, "failed to send SIGTERM to terminal");
        }
        return;
    }
    if *exited.borrow() {
        return;
    }
    let waited = tokio::time::timeout(DEFAULT_PROCESS_KILL_GRACE, async {
        while !*exited.borrow_and_update() {
            if exited.changed().await.is_err() {
                break;
            }
        }
    })
    .await;
    if waited.is_ok() {
        return;
    }
    if let Err(error) = signal_process(pid, Signal::SIGKILL)
        && error != nix::errno::Errno::ESRCH
    {
        tracing::warn!(thread_id, terminal_id, pid, %error, "failed to send SIGKILL to terminal");
    }
}
