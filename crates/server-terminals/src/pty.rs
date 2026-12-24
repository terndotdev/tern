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

mod conpty;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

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

/// The terminal's end that tern holds, `None` once it closed.
type Master = Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>;

/// Handle to a running PTY child process.
pub struct PtyHandle {
    pub pid: u32,
    master: Master,
    #[cfg(windows)]
    killer: windows::Killer,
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
        platform::prepare();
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
        #[cfg(windows)]
        let killer = windows::Killer::of(child.as_ref());
        let master: Master = Arc::new(Mutex::new(Some(pair.master)));

        spawn_waiter(
            child,
            master.clone(),
            tx.clone(),
            exit_tx,
            exit_status.clone(),
        );
        let output = Output {
            tx,
            start: cfg!(windows).then(|| (conpty::Start::default(), write_tx.clone())),
        };
        spawn_reader(reader, output, exit_status);

        Ok((
            Arc::new(Self {
                pid,
                master,
                #[cfg(windows)]
                killer,
                write_tx,
                exited: exit_rx,
                closed: closed_tx,
            }),
            rx,
        ))
    }

    /// Sizes the terminal. One that has just closed has nothing to size.
    pub fn resize(&self, grid: Grid) -> anyhow::Result<()> {
        match self.master.lock_unpoisoned().as_ref() {
            Some(master) => master.resize(size(grid)),
            None => Ok(()),
        }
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

fn spawn_waiter(
    mut child: Box<dyn Child + Send + Sync>,
    master: Master,
    tx: mpsc::UnboundedSender<PtyEvent>,
    exit_tx: watch::Sender<bool>,
    exit_status: ExitSlot,
) {
    std::thread::spawn(move || {
        let status = child.wait().map(map_exit_status).unwrap_or(ExitInfo {
            code: None,
            signal: None,
        });
        *exit_status.lock_unpoisoned() = Some(status);
        let _ = exit_tx.send(true);
        // Windows ends the output only once the console closes.
        platform::close(&master);
        // Give the reader thread a brief window to drain any remaining buffered output and emit
        // Exit after it; if a background child still holds the slave fd open, emit Exit anyway.
        std::thread::sleep(platform::DRAIN);
        if let Some(info) = exit_status.lock_unpoisoned().take() {
            let _ = tx.send(PtyEvent::Exit {
                exit_code: info.code,
                exit_signal: info.signal,
            });
        }
    });
}

/// Where the reader sends what it reads.
struct Output {
    tx: mpsc::UnboundedSender<PtyEvent>,
    /// ConPTY's start and where to answer it, until it is over.
    start: Option<(conpty::Start, std::sync::mpsc::Sender<WriteRequest>)>,
}

impl Output {
    /// Whether anyone still takes the output.
    fn send(&mut self, text: String) -> bool {
        let text = match self.start.as_mut() {
            Some((start, writer)) => {
                let (output, answer) = start.read(&text);
                if !answer.is_empty() {
                    let _ = writer.send((answer.into_bytes(), oneshot::channel().0));
                }
                if start.is_over() {
                    self.start = None;
                }
                output
            }
            None => text,
        };
        text.is_empty() || self.tx.send(PtyEvent::Output(text)).is_ok()
    }

    /// Sends what is held back, as no more output comes.
    fn end(&mut self) {
        if let Some((mut start, _)) = self.start.take() {
            let rest = start.end();
            if !rest.is_empty() {
                let _ = self.tx.send(PtyEvent::Output(rest));
            }
        }
    }
}

fn spawn_reader(mut reader: Box<dyn Read + Send>, mut output: Output, exit_status: ExitSlot) {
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
                        output.send(tail);
                    }
                    output.end();
                    break;
                }
                Ok(n) => {
                    pending_utf8.extend_from_slice(&buf[..n]);
                    let text = drain_valid_utf8(&mut pending_utf8);
                    // A console that closes waits on Windows until its last output is read.
                    if !output.send(text) && !cfg!(windows) {
                        return;
                    }
                }
            }
        }
        // Wait briefly for waiter if reader hit EOF slightly before wait() completed.
        for _ in 0..40 {
            if let Some(info) = exit_status.lock_unpoisoned().take() {
                let _ = output.tx.send(PtyEvent::Exit {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The Windows PowerShell that comes with Windows, as a shell of a terminal.
    #[cfg(windows)]
    #[tokio::test]
    async fn powershell_uses_the_requested_grid_and_environment() {
        let mut env = tern_server_paths::programs::process_environment();
        env.remove("TERM");
        env.insert("TERN_PTY_TEST".to_owned(), "scratch".to_owned());
        let shell = tern_server_paths::programs::find("powershell", &env).unwrap();
        let env: Vec<(OsString, OsString)> = env
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        let print = "\"$env:TERN_PTY_TEST $([Console]::WindowWidth)x$([Console]::WindowHeight) $env:TERM\"; exit 7";
        let (_pty, mut rx) = PtyHandle::spawn(
            &shell,
            &[
                "-NoLogo".into(),
                "-NoProfile".into(),
                "-Command".into(),
                print.into(),
            ],
            &std::env::current_dir().unwrap(),
            &env,
            Grid { cols: 80, rows: 24 },
        )
        .unwrap();
        let mut output = String::new();
        let exit_code = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                match rx.recv().await {
                    Some(PtyEvent::Output(chunk)) => output.push_str(&chunk),
                    Some(PtyEvent::Exit { exit_code, .. }) => return exit_code,
                    None => return None,
                }
            }
        })
        .await
        .unwrap();
        assert!(
            output.contains("scratch 80x24 xterm-256color"),
            "{output:?}"
        );
        assert!(!output.contains("\x1b[6n"), "{output:?}");
        assert_eq!(exit_code, Some(7));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn ctrl_c_interrupts_a_conpty_command() {
        const PROBE: &str = "TERN_TEST_CONPTY_CTRL_C_PROBE";
        if let Ok(mode) = std::env::var(PROBE) {
            if mode == "enable" {
                windows::enable_interrupts_in_probe().unwrap();
            } else {
                assert_eq!(mode, "inherit");
            }
            let result = ping_interrupt(Duration::from_secs(6)).await;
            println!("CI_CONPTY_RESULT={mode}: {result:?}");
            return;
        }

        let Err(failure) = ping_interrupt(Duration::from_secs(30)).await else {
            return;
        };
        // Report whether an explicit opt-in in another process changes the
        // result. Neither probe can make the original assertion pass.
        let inherited = interrupt_probe(PROBE, "inherit").await;
        let enabled = interrupt_probe(PROBE, "enable").await;
        panic!(
            "{failure}\nProbe with inherited setting: {inherited}\nProbe with Ctrl+C enabled: {enabled}"
        );
    }

    #[cfg(windows)]
    async fn interrupt_probe(variable: &str, mode: &str) -> String {
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "pty::tests::ctrl_c_interrupts_a_conpty_command",
                "--nocapture",
            ])
            .env(variable, mode)
            .kill_on_drop(true);
        match tokio::time::timeout(Duration::from_secs(15), command.output()).await {
            Ok(Ok(output)) => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if output.status.success()
                    && let Some(result) = stdout.lines().find_map(|line| {
                        line.split_once("CI_CONPTY_RESULT=")
                            .map(|(_, result)| result)
                    })
                {
                    return result.to_owned();
                }
                format!(
                    "probe exited with {}: {stdout}{}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr)
                )
            }
            Ok(Err(error)) => format!("could not start probe: {error}"),
            Err(_) => "probe timed out".to_owned(),
        }
    }

    #[cfg(windows)]
    async fn ping_interrupt(timeout: Duration) -> Result<(), String> {
        use anyhow::Context as _;

        let env = tern_server_paths::programs::process_environment();
        let ping = tern_server_paths::programs::find("ping", &env).unwrap();
        let env: Vec<_> = env
            .into_iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        let (pty, mut rx) = PtyHandle::spawn(
            &ping,
            &["-t".into(), "127.0.0.1".into()],
            &std::env::current_dir().unwrap(),
            &env,
            Grid { cols: 80, rows: 24 },
        )
        .unwrap();
        let mut output = String::new();
        let mut stage = "waiting for the first ping reply";
        let interrupted = tokio::time::timeout(timeout, async {
            loop {
                match rx.recv().await {
                    Some(PtyEvent::Output(chunk)) => output.push_str(&chunk),
                    event => anyhow::bail!("ping stopped before its first reply: {event:?}"),
                }
                // The address also appears in the header. Wait until ping is
                // actually receiving replies before sending the interrupt.
                if output.contains("TTL=") {
                    break;
                }
            }
            stage = "writing Ctrl+C to ConPTY";
            pty.write_bytes(vec![3]).await.context("write Ctrl+C")?;
            stage = "waiting for the Exit event after Ctrl+C";
            loop {
                match rx.recv().await {
                    Some(PtyEvent::Output(chunk)) => output.push_str(&chunk),
                    Some(PtyEvent::Exit { .. }) => return Ok(()),
                    None => anyhow::bail!("the event stream closed without an Exit event"),
                }
            }
        })
        .await;
        if !matches!(interrupted, Ok(Ok(()))) {
            let exited = *pty.exited_receiver().borrow();
            pty.end("fixture", "interrupt").await;
            return Err(format!(
                "{stage}: {interrupted:?}; child exited: {exited}; output: {output:?}"
            ));
        }
        Ok(())
    }

    #[cfg(unix)]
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

    #[cfg(unix)]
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

    #[cfg(unix)]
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

    #[cfg(unix)]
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
