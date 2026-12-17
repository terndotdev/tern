//! Exercise the binary's token command against a private socket with fake credentials.
#![cfg(unix)]

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::Output;
use std::time::Duration;

use tern_server_codex::managed_token::{Broker, Error, Token};
use tokio::process::Command;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn request(endpoint: &Path, scratch: &Path, arguments: &[&OsStr]) -> TestResult<Output> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tern-server"));
    command
        .arg("__managed-chatgpt-token")
        .arg(endpoint)
        .args(arguments)
        .env_clear()
        .env("HOME", scratch)
        .env("CODEX_HOME", scratch)
        .env("TERN_KEYCHAIN", "off")
        .kill_on_drop(true);
    Ok(
        tokio::time::timeout(Duration::from_secs(10), command.output())
            .await
            .map_err(|_| "the managed token fixture command timed out")??,
    )
}

#[tokio::test]
async fn emits_only_the_token_when_the_broker_authorizes_the_request() -> TestResult {
    let scratch = tempfile::tempdir_in("/tmp")?;
    let profile_key = "1".repeat(64);
    let allowed_profile = profile_key.clone();
    let broker = Broker::start(scratch.path(), "environment".into(), move |request| {
        let allowed = request.instance_id() == "codex" && request.profile_key() == allowed_profile;
        async move {
            if allowed {
                Token::new("fixture-token".into())
            } else {
                Err(Error)
            }
        }
    })
    .await
    .unwrap();

    let output = request(
        broker.endpoint(),
        scratch.path(),
        &[
            OsStr::new("codex"),
            OsStr::new("environment"),
            OsStr::new(&profile_key),
        ],
    )
    .await?;
    assert!(output.status.success());
    assert_eq!(output.stdout, b"fixture-token");
    assert!(output.stderr.is_empty());

    let output = request(
        broker.endpoint(),
        scratch.path(),
        &[
            OsStr::new("other"),
            OsStr::new("environment"),
            OsStr::new(&profile_key),
        ],
    )
    .await?;
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.stderr,
        b"Could not access the managed ChatGPT connection. Reconnect in tern.\n"
    );
    broker.close().await;
    Ok(())
}

#[tokio::test]
async fn rejects_malformed_arguments_without_starting_the_server() -> TestResult {
    let scratch = tempfile::tempdir_in("/tmp")?;
    let endpoint = scratch.path().join("no-socket");
    let output = request(
        &endpoint,
        scratch.path(),
        &[OsStr::from_bytes(b"invalid-\xff")],
    )
    .await?;
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.stderr,
        b"Could not access the managed ChatGPT connection. Reconnect in tern.\n"
    );
    Ok(())
}
