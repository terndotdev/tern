//! `claude --version` (`runClaudeCommand` and `spawnAndCollect` in upstream's provider probes):
//! whether the CLI runs, and its version.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};

/// Native CLI start on Windows can outlast the shared deadline (`CLAUDE_VERSION_CHECK_TIMEOUT_MS`).
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// What one stream may hold before the check counts as failed.
const MAX_OUTPUT: u64 = 8 * 1024 * 1024;

/// How `claude --version` went.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// It ran and exited with `code`; `version` is read only from a clean exit.
    Exited {
        code: i32,
        version: Option<String>,
    },
    /// The command was not found.
    Missing,
    /// It could not be run, or wrote too much.
    Failed,
    TimedOut,
}

/// `parseGenericCliVersion`: the first `x.y.z`, a leading `v` aside.
pub fn parse_version(output: &str) -> Option<String> {
    static PATTERN: OnceLock<regex::Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        #[expect(
            clippy::expect_used,
            reason = "the fixed expression uses ASCII word boundaries and three digit runs separated by escaped dots"
        )]
        let compiled =
            regex::Regex::new(r"(?-u:\b)v?(\d+\.\d+\.\d+)(?-u:\b)").expect("the version pattern");
        compiled
    });
    pattern
        .captures(output)
        .and_then(|captures| captures.get(1))
        .map(|version| version.as_str().to_owned())
}

/// Reads one stream whole, or `None` when it holds more than [`MAX_OUTPUT`].
async fn collect(stream: Option<impl AsyncRead + Unpin>) -> Option<String> {
    let mut bytes = Vec::new();
    if let Some(stream) = stream {
        stream
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
    }
    (bytes.len() as u64 <= MAX_OUTPUT).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// Runs `<binary> --version` in `cwd` with exactly `environment`, within `timeout`. A child that
/// outlives the deadline is killed.
pub async fn run(
    binary: &str,
    environment: &HashMap<String, String>,
    cwd: &str,
    timeout: Duration,
) -> Outcome {
    // An instance names a `claude` it found by its whole path there. One that names none would
    // pass here once `claude` is installed, and then not start in the SDK.
    if cfg!(windows) && !Path::new(binary).is_absolute() {
        return Outcome::Missing;
    }
    let mut command = tokio::process::Command::new(binary);
    command
        .arg("--version")
        .env_clear()
        .envs(environment)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Outcome::Missing,
        Err(error) => {
            tracing::warn!(%error, "Claude Agent CLI health check failed.");
            return Outcome::Failed;
        }
    };
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let collected = async {
        let (stdout, stderr, status) = tokio::join!(collect(stdout), collect(stderr), child.wait());
        Some((stdout?, stderr?, status.ok()?))
    };
    match tokio::time::timeout(timeout, collected).await {
        Err(_) => Outcome::TimedOut,
        Ok(None) => Outcome::Failed,
        Ok(Some((stdout, stderr, status))) => {
            let code = status.code().unwrap_or(-1);
            if command_not_found(code, &stderr) {
                return Outcome::Missing;
            }
            let version = (code == 0)
                .then(|| parse_version(&format!("{stdout}\n{stderr}")))
                .flatten();
            Outcome::Exited { code, version }
        }
    }
}

/// `isWindowsCommandNotFound`: cmd.exe answers a missing command with exit 9009.
#[cfg(windows)]
fn command_not_found(code: i32, stderr: &str) -> bool {
    code == 9009 || stderr.contains("is not recognized as an internal or external command")
}

#[cfg(not(windows))]
fn command_not_found(_code: i32, _stderr: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::parse_version;

    #[test]
    fn extracts_a_version_only_at_word_boundaries() {
        assert_eq!(
            parse_version("Claude Code v1.2.3\n").as_deref(),
            Some("1.2.3")
        );
        assert_eq!(parse_version("x1.2.3y and 1x2x3"), None);
    }
}
