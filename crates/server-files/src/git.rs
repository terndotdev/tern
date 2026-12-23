//! Runs `git` the way upstream's `VcsProcess` does: repository selectors the
//! server inherited are unset, messages are in English, the server's own
//! config is added, and output past a cap is cut off rather than failing.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// What upstream sets on every Git call it makes.
const SERVER_GIT_CONFIG: &[(&str, &str)] = &[
    ("safe.bareRepository", "explicit"),
    ("maintenance.auto", "false"),
    ("gc.auto", "0"),
    // Git for Windows stops at paths of 260 characters without it, which a
    // worktree's nested packages reach. No other Git reads it.
    #[cfg(windows)]
    ("core.longpaths", "true"),
];

const REPOSITORY_SELECTORS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// Make Git discover its repository from the command's directory.
pub fn clear_repository_selectors(command: &mut Command) {
    for name in REPOSITORY_SELECTORS {
        command.env_remove(name);
    }
}

pub struct Run<'a> {
    pub args: &'a [&'a str],
    pub cwd: &'a str,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Duration,
    pub max_output_bytes: usize,
    /// Without it, a non-zero exit is a failure.
    pub allow_non_zero_exit: bool,
    /// Variables a command sets on top of what every call sets.
    pub env: &'a [(&'a str, &'a str)],
}

#[derive(Debug)]
pub struct Output {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
}

/// `None` when Git could not run, timed out, was killed, or exited non-zero
/// without `allow_non_zero_exit`: every case upstream treats as a failure.
pub fn run(input: Run<'_>) -> Option<Output> {
    let mut command = Command::new("git");
    command
        .args(input.args)
        .current_dir(Path::new(input.cwd))
        .stdin(if input.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("LANGUAGE", "C");
    clear_repository_selectors(&mut command);
    command.envs(input.env.iter().copied());
    let mut count: usize = std::env::var("GIT_CONFIG_COUNT")
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(0);
    for (key, value) in SERVER_GIT_CONFIG {
        command
            .env(format!("GIT_CONFIG_KEY_{count}"), key)
            .env(format!("GIT_CONFIG_VALUE_{count}"), value);
        count += 1;
    }
    command.env("GIT_CONFIG_COUNT", count.to_string());
    let mut child = command.spawn().ok()?;

    if let (Some(stdin), Some(mut pipe)) = (input.stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            let _ = pipe.write_all(&stdin);
        });
    }
    let max = input.max_output_bytes;
    let stdout = child.stdout.take()?;
    let stderr = child.stderr.take()?;
    let (sender, receiver) = mpsc::channel();
    let stdout_sender = sender.clone();
    std::thread::spawn(move || {
        let _ = stdout_sender.send(("stdout", collect(stdout, max)));
    });
    std::thread::spawn(move || {
        let _ = sender.send(("stderr", collect(stderr, max)));
    });

    let deadline = std::time::Instant::now() + input.timeout;
    let mut out = None;
    let mut err = None;
    while out.is_none() || err.is_none() {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match receiver.recv_timeout(remaining) {
            Ok(("stdout", collected)) => out = Some(collected),
            Ok((_, collected)) => err = Some(collected),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    let status = wait_with_timeout(&mut child, remaining)?;
    let exit_code = status.code()?;
    if exit_code != 0 && !input.allow_non_zero_exit {
        return None;
    }
    let (stdout, stdout_truncated) = out?;
    let (stderr, _) = err?;
    Some(Output {
        exit_code,
        stdout,
        stderr,
        stdout_truncated,
    })
}

/// Reads a stream to its end, keeping the first `max` bytes, as upstream's
/// truncating collector does. Decoded lossily, as Node's `Buffer` decodes.
fn collect(mut stream: impl Read, max: usize) -> (String, bool) {
    let mut kept = Vec::new();
    let mut total = 0usize;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let room = max.saturating_sub(kept.len());
                kept.extend_from_slice(&buffer[..read.min(room)]);
                total += read;
            }
        }
    }
    (String::from_utf8_lossy(&kept).into_owned(), total > max)
}

fn wait_with_timeout(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().ok()? {
            return Some(status);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_past_the_cap_is_cut_off_and_flagged() {
        assert_eq!(collect(&b"abcdef"[..], 4), ("abcd".to_owned(), true));
        assert_eq!(collect(&b"abcd"[..], 4), ("abcd".to_owned(), false));
    }

    #[test]
    fn inherited_git_dir_does_not_override_the_command_directory() {
        let scratch = tempfile::tempdir().unwrap();
        let other = scratch.path().join("other");
        let requested = scratch.path().join("requested");
        let git = |cwd: &Path| {
            let mut command = Command::new("git");
            command
                .current_dir(cwd)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .env("HOME", scratch.path())
                .env("GIT_CONFIG_NOSYSTEM", "1");
            command
        };
        for (repo, name) in [(&other, "other"), (&requested, "requested")] {
            std::fs::create_dir(repo).unwrap();
            assert!(git(repo).args(["init", "-q"]).status().unwrap().success());
            assert!(
                git(repo)
                    .args(["remote", "add", name, "https://example.invalid/owner/repo"])
                    .status()
                    .unwrap()
                    .success()
            );
        }

        let mut command = git(&requested);
        command.arg("remote").env("GIT_DIR", other.join(".git"));
        let read = |command: &mut Command| {
            let output = command.output().unwrap();
            assert!(output.status.success(), "{:?}", output.stderr);
            output.stdout
        };
        assert_eq!(read(&mut command), b"other\n");
        clear_repository_selectors(&mut command);
        assert_eq!(read(&mut command), b"requested\n");
    }
}
