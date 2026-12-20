//! The operating system PTY behind a terminal session.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::{mpsc, oneshot, watch};

use crate::util::LockExt;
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

type WriteRequest = (Vec<u8>, oneshot::Sender<anyhow::Result<()>>);

/// Handle to a running PTY child process.
pub struct PtyHandle {
    pub pid: u32,
    master: Mutex<Box<dyn MasterPty + Send>>,
    write_tx: std::sync::mpsc::Sender<WriteRequest>,
    exited: watch::Receiver<bool>,
    closed: watch::Sender<bool>,
}

fn spawn_writer(
    pid: u32,
    mut writer: Box<dyn Write + Send>,
) -> std::sync::mpsc::Sender<WriteRequest> {
    let (write_tx, write_rx) = std::sync::mpsc::channel::<WriteRequest>();
    let _ = std::thread::Builder::new()
        .name(format!("pty-writer-{pid}"))
        .spawn(move || {
            while let Ok((bytes, reply)) = write_rx.recv() {
                let result = writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .map_err(anyhow::Error::from);
                let _ = reply.send(result);
            }
        });
    write_tx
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
        if !env
            .iter()
            .any(|(key, value)| key == "TERM" && !value.is_empty())
        {
            command.env("TERM", "xterm-256color");
        }
        for (key, value) in env {
            if key == "TERM" && value.is_empty() {
                continue;
            }
            command.env(key, value);
        }
        let child = pair.slave.spawn_command(command)?;
        drop(pair.slave);
        let pid = child
            .process_id()
            .ok_or_else(|| anyhow::anyhow!("spawned PTY child has no PID"))?;

        let (tx, rx) = mpsc::unbounded_channel();
        let (exit_tx, exit_rx) = watch::channel(false);
        let (closed_tx, _closed_rx) = watch::channel(false);
        let exit_status: ExitSlot = Arc::new(Mutex::new(None));
        let write_tx = spawn_writer(pid, writer);

        spawn_waiter_and_reader(child, reader, tx, exit_tx, exit_status);

        Ok((
            Arc::new(Self {
                pid,
                master: Mutex::new(pair.master),
                write_tx,
                exited: exit_rx,
                closed: closed_tx,
            }),
            rx,
        ))
    }

    pub fn resize(&self, grid: Grid) -> anyhow::Result<()> {
        self.master.lock_unpoisoned().resize(size(grid))
    }

    pub fn cancel_writes(&self) {
        self.closed.send_replace(true);
    }

    pub async fn write_bytes(&self, bytes: Vec<u8>) -> anyhow::Result<()> {
        let mut closed = self.closed.subscribe();
        if *closed.borrow() {
            anyhow::bail!("PTY is closed");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.write_tx
            .send((bytes, reply_tx))
            .map_err(|_| anyhow::anyhow!("PTY writer is closed"))?;
        tokio::select! {
            res = reply_rx => {
                res.map_err(|_| anyhow::anyhow!("PTY writer exited before completing write"))?
            }
            _ = closed.changed() => {
                anyhow::bail!("PTY is closed");
            }
        }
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
        *status_wait.lock_unpoisoned() = Some(status);
        let _ = exit_tx.send(true);
        // Give the reader thread a brief window to drain any remaining buffered output and emit
        // Exit after it; if a background child still holds the slave fd open, emit Exit anyway.
        std::thread::sleep(Duration::from_millis(75));
        if let Some(info) = status_wait.lock_unpoisoned().take() {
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
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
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
            if let Some(info) = exit_status.lock_unpoisoned().take() {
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
    let mut out = String::new();
    let mut offset = 0;
    for chunk in pending.utf8_chunks() {
        out.push_str(chunk.valid());
        offset += chunk.valid().len();
        let invalid = chunk.invalid();
        if invalid.is_empty() {
            break;
        }
        // A short invalid chunk can also precede a bad continuation byte. Only
        // hold it when it reaches the end and a later read could complete it.
        if offset + invalid.len() == pending.len()
            && std::str::from_utf8(invalid).is_err_and(|err| err.error_len().is_none())
        {
            break;
        }
        out.push('\u{fffd}');
        offset += invalid.len();
    }
    if offset > 0 {
        pending.drain(..offset);
    }
    out
}

// The tests run `/bin/sh` in the PTY; Windows gets ConPTY with #1219.
#[cfg(test)]
#[cfg(unix)]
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
    fn invalid_utf8_between_reads_does_not_swallow_following_output() {
        let bytes = b"ok\xe2\x82!\xff\xf0\x9f\x98\x80end";
        for split in 0..=bytes.len() {
            let mut pending = bytes[..split].to_vec();
            let mut text = drain_valid_utf8(&mut pending);
            pending.extend_from_slice(&bytes[split..]);
            text.push_str(&drain_valid_utf8(&mut pending));
            assert_eq!(text, "ok�!�😀end", "split at {split}");
            assert!(pending.is_empty());
        }
    }

    #[test]
    fn holds_incomplete_utf8_across_read_boundaries() {
        let mut buf = "😀".as_bytes()[..2].to_vec();
        assert_eq!(drain_valid_utf8(&mut buf), "");
        buf.extend_from_slice(&"😀".as_bytes()[2..]);
        assert_eq!(drain_valid_utf8(&mut buf), "😀");
        assert!(buf.is_empty());
    }

    #[tokio::test]
    async fn write_bytes_does_not_block_current_thread_runtime() {
        let cwd = std::env::current_dir().unwrap();
        let (pty, _rx) = PtyHandle::spawn(
            Path::new("/bin/sh"),
            &[
                "-c".into(),
                "stty -icanon -echo 2>/dev/null || true; sleep 10".into(),
            ],
            &cwd,
            &[("PATH".into(), "/usr/bin:/bin".into())],
            Grid { cols: 80, rows: 24 },
        )
        .unwrap();

        let pty_writer = pty.clone();
        let blocked_write = tokio::spawn(async move {
            let payload = vec![b'x'; 512 * 1024];
            let _ = pty_writer.write_bytes(payload).await;
        });

        // Verify the single-threaded runtime makes progress immediately while write_bytes is pending.
        let tick = tokio::time::timeout(Duration::from_millis(200), async {
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        })
        .await;
        assert!(
            tick.is_ok(),
            "Tokio runtime worker was blocked by PTY write"
        );

        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pty.pid as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
        blocked_write.abort();
    }

    #[tokio::test]
    async fn cancellation_is_remembered_before_a_writer_subscribes() {
        let cwd = std::env::current_dir().unwrap();
        let (pty, _rx) = PtyHandle::spawn(
            Path::new("/bin/sh"),
            &["-c".into(), "sleep 10".into()],
            &cwd,
            &[("PATH".into(), "/usr/bin:/bin".into())],
            Grid { cols: 80, rows: 24 },
        )
        .unwrap();
        pty.cancel_writes();
        assert!(pty.write_bytes(b"ignored".to_vec()).await.is_err());
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pty.pid as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
    }

    #[tokio::test]
    async fn shell_defaults_term_when_omitted() {
        let cwd = std::env::current_dir().unwrap();
        let (_pty, mut rx) = PtyHandle::spawn(
            Path::new("/bin/sh"),
            &["-c".into(), "printf '%s' \"$TERM\"".into()],
            &cwd,
            &[("PATH".into(), "/usr/bin:/bin".into())],
            Grid { cols: 80, rows: 24 },
        )
        .unwrap();
        let mut output = String::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                PtyEvent::Output(chunk) => output.push_str(&chunk),
                PtyEvent::Exit { .. } => break,
            }
        }
        assert_eq!(output, "xterm-256color");
    }

    #[test]
    fn drains_large_runs_of_invalid_utf8_iteratively() {
        let mut buf = vec![0xff; 16_384];
        let emoji = "😀".as_bytes();
        buf.extend_from_slice(b"hello ");
        buf.extend_from_slice(&emoji[..2]);
        let decoded = drain_valid_utf8(&mut buf);
        assert_eq!(decoded, format!("{}hello ", "\u{fffd}".repeat(16_384)));
        assert_eq!(buf, &emoji[..2]);
        buf.extend_from_slice(&emoji[2..]);
        assert_eq!(drain_valid_utf8(&mut buf), "😀");
        assert!(buf.is_empty());
    }
}
