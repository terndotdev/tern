//! Runs `git` and `ssh` as upstream's `ProcessRunner` (`apps/server/src/processRunner.ts`)
//! does for the identity resolver, and builds the environment it gives them.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use regex::Regex;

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

/// Repository selectors `unsetInheritedRepositoryEnv` (`apps/server/src/vcs/VcsProcess.ts`) unsets.
const REPOSITORY_SELECTORS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// The resolver's `gitEnv`: the inherited environment without repository
/// selectors, plus `safe.bareRepository=explicit` through `gitConfigEnv`.
/// Unlike `VcsProcess`, it sets no `LANGUAGE` and none of the server's other
/// config.
pub fn git_env(inherited: &[(OsString, OsString)]) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = inherited
        .iter()
        .filter(|(name, _)| !REPOSITORY_SELECTORS.iter().any(|selector| name == selector))
        .cloned()
        .collect();
    for (key, value) in git_config_env(inherited, "safe.bareRepository", "explicit") {
        env.retain(|(name, _)| name.as_os_str() != OsStr::new(&key));
        env.push((key.into(), value.into()));
    }
    env
}

/// `gitConfigEnv` (`apps/server/src/vcs/VcsProcess.ts`) on macOS: appends a
/// setting after the inherited `GIT_CONFIG_COUNT` ones, and adds nothing
/// when the inherited count is one git would refuse.
fn git_config_env(
    inherited: &[(OsString, OsString)],
    key: &str,
    value: &str,
) -> Vec<(String, String)> {
    let count = inherited
        .iter()
        .rev()
        .find(|(name, _)| name == "GIT_CONFIG_COUNT")
        .map(|(_, count)| count.to_string_lossy().into_owned());
    let count = match count.as_deref() {
        None | Some("") => 0,
        Some(text) => {
            static COUNT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
                #[expect(
                    clippy::expect_used,
                    reason = "The Git count pattern is a fixed ASCII literal"
                )]
                Regex::new(r"^[ \t\r\n\x0B\x0C]*(?:\+?[0-9]+|-0+)").expect("valid pattern")
            });
            if COUNT.find(text).map(|found| found.as_str()) != Some(text) {
                return Vec::new();
            }
            // `Number.parseInt`: "-0" counts as 0. A count past u64 would
            // lose precision in JavaScript; git refuses such a count anyway.
            let digits = text.trim_start_matches([' ', '\t', '\r', '\n', '\u{b}', '\u{c}']);
            if digits.starts_with('-') {
                0
            } else {
                match digits.trim_start_matches('+').parse::<u64>() {
                    Ok(count) => count,
                    Err(_) => return Vec::new(),
                }
            }
        }
    };
    let Some(next) = count.checked_add(1) else {
        return Vec::new();
    };
    vec![
        ("GIT_CONFIG_COUNT".to_owned(), next.to_string()),
        (format!("GIT_CONFIG_KEY_{count}"), key.to_owned()),
        (format!("GIT_CONFIG_VALUE_{count}"), value.to_owned()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }

    fn get<'a>(env: &'a [(OsString, OsString)], key: &str) -> Option<&'a str> {
        env.iter()
            .find(|(name, _)| name == key)
            .and_then(|(_, value)| value.to_str())
    }

    #[test]
    fn git_runs_without_inherited_selectors_and_with_explicit_bare_repositories() {
        let out = git_env(&env(&[
            ("GIT_DIR", "/hook"),
            ("HOME", "/h"),
            ("LANGUAGE", "ko"),
        ]));
        assert_eq!(get(&out, "GIT_DIR"), None);
        assert_eq!(get(&out, "HOME"), Some("/h"));
        assert_eq!(get(&out, "LANGUAGE"), Some("ko"));
        assert_eq!(get(&out, "GIT_CONFIG_COUNT"), Some("1"));
        assert_eq!(get(&out, "GIT_CONFIG_KEY_0"), Some("safe.bareRepository"));
        assert_eq!(get(&out, "GIT_CONFIG_VALUE_0"), Some("explicit"));
    }

    #[test]
    fn the_setting_goes_after_inherited_ones() {
        let out = git_env(&env(&[("GIT_CONFIG_COUNT", " +2")]));
        assert_eq!(get(&out, "GIT_CONFIG_COUNT"), Some("3"));
        assert_eq!(get(&out, "GIT_CONFIG_KEY_2"), Some("safe.bareRepository"));
        let out = git_env(&env(&[("GIT_CONFIG_COUNT", "-00")]));
        assert_eq!(get(&out, "GIT_CONFIG_COUNT"), Some("1"));
        assert_eq!(get(&out, "GIT_CONFIG_KEY_0"), Some("safe.bareRepository"));
        // A count git refuses is left for git to report.
        let out = git_env(&env(&[("GIT_CONFIG_COUNT", "2x")]));
        assert_eq!(get(&out, "GIT_CONFIG_COUNT"), Some("2x"));
        assert_eq!(get(&out, "GIT_CONFIG_KEY_2"), None);
    }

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
