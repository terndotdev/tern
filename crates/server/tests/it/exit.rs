//! `tern-server --exit-with-stdin` goes when the app that started it goes,
//! however that app ends, and a SIGTERM stops it whatever signal mask the
//! app handed over.

use std::path::Path;
use std::process::{ExitStatus, Stdio};

#[cfg(unix)]
use nix::sys::signal::{SigSet, Signal, kill, killpg};
#[cfg(unix)]
use nix::unistd::Pid;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::{Child, ChildStdout, Command};

use crate::common::{self, PATIENCE, TestResult};

/// The server on a new base folder, with no provider bridge and no development session.
fn server(base_dir: &Path) -> TestResult<Command> {
    let mut command = common::server(base_dir, &[])?;
    command
        .args(["--listen", "127.0.0.1:0", "--no-dev-session", "--own"])
        .arg(base_dir)
        .arg("--exit-with-stdin");
    Ok(command)
}

/// Reads the line the server prints once it listens.
async fn listening(stdout: ChildStdout) -> TestResult<BufReader<ChildStdout>> {
    let mut stdout = BufReader::new(stdout);
    let mut line = String::new();
    tokio::time::timeout(PATIENCE, stdout.read_line(&mut line))
        .await
        .map_err(|_| "tern-server did not announce its listener in time")??;
    assert!(line.starts_with("tern-server listening on "), "{line}");
    Ok(stdout)
}

/// Waits for the expected exit, stopping and reaping the fixture on a timeout.
async fn ends(child: &mut Child, failure: &str) -> TestResult<ExitStatus> {
    if let Ok(status) = tokio::time::timeout(PATIENCE, child.wait()).await {
        return Ok(status?);
    }
    child.start_kill()?;
    tokio::time::timeout(PATIENCE, child.wait())
        .await
        .map_err(|_| "the fixture could not be reaped after SIGKILL")??;
    Err(failure.to_owned().into())
}

/// The shell and its server have their own process group. Clean up both if a check fails.
#[cfg(unix)]
struct AppGroup(Option<Pid>);

#[cfg(unix)]
impl Drop for AppGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = killpg(pid, Signal::SIGKILL);
        }
    }
}

