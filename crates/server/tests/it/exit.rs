//! `tern-server --exit-with-stdin` goes when the app that started it goes,
//! however that app ends, and a SIGTERM stops it whatever signal mask the
//! app handed over.

use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nix::sys::signal::{SigSet, Signal};

/// Far longer than it takes, so a busy CI machine does not fail it.
const PATIENCE: Duration = Duration::from_secs(10);

/// The server on a new base folder, with no provider bridge and no development session.
fn server(base_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tern-server"));
    command
        .args(["--listen", "127.0.0.1:0", "--no-dev-session", "--own"])
        .arg(base_dir)
        .arg("--exit-with-stdin")
        .env_remove("TERN_NODE");
    command
}

/// Reads up to the line the server prints once it listens.
fn listening(stdout: ChildStdout) -> BufReader<ChildStdout> {
    let mut stdout = BufReader::new(stdout);
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert!(line.starts_with("tern-server listening on "), "{line}");
    stdout
}

/// How `child` ended, if it ends in time.
fn ends(child: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

#[test]
fn it_stops_when_the_app_dies_and_takes_standard_error_with_it() {
    let scratch = tempfile::tempdir().unwrap();
    let mut server = server(scratch.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _stdout = listening(server.stdout.take().unwrap());
    let mut stderr = BufReader::new(server.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("serving the base folder") {
        line.clear();
        assert!(stderr.read_line(&mut line).unwrap() > 0);
    }
    // As when the app is killed: both pipes close at once, so the line it
    // logs on the way out has nowhere to go.
    drop(stderr);
    drop(server.stdin.take());
    let status = ends(&mut server).expect("tern-server outlived the app");
    assert!(status.success(), "{status}");
}

#[test]
fn it_stops_when_the_app_exits_while_its_standard_input_stays_open() {
    let scratch = tempfile::tempdir().unwrap();
    let go = scratch.path().join("go");
    // The shell stands in for the app: it starts the server on a pipe this
    // test holds open, and exits once told to.
    let mut app = Command::new("/bin/sh")
        .arg("-c")
        .arg(
            r#"exec 3<&0
"$0" --listen 127.0.0.1:0 --no-dev-session --own "$1" --exit-with-stdin <&3 &
while [ ! -e "$2" ]; do sleep 0.05; done"#,
        )
        .arg(env!("CARGO_BIN_EXE_tern-server"))
        .arg(scratch.path())
        .arg(&go)
        .env_remove("TERN_NODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _held = app.stdin.take();
    let mut stdout = listening(app.stdout.take().unwrap());
    std::fs::write(&go, "").unwrap();
    app.wait().unwrap();
    // The server holds the last copy of the pipe; it closes when it exits.
    let (closed, closes) = mpsc::channel();
    std::thread::spawn(move || {
        let mut rest = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut rest);
        let _ = closed.send(());
    });
    assert!(
        closes.recv_timeout(PATIENCE).is_ok(),
        "tern-server outlived the app"
    );
}

#[test]
fn sigterm_stops_it_even_when_started_with_signals_blocked() {
    let scratch = tempfile::tempdir().unwrap();
    let base_dir = scratch.path().to_owned();
    // A GPUI background thread blocks SIGTERM, and a child it spawns
    // inherits that mask.
    let mut server = std::thread::spawn(move || {
        SigSet::from(Signal::SIGTERM).thread_block().unwrap();
        server(&base_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    })
    .join()
    .unwrap();
    let _stdout = listening(server.stdout.take().unwrap());
    let status = Command::new("/bin/kill")
        .args(["-TERM", &server.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    assert!(ends(&mut server).is_some(), "tern-server ignored SIGTERM");
}
