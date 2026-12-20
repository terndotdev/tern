//! Signalling and killing terminal processes.

#[cfg(unix)]
pub use unix::{escalate_kill, signal_process};
#[cfg(windows)]
pub use windows::escalate_kill;

#[cfg(unix)]
mod unix {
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
}

// Windows has no hangup or termination signal a console program can catch,
// so the shell and what it started end at once with `taskkill /T /F`. ConPTY
// and Job Objects replace this with #1219.
#[cfg(windows)]
mod windows {
    /// How long `taskkill` may take before tern stops waiting for it.
    const TASKKILL_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    pub async fn escalate_kill(
        pid: u32,
        exited: tokio::sync::watch::Receiver<bool>,
        thread_id: &str,
        terminal_id: &str,
    ) {
        if *exited.borrow() {
            return;
        }
        // A `taskkill` that stalls is ended and reaped when its future is
        // dropped, so stopping a terminal never hangs on it.
        let run = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .status();
        match tokio::time::timeout(TASKKILL_WAIT, run).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                tracing::warn!(thread_id, terminal_id, pid, %error, "failed to run taskkill for terminal");
            }
            Err(_) => {
                tracing::warn!(
                    thread_id,
                    terminal_id,
                    pid,
                    "taskkill did not stop terminal in time"
                );
            }
        }
    }
}
