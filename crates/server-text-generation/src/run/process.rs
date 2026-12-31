//! The one way text generation runs a CLI: with the environment and folder the launch names,
//! its input written while its output is read, and killed when it outlives its time or when
//! the caller stops waiting (a cancelled request drops the future).

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Map, Value};
use tern_server_paths::programs;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// A command to run.
pub(crate) struct Spec<'a> {
    pub program: &'a str,
    pub args: &'a [String],
    /// The whole environment, as Node's `env` option replaces the parent's.
    pub env: &'a Map<String, Value>,
    pub cwd: &'a Path,
    /// Written to standard input, which is then closed; `None` gives the command no input.
    pub stdin: Option<&'a [u8]>,
}

/// How a command ended.
#[derive(Debug)]
pub(crate) struct Finished {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

/// Why a command gave no result.
#[derive(Debug)]
pub(crate) enum Failure {
    /// It could not start.
    Spawn(io::Error),
    /// Its output could not be read.
    Io(io::Error),
    TimedOut,
}

/// Runs `spec` to its end, or kills it after `timeout`.
pub(crate) async fn run(spec: Spec<'_>, timeout: Duration) -> Result<Finished, Failure> {
    let env: HashMap<String, String> = spec
        .env
        .iter()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
        .collect();
    let mut command = Command::new(programs::executable(spec.program, &env));
    command
        .args(spec.args)
        .env_clear()
        .envs(env)
        .current_dir(spec.cwd)
        .stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = tern_server_process::spawn(&mut command).map_err(Failure::Spawn)?;
    let input = child.stdin.take();
    let write = async {
        if let (Some(mut pipe), Some(bytes)) = (input, spec.stdin) {
            // A command that exits without reading its input closes the pipe; its exit status
            // says what happened.
            let _ = pipe.write_all(bytes).await;
            let _ = pipe.shutdown().await;
        }
    };
    let finished = async {
        let ((), output) = tokio::join!(write, child.wait_with_output());
        output.map_err(Failure::Io)
    };
    let output = tokio::time::timeout(timeout, finished)
        .await
        .map_err(|_| Failure::TimedOut)??;
    Ok(Finished {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        code: output.status.code().unwrap_or(-1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// How long a program that ends gets: far more than a slow computer needs, and far less than
    /// the program that is stopped would take.
    const PATIENCE: Duration = Duration::from_secs(60);

    fn env() -> Map<String, Value> {
        let path = std::env::var("PATH").unwrap_or_default();
        json!({ "PATH": path, "ONLY": "this" })
            .as_object()
            .unwrap()
            .clone()
    }

    #[tokio::test]
    async fn a_command_reads_its_input_in_its_folder_with_only_the_given_environment() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("here"), "here\n").unwrap();
        // Cargo sets the second variable for this test, and a shell sets it in no environment.
        let args = [
            "-c".to_owned(),
            "cat - here; echo \"$ONLY:$CARGO_MANIFEST_DIR\" >&2; exit 3".to_owned(),
        ];
        let finished = run(
            Spec {
                program: "sh",
                args: &args,
                env: &env(),
                cwd: dir.path(),
                stdin: Some(b"hello\n"),
            },
            PATIENCE,
        )
        .await
        .unwrap();
        assert_eq!(finished.stdout, "hello\nhere\n");
        assert_eq!(finished.stderr, "this:\n");
        assert_eq!(finished.code, 3);
    }

    #[tokio::test]
    async fn a_command_past_its_time_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let args = ["-c".to_owned(), "sleep 600".to_owned()];
        let started = std::time::Instant::now();
        let result = run(
            Spec {
                program: "sh",
                args: &args,
                env: &env(),
                cwd: dir.path(),
                stdin: None,
            },
            Duration::from_millis(200),
        )
        .await;
        assert!(matches!(result, Err(Failure::TimedOut)));
        assert!(started.elapsed() < PATIENCE);
    }
}