#[tokio::test]
async fn it_stops_when_the_app_dies_and_takes_standard_error_with_it() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let mut server = server(scratch.path())?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let _stdout = listening(server.stdout.take().ok_or("missing server stdout")?).await?;
    let mut stderr = BufReader::new(server.stderr.take().ok_or("missing server stderr")?);
    tokio::time::timeout(PATIENCE, async {
        let mut line = String::new();
        while !line.contains("serving the base folder") {
            line.clear();
            if stderr.read_line(&mut line).await? == 0 {
                return Err(std::io::Error::other(
                    "server exited before serving its base folder",
                ));
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| "tern-server did not begin serving its base folder in time")??;
    // As when the app is killed: both pipes close at once, so the line it
    // logs on the way out has nowhere to go.
    drop(stderr);
    drop(server.stdin.take());
    let status = ends(&mut server, "tern-server outlived the app").await?;
    assert!(status.success(), "{status}");
    Ok(())
}

/// A `claude --version` went on after a server that was killed, with the pipes it had got from it,
/// so what waited for one of those never ended (#1830).
#[tokio::test]
async fn a_version_check_that_hangs_ends_with_a_server_that_is_killed() -> TestResult {
    let (_scratch, scratch) = common::scratch()?;
    let (bin, base) = (scratch.join("bin"), scratch.join("base"));
    std::fs::create_dir_all(&bin)?;
    // The CLI says that it runs by connecting, and the connection ends with it.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let script = format!(
        "#!/usr/bin/env python3\nimport socket\nsocket.create_connection((\"127.0.0.1\", {port})).recv(1)\n"
    );
    tern_server_stand_ins::write(&bin, "claude", &script)?;
    let mut server = common::server(&scratch, &[&bin])?
        .args(["--listen", "127.0.0.1:0", "--no-dev-session", "--own"])
        .arg(&base)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let (mut claude, _) = tokio::time::timeout(PATIENCE, listener.accept())
        .await
        .map_err(|_| "the server did not check claude in time")??;
    server.kill().await?;
    // Windows resets the connection of a program it ends.
    let _ended = tokio::time::timeout(PATIENCE, claude.read(&mut [0]))
        .await
        .map_err(|_| "claude --version outlived the server")?;
    Ok(())
}

// Not on macOS, Linux: `it_stops_when_the_app_exits_while_its_standard_input_stays_open` covers it.
#[cfg(windows)]
#[tokio::test]
async fn it_stops_when_the_app_is_ended_while_its_standard_input_stays_open() -> TestResult {
    let scratch = tempfile::tempdir()?;
    // The command prompt stands in for the app: it starts the server on a pipe
    // this test holds open.
    let mut app = Command::new("cmd.exe");
    common::in_clean_environment(&mut app, scratch.path(), &[])?;
    let mut app = app
        .args(["/D", "/C", env!("CARGO_BIN_EXE_tern-server")])
        .args(["--listen", "127.0.0.1:0", "--no-dev-session", "--own"])
        .arg(scratch.path())
        .arg("--exit-with-stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let _held = app.stdin.take().ok_or("missing fixture app stdin")?;
    let mut stdout = listening(app.stdout.take().ok_or("missing fixture app stdout")?).await?;
    app.start_kill()?;
    ends(&mut app, "the fixture app did not end").await?;
    // The server holds the last copy of the pipe; it closes when it exits.
    tokio::time::timeout(PATIENCE, stdout.read_to_end(&mut Vec::new()))
        .await
        .map_err(|_| "tern-server outlived the app")??;
    Ok(())
}

// Not on Windows: `it_stops_when_the_app_is_ended_while_its_standard_input_stays_open` covers it.
#[cfg(unix)]
#[tokio::test]
async fn it_stops_when_the_app_exits_while_its_standard_input_stays_open() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let go = scratch.path().join("go");
    // The shell stands in for the app: it starts the server on a pipe this
    // test holds open, and exits once told to.
    let mut app = Command::new("/bin/sh");
    common::in_clean_environment(&mut app, scratch.path(), &[])?;
    let mut app = app
        .arg("-c")
        .arg(
            r#"exec 3<&0
"$0" --listen 127.0.0.1:0 --no-dev-session --own "$1" --exit-with-stdin <&3 &
while [ ! -e "$2" ]; do sleep 0.05; done"#,
        )
        .arg(env!("CARGO_BIN_EXE_tern-server"))
        .arg(scratch.path())
        .arg(&go)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?;
    let pid = app.id().ok_or("missing fixture app pid")?;
    let mut group = AppGroup(Some(Pid::from_raw(i32::try_from(pid)?)));
    let _held = app.stdin.take().ok_or("missing fixture app stdin")?;
    let mut stdout = listening(app.stdout.take().ok_or("missing fixture app stdout")?).await?;
    std::fs::write(&go, "")?;
    ends(&mut app, "the fixture app did not exit").await?;
    // The server holds the last copy of the pipe; it closes when it exits.
    tokio::time::timeout(PATIENCE, stdout.read_to_end(&mut Vec::new()))
        .await
        .map_err(|_| "tern-server outlived the app")??;
    group.0 = None;
    Ok(())
}

// Not on Windows: it has no signals.
#[cfg(unix)]
#[tokio::test]
async fn sigterm_stops_it_even_when_started_with_signals_blocked() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let mut command = server(scratch.path())?;
    let runtime = tokio::runtime::Handle::current();
    let (spawned, server_handle) = tokio::sync::oneshot::channel();
    // A GPUI background thread blocks SIGTERM, and a child it spawns
    // inherits that mask.
    std::thread::spawn(move || {
        let _entered = runtime.enter();
        let result = SigSet::from(Signal::SIGTERM)
            .thread_block()
            .map_err(std::io::Error::other)
            .and_then(|()| {
                command
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
            });
        let _ = spawned.send(result);
    });
    let mut server = tokio::time::timeout(PATIENCE, server_handle)
        .await
        .map_err(|_| "the fixture server did not spawn in time")???;
    let _stdout = listening(server.stdout.take().ok_or("missing server stdout")?).await?;
    let pid = server
        .id()
        .ok_or("the fixture server exited before SIGTERM")?;
    kill(Pid::from_raw(i32::try_from(pid)?), Signal::SIGTERM)?;
    ends(&mut server, "tern-server ignored SIGTERM").await?;
    Ok(())
}
