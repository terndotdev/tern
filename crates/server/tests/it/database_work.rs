//! `tern-server` counts what its database does for the benchmarks that ask it to
//! (`scripts/benchmark-server.mjs`), and says it in numbers alone.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::common::TestResult;

/// Far longer than it takes, so a busy CI machine does not fail it.
const PATIENCE: Duration = Duration::from_secs(30);

/// All that a server prints to standard output that is asked twice what its database did, and
/// then stopped as its app stops it. `counting` is what the variable that turns it on says.
async fn told(counting: Option<&str>) -> TestResult<Vec<String>> {
    let scratch = tempfile::tempdir()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_tern-server"));
    command
        .args(["--listen", "127.0.0.1:0", "--no-dev-session", "--own"])
        .arg(scratch.path().join("base"))
        .arg("--exit-with-stdin")
        .env("HOME", scratch.path())
        .env("USERPROFILE", scratch.path())
        .env("TERN_KEYCHAIN", "off")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("TERN_NODE")
        .env_remove("TERN_DATABASE_WORK")
        .envs(counting.map(|value| ("TERN_DATABASE_WORK", value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if cfg!(unix) {
        // It takes its PATH from a login shell, and looks there for the agents.
        command.env("PATH", "/usr/bin:/bin").env("SHELL", "/bin/sh");
    }
    let mut server = command.spawn()?;
    let mut stdin = server.stdin.take().ok_or("the server has no input")?;
    stdin.write_all(b"\n\n").await?;
    drop(stdin);
    let ended = tokio::time::timeout(PATIENCE, server.wait_with_output())
        .await
        .map_err(|_| "tern-server did not stop in time")??;
    assert!(ended.status.success(), "{}", ended.status);
    let printed = String::from_utf8(ended.stdout)?;
    Ok(printed.lines().map(str::to_owned).collect())
}

#[tokio::test]
async fn it_says_what_its_database_did_in_three_numbers_when_a_benchmark_asks() -> TestResult {
    let lines = told(Some("1")).await?;
    // Once before it listens, so a benchmark knows that it counts, and once for each line.
    let [first, listening, asked @ ..] = lines.as_slice() else {
        return Err(format!("it printed {lines:?}").into());
    };
    assert!(
        listening.starts_with("tern-server listening on "),
        "{listening}"
    );
    assert_eq!(asked.len(), 2);
    for line in std::iter::once(first).chain(asked) {
        let numbers = line
            .strip_prefix("tern-server database work ")
            .ok_or_else(|| format!("it printed {line:?}"))?
            .split(' ')
            .map(str::parse)
            .collect::<Result<Vec<u64>, _>>()?;
        // Its start waits for the tables of a new folder.
        assert!(
            matches!(numbers.as_slice(), [(1..), (1..), _]),
            "it printed {line:?}"
        );
    }
    // A client waits for all of the start until then, so none of it is the server's own.
    assert!(first.ends_with(" 0"), "it printed {first:?}");
    Ok(())
}

#[tokio::test]
async fn it_says_nothing_of_its_database_when_no_benchmark_asks() -> TestResult {
    for counting in [None, Some("0")] {
        let lines = told(counting).await?;
        let [listening] = lines.as_slice() else {
            return Err(format!("it printed {lines:?}").into());
        };
        assert!(
            listening.starts_with("tern-server listening on "),
            "{listening}"
        );
    }
    Ok(())
}
