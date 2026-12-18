//! Runs `git` and `ssh` as upstream's `ProcessRunner` (`apps/server/src/processRunner.ts`)
//! does for the identity resolver, with the environment `tern-server-projection-model`'s
//! `identity::env` builds for git.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub use tern_server_projection_model::identity::env::git_env;

use super::Tools;

/// What a run that finished gives back.
#[derive(Debug)]
pub struct Ran {
    /// `None` when it timed out, which upstream reports as a result with
    /// `timedOut` set, no code and no output.
    pub code: Option<i32>,
    pub stdout: String,
}

#[derive(Clone, Copy)]
pub struct Limits {
    pub timeout: Duration,
    pub max_output_bytes: usize,
    /// `outputMode: "truncate"` keeps the first bytes; otherwise output past
    /// the limit fails the run.
    pub truncate: bool,
}

/// `ProcessRunner`'s defaults, which the git calls keep: 60 seconds, and
/// 8 MiB of output before the run fails.
pub const GIT: Limits = Limits {
    timeout: Duration::from_secs(60),
    max_output_bytes: 8 * 1024 * 1024,
    truncate: false,
};

/// `sshResolvedRemoteUrl`'s `ssh -G`: 5 seconds, output cut at 64,000 bytes.
pub const SSH: Limits = Limits {
    timeout: Duration::from_secs(5),
    max_output_bytes: 64_000,
    truncate: true,
};

/// `None` where upstream's run fails, which the resolver reads as
/// `Option.none()`: the program cannot start, its output passes a failing
/// limit, or a signal ends it (Effect's spawner fails a run with no exit code).
pub fn run(
    program: &Path,
    args: &[&OsStr],
    env: &[(OsString, OsString)],
    limits: Limits,
) -> Option<Ran> {
    let mut child = Command::new(program)
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let stop = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        stop(&mut child);
        return None;
    };
    let (sender, receiver) = mpsc::channel();
    let stdout_sender = sender.clone();
    let readers = std::thread::Builder::new()
        .spawn(move || {
            let _ = stdout_sender.send((true, collect(stdout, limits)));
        })
        .and_then(|_| {
            std::thread::Builder::new().spawn(move || {
                let _ = sender.send((false, collect(stderr, limits)));
            })
        });
    if let Err(error) = readers {
        stop(&mut child);
        tracing::warn!(%error, "Could not start an output reader. Retry the repository lookup.");
        return None;
    }

    let timed_out = Some(Ran {
        code: None,
        stdout: String::new(),
    });
    let deadline = Instant::now() + limits.timeout;
    let (mut out, mut err_done) = (None, false);
    while out.is_none() || !err_done {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(remaining) {
            Ok((_, None)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                stop(&mut child);
                return None;
            }
            Ok((true, Some(bytes))) => out = Some(bytes),
            Ok((false, Some(_))) => err_done = true,
            Err(_) => {
                stop(&mut child);
                return timed_out;
            }
        }
    }
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(_) => {
                stop(&mut child);
                return None;
            }
        }
        if Instant::now() >= deadline {
            stop(&mut child);
            return timed_out;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    let code = status.code()?;
    Some(Ran {
        code: Some(code),
        stdout: String::from_utf8_lossy(&out?).into_owned(),
    })
}

/// A stream to its end. `None` when it passes a failing limit; with
/// `truncate`, the first bytes, the rest drained as upstream drains it.
fn collect(mut stream: impl Read, limits: Limits) -> Option<Vec<u8>> {
    let mut kept = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => return Some(kept),
            Ok(read) => {
                let room = limits.max_output_bytes.saturating_sub(kept.len());
                if read > room && !limits.truncate {
                    return None;
                }
                kept.extend_from_slice(&buffer[..read.min(room)]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            // Effect fails a run whose stream cannot be read.
            Err(_) => return None,
        }
    }
}

/// The server's environment as upstream's `process.env` would hold it:
/// this process's, with `Tools::env` applied.
pub fn inherited(tools: &Tools) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    for (key, value) in &tools.env {
        env.retain(|(name, _)| name != key);
        if let Some(value) = value {
            env.push((key.clone(), value.clone()));
        }
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_past_a_failing_limit_fails_and_a_truncating_one_cuts() {
        let limits = |truncate| Limits {
            timeout: Duration::from_secs(1),
            max_output_bytes: 4,
            truncate,
        };
        assert_eq!(
            collect(&b"abcdef"[..], limits(true)),
            Some(b"abcd".to_vec())
        );
        assert_eq!(collect(&b"abcdef"[..], limits(false)), None);
        assert_eq!(collect(&b"abcd"[..], limits(false)), Some(b"abcd".to_vec()));
    }
}
