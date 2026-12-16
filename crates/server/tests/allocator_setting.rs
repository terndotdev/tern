//! tern's app starts `tern-server` with a setting for macOS's allocator (#615), which the server
//! must not hand to the shells, agents and commands it runs.
#![cfg(target_os = "macos")]

use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Stdio};

#[test]
fn what_the_server_runs_does_not_inherit_the_allocator_setting() {
    let scratch = tempfile::tempdir().unwrap();
    let seen = scratch.path().join("environment");
    // Stands in for the user's login shell, which the server runs before it listens.
    let shell = scratch.path().join("shell");
    std::fs::write(&shell, "#!/bin/sh\n/usr/bin/env > \"$SEEN\"\n").unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut server = Command::new(env!("CARGO_BIN_EXE_tern-server"))
        .args(["--listen", "127.0.0.1:0", "--no-dev-session", "--own"])
        .arg(scratch.path().join("base"))
        .arg("--exit-with-stdin")
        .env("MallocSpaceEfficient", "1")
        .env("HOME", scratch.path())
        .env("TERN_KEYCHAIN", "off")
        .env("SHELL", &shell)
        .env("SEEN", &seen)
        .env_remove("TERN_NODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let _ = server.kill();
    let _ = server.wait();

    assert!(line.starts_with("tern-server listening on "), "{line}");
    let environment = std::fs::read_to_string(&seen).unwrap();
    assert!(environment.contains("SEEN="), "{environment}");
    assert!(
        !environment.contains("MallocSpaceEfficient"),
        "{environment}"
    );
}
