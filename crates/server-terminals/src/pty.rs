//! The operating system PTY behind a terminal session.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::{mpsc, watch};

use crate::viewers::Grid;

fn size(grid: Grid) -> PtySize {
    PtySize {
        cols: grid.cols,
        rows: grid.rows,
        pixel_width: 0,
        pixel_height: 0,
    }
}

#[derive(Clone, Debug)]
pub enum PtyEvent {
    Output(String),
    Exit {
        exit_code: Option<i64>,
        exit_signal: Option<i64>,
    },
}

/// Handle to a running PTY child process.
pub struct PtyHandle {
    pub pid: u32,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    exited: watch::Receiver<bool>,
}

impl PtyHandle {
    pub fn spawn(
        executable: &Path,
        args: &[OsString],
        cwd: &Path,
        env: &[(OsString, OsString)],
        grid: Grid,
    ) -> anyhow::Result<(Arc<Self>, mpsc::UnboundedReceiver<PtyEvent>)> {
        let pair = native_pty_system().openpty(size(grid))?;
        let reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let mut command = CommandBuilder::new(executable);
        command.args(args);
        command.cwd(cwd);
        command.env_clear();
        for (key, value) in env {
            command.env(key, value);
        }
        let child = pair.slave.spawn_command(command)?;
        drop(pair.slave);
        let pid = child
            .process_id()
            .ok_or_else(|| anyhow::anyhow!("spawned PTY child has no PID"))?;

        let (tx, rx) = mpsc::unbounded_channel();
        let (exit_tx, exit_rx) = watch::channel(false);
        let exit_status: ExitSlot = Arc::new(Mutex::new(None));

        spawn_waiter_and_reader(child, reader, tx, exit_tx, exit_status);

        Ok((
            Arc::new(Self {
                pid,
                master: Mutex::new(pair.master),
                writer: Mutex::new(writer),
                exited: exit_rx,
            }),
            rx,
        ))
    }

    pub fn resize(&self, grid: Grid) -> anyhow::Result<()> {
        self.master
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .resize(size(grid))
    }

    pub fn write_bytes(&self, bytes: &[u8]) -> anyhow::Result<()> {
        let mut writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        writer.write_all(bytes)?;
        writer.flush()?;
        Ok(())
    }

    pub fn exited_receiver(&self) -> watch::Receiver<bool> {
        self.exited.clone()
    }
}

#[derive(Clone, Copy, Debug)]
struct ExitInfo {
    code: Option<i64>,
    signal: Option<i64>,
}

type ExitSlot = Arc<Mutex<Option<ExitInfo>>>;

fn map_exit_status(status: portable_pty::ExitStatus) -> ExitInfo {
    if let Some(sig) = status.signal() {
        ExitInfo {
            code: Some(0),
            signal: signal_number(sig),
        }
    } else {
        ExitInfo {
            code: Some(i64::from(status.exit_code())),
            signal: Some(0),
        }
    }
}

fn signal_number(name: &str) -> Option<i64> {
    let lower = name.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("signal ")
        && let Ok(n) = rest.trim().parse::<i64>()
    {
        return Some(n);
    }
    if lower.contains("hangup") || lower == "sighup" {
        Some(1)
    } else if lower.contains("interrupt") || lower == "sigint" {
        Some(2)
    } else if lower.contains("quit") || lower == "sigquit" {
        Some(3)
    } else if lower.contains("killed") || lower == "sigkill" {
        Some(9)
    } else if lower.contains("terminated") || lower == "sigterm" {
        Some(15)
    } else {
        None
    }
}

fn spawn_waiter_and_reader(
    mut child: Box<dyn Child + Send + Sync>,
    mut reader: Box<dyn Read + Send>,
    tx: mpsc::UnboundedSender<PtyEvent>,
    exit_tx: watch::Sender<bool>,
    exit_status: ExitSlot,
) {
    let tx_wait = tx.clone();
    let status_wait = exit_status.clone();
    std::thread::spawn(move || {
        let status = child.wait().map(map_exit_status).unwrap_or(ExitInfo {
            code: None,
            signal: None,
        });
        *status_wait
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(status);
        let _ = exit_tx.send(true);
        // Give the reader thread a brief window to drain any remaining buffered output and emit
        // Exit after it; if a background child still holds the slave fd open, emit Exit anyway.
        std::thread::sleep(Duration::from_millis(75));
        if let Some(info) = status_wait
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = tx_wait.send(PtyEvent::Exit {
                exit_code: info.code,
                exit_signal: info.signal,
            });
        }
    });

    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        let mut pending_utf8 = Vec::new();
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => {
                    if !pending_utf8.is_empty() {
                        let tail = String::from_utf8_lossy(&pending_utf8).into_owned();
                        pending_utf8.clear();
                        let _ = tx.send(PtyEvent::Output(tail));
                    }
                    break;
                }
                Ok(n) => {
                    pending_utf8.extend_from_slice(&buf[..n]);
                    let text = drain_valid_utf8(&mut pending_utf8);
                    if !text.is_empty() && tx.send(PtyEvent::Output(text)).is_err() {
                        return;
                    }
                }
            }
        }
        // Wait briefly for waiter if reader hit EOF slightly before wait() completed.
        for _ in 0..40 {
            if let Some(info) = exit_status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                let _ = tx.send(PtyEvent::Exit {
                    exit_code: info.code,
                    exit_signal: info.signal,
                });
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
}

fn drain_valid_utf8(pending: &mut Vec<u8>) -> String {
    match std::str::from_utf8(pending) {
        Ok(s) => {
            let out = s.to_owned();
            pending.clear();
            out
        }
        Err(err) => {
            let valid_up_to = err.valid_up_to();
            let mut out = String::new();
            if valid_up_to > 0 {
                out.push_str(
                    std::str::from_utf8(&pending[..valid_up_to])
                        .expect("valid prefix checked by from_utf8"),
                );
            }
            match err.error_len() {
                None => {
                    // Incomplete multi-byte sequence at the end; hold until next read.
                    pending.drain(..valid_up_to);
                }
                Some(bad_len) => {
                    out.push('\u{fffd}');
                    pending.drain(..valid_up_to + bad_len);
                    out.push_str(&drain_valid_utf8(pending));
                }
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shell_uses_the_requested_grid_and_environment() {
        let cwd = std::env::current_dir().unwrap();
        let (_pty, mut rx) = PtyHandle::spawn(
            Path::new("/bin/sh"),
            &[
                "-c".into(),
                "printf '%s ' \"$TERN_PTY_TEST\"; stty size".into(),
            ],
            &cwd,
            &[
                ("TERN_PTY_TEST".into(), "scratch".into()),
                ("PATH".into(), "/usr/bin:/bin".into()),
            ],
            Grid { cols: 80, rows: 24 },
        )
        .unwrap();
        let mut output = String::new();
        let mut exit_code = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                PtyEvent::Output(chunk) => output.push_str(&chunk),
                PtyEvent::Exit {
                    exit_code: code, ..
                } => {
                    exit_code = code;
                    break;
                }
            }
        }
        assert_eq!(output, "scratch 24 80\r\n");
        assert_eq!(exit_code, Some(0));
    }

    #[test]
    fn holds_incomplete_utf8_across_read_boundaries() {
        let mut buf = "😀".as_bytes()[..2].to_vec();
        assert_eq!(drain_valid_utf8(&mut buf), "");
        buf.extend_from_slice(&"😀".as_bytes()[2..]);
        assert_eq!(drain_valid_utf8(&mut buf), "😀");
        assert!(buf.is_empty());
    }
}
