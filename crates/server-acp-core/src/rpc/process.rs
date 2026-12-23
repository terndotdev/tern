//! The agent's process: started with piped stdio, its stderr kept as a short tail for the error
//! its exit becomes, and stopped with SIGTERM, then SIGKILL after a second, as Effect's child
//! process finalizer stops it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tern_server_paths::programs;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, watch};

use super::error::AcpError;
use crate::stderr::append_acp_stderr_tail;

/// How long a process gets to stop after SIGTERM.
const FORCE_KILL_AFTER: Duration = Duration::from_secs(1);

/// What to run (`AcpSpawnInput`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spawn {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// The complete environment, when given; the server's own otherwise.
    pub env: Option<HashMap<String, String>>,
}

/// `onStderr`: sees each piece of the agent's stderr after the tail keeps it. An error stops
/// the agent (see [`AgentProcess::stderr_failures`]); later pieces are still read.
pub type StderrHandler = Box<dyn FnMut(&str) -> Result<(), AcpError> + Send>;

/// A running agent.
pub struct AgentProcess {
    pid: Option<u32>,
    stderr_tail: Arc<Mutex<String>>,
    stderr_drained: watch::Receiver<bool>,
    exit: watch::Receiver<Option<ExitStatus>>,
    stderr_failures: Mutex<Option<mpsc::UnboundedReceiver<AcpError>>>,
}

/// How the process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitStatus {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl AgentProcess {
    /// Starts the agent; the stdio the connection runs on comes back with it.
    pub fn spawn(spawn: &Spawn) -> Result<(Self, ChildStdin, ChildStdout), AcpError> {
        Self::spawn_with(spawn, None)
    }

    /// [`AgentProcess::spawn`], with `on_stderr` on what the agent writes to stderr.
    pub fn spawn_with(
        spawn: &Spawn,
        mut on_stderr: Option<StderrHandler>,
    ) -> Result<(Self, ChildStdin, ChildStdout), AcpError> {
        let program = match &spawn.env {
            Some(env) => programs::executable(&spawn.command, env),
            None => programs::executable(&spawn.command, &programs::process_environment()),
        };
        let mut command = Command::new(program);
        command
            .args(&spawn.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = &spawn.cwd {
            command.current_dir(cwd);
        }
        if let Some(env) = &spawn.env {
            command.env_clear().envs(env);
        }
        let mut child = command.spawn().map_err(|error| AcpError::Spawn {
            command: Some(spawn.command.clone()),
            cause: error.to_string(),
        })?;
        let pid = child.id();
        let (Some(stdin), Some(stdout), Some(mut stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(AcpError::Spawn {
                command: Some(spawn.command.clone()),
                cause: "the agent started without all three standard I/O pipes".to_owned(),
            });
        };
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let (drained_tx, stderr_drained) = watch::channel(false);
        let tail = stderr_tail.clone();
        let (failures, stderr_failures) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut buffer = vec![0u8; 8192];
            loop {
                match stderr.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        let chunk = String::from_utf8_lossy(&buffer[..read]).into_owned();
                        {
                            let mut tail = tail
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            *tail = append_acp_stderr_tail(&tail, &chunk);
                        }
                        // Reads of 8 KiB keep each piece under upstream's 32,768-character cut
                        // (`maxStderrChunkLength`), so the handler sees it whole.
                        if let Some(handler) = on_stderr.as_mut()
                            && let Err(error) = handler(&chunk)
                        {
                            let _ = failures.send(error);
                        }
                    }
                }
            }
            drained_tx.send_replace(true);
        });
        let (exit_tx, exit) = watch::channel(None);
        tokio::spawn(watch_exit(child, exit_tx));
        Ok((
            Self {
                pid,
                stderr_tail,
                stderr_drained,
                exit,
                stderr_failures: Mutex::new(Some(stderr_failures)),
            },
            stdin,
            stdout,
        ))
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid.filter(|_| self.exit.borrow().is_none())
    }

    /// The end of what the agent wrote to stderr.
    pub fn stderr_tail(&self) -> String {
        self.stderr_tail
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The errors the stderr handler raised, once.
    pub fn stderr_failures(&self) -> Option<mpsc::UnboundedReceiver<AcpError>> {
        self.stderr_failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// Waits a little for stderr to drain, as `enrichProcessExitWithStderr` does.
    pub async fn settle_stderr(&self) {
        let mut drained = self.stderr_drained.clone();
        let _ = tokio::time::timeout(
            Duration::from_millis(250),
            drained.wait_for(|drained| *drained),
        )
        .await;
    }

    /// The exit status, waiting for it at most `within`.
    pub async fn exit_status(&self, within: Duration) -> Option<ExitStatus> {
        let mut exit = self.exit.clone();
        tokio::time::timeout(within, exit.wait_for(Option::is_some))
            .await
            .ok()
            .and_then(|status| *status.ok()?)
    }

    /// Stops the process: asks it to end, then ends it if it still runs
    /// after a second.
    pub async fn kill(&self) {
        if self.exit.borrow().is_some() {
            return;
        }
        let Some(pid) = self.pid else { return };
        platform::ask_to_end(pid).await;
        if self.exit_status(FORCE_KILL_AFTER).await.is_none() {
            platform::end(pid).await;
        }
    }
}

#[cfg(unix)]
mod platform {
    use nix::sys::signal::Signal;

    /// SIGTERM.
    pub(super) async fn ask_to_end(pid: u32) {
        signal(pid, Signal::SIGTERM);
    }

    /// SIGKILL.
    pub(super) async fn end(pid: u32) {
        signal(pid, Signal::SIGKILL);
    }

    fn signal(pid: u32, signal: Signal) {
        let Ok(pid) = i32::try_from(pid) else { return };
        let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), signal);
    }

    /// A signal's name as Node reports it (`SIGTERM`).
    pub(super) fn signal_name(signal: i32) -> String {
        Signal::try_from(signal)
            .map(|signal| signal.as_str().to_owned())
            .unwrap_or_else(|_| signal.to_string())
    }
}

// Windows has no signals a console program can catch, so both steps end the
// process and what it started with `taskkill /T /F`. Job Objects replace this
// with #1219.
#[cfg(windows)]
mod platform {
    pub(super) async fn ask_to_end(pid: u32) {
        end(pid).await;
    }

    /// How long `taskkill` may take before tern stops waiting for it.
    const TASKKILL_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    /// Runs `taskkill`, waiting at most `TASKKILL_WAIT`: one that stalls is
    /// ended and reaped when its future is dropped, so closing an agent never
    /// hangs on it.
    pub(super) async fn end(pid: u32) {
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
                tracing::warn!(pid, %error, "could not run taskkill to stop an agent process");
            }
            Err(_) => {
                tracing::warn!(pid, "taskkill did not stop an agent process in time");
            }
        }
    }

    /// Windows reports no signals, so a number is all there is to show.
    pub(super) fn signal_name(signal: i32) -> String {
        signal.to_string()
    }
}

async fn watch_exit(mut child: Child, exit: watch::Sender<Option<ExitStatus>>) {
    let status = child.wait().await.ok();
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        status.and_then(|status| status.signal())
    };
    #[cfg(not(unix))]
    let signal = None;
    exit.send_replace(Some(ExitStatus {
        code: status.and_then(|status| status.code()),
        signal,
    }));
}

/// A signal's name as Node reports it (`SIGTERM`).
pub fn signal_name(signal: i32) -> String {
    platform::signal_name(signal)
}
