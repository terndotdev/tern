//! tern's app starts `tern-server` with a setting for macOS's allocator (#615), which the server
//! must not hand to the shells, agents and commands it runs.
#![cfg(target_os = "macos")]

use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Far longer than it takes, so a busy CI machine does not fail it.
const PATIENCE: Duration = Duration::from_secs(30);

/// The server, killed however the test ends.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn what_the_server_runs_does_not_inherit_the_allocator_setting() {
    let scratch = tempfile::tempdir().unwrap();
    let seen = scratch.path().join("seen");
    // Stands in for the user's login shell, which the server runs before it listens. It writes
    // the one variable the test is about, never the rest of the environment.
    let shell = scratch.path().join("shell");
    std::fs::write(
        &shell,
        "#!/bin/sh\necho \"${MallocSpaceEfficient-unset}\" > \"$SEEN\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_tern-server"))
            .args(["--listen", "127.0.0.1:0", "--no-dev-session", "--own"])
            .arg(scratch.path().join("base"))
            .arg("--exit-with-stdin")
            // Nothing of the developer's reaches the server, such as a token.
            .env_clear()
            .env("MallocSpaceEfficient", "1")
            .env("HOME", scratch.path())
            .env("PATH", "/usr/bin:/bin")
            .env("TERN_KEYCHAIN", "off")
            .env("SHELL", &shell)
            .env("SEEN", &seen)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let stdout = server.0.stdout.take().unwrap();
    let (sender, first_line) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stdout).read_line(&mut line);
        let _ = sender.send(line);
    });
    let line = first_line
        .recv_timeout(PATIENCE)
        .expect("tern-server listens in time");

    assert!(line.starts_with("tern-server listening on "), "{line}");
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), "unset\n");
}
