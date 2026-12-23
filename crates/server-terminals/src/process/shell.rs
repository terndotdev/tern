//! Choosing and finding the shell a terminal starts.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

use crate::util::output_within;

mod windows;

#[expect(
    clippy::expect_used,
    reason = "the fixed flag separator is a whitespace repetition followed by a literal hyphen"
)]
static FLAG_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+-").expect("valid flag split re regex"));

const SHELL_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellCandidate {
    pub shell: String,
    pub args: Vec<String>,
}

pub fn normalize_shell_command(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(quote) = trimmed.chars().next().filter(|c| *c == '\'' || *c == '"')
        && let Some(end) = trimmed[1..].find(quote)
    {
        let after = &trimmed[1 + end + 1..];
        if after.is_empty() || after.starts_with(char::is_whitespace) {
            let inner = &trimmed[1..1 + end];
            return (!inner.is_empty()).then(|| inner.to_owned());
        }
    }
    if trimmed.starts_with('/') && trimmed.contains(char::is_whitespace) {
        let mut splits: Vec<usize> = trimmed
            .match_indices(char::is_whitespace)
            .map(|(i, _)| i)
            .collect();
        splits.push(trimmed.len());
        splits.reverse();
        for end in splits {
            let candidate = &trimmed[..end];
            if std::fs::metadata(candidate)
                .map(|m| m.is_file())
                .unwrap_or(false)
            {
                return Some(candidate.to_owned());
            }
        }
    }
    let head = match FLAG_SPLIT_RE.find(trimmed) {
        Some(m) => &trimmed[..m.start()],
        None => trimmed,
    };
    let unquoted = head.trim_matches(|c| c == '\'' || c == '"');
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

fn shell_candidate_from_command(command: Option<String>) -> Option<ShellCandidate> {
    let command = command?;
    if command.is_empty() {
        return None;
    }
    let name = command
        .rsplit('/')
        .next()
        .unwrap_or(&command)
        .to_ascii_lowercase();
    let args = shell_args(&name, cfg!(target_os = "macos"));
    Some(ShellCandidate {
        shell: command,
        args,
    })
}

/// The arguments a shell named `name` starts with. On macOS, zsh and bash start as login shells,
/// as Terminal.app and iTerm2 start them, so `~/.zprofile` or `~/.bash_profile` (where Homebrew's
/// `shellenv` usually lives) runs even when tern was opened from Finder or the Dock and inherited
/// only launchd's `PATH`.
pub(super) fn shell_args(name: &str, macos: bool) -> Vec<String> {
    let login = macos.then(|| "-l".to_owned());
    match name {
        "zsh" => login
            .into_iter()
            .chain(["-o".to_owned(), "nopromptsp".to_owned()])
            .collect(),
        "bash" => login.into_iter().collect(),
        _ => Vec::new(),
    }
}

/// The shells to try in turn for a terminal in `base_env`, `terminal_shell` first. With
/// `moved_home`, that names another home than the account's.
pub fn resolve_shell_candidates(
    terminal_shell: Option<&str>,
    base_env: &BTreeMap<String, String>,
    moved_home: bool,
) -> Vec<ShellCandidate> {
    let configured = terminal_shell
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut candidates = if cfg!(windows) {
        windows::candidates(configured, base_env, moved_home)
    } else {
        posix_candidates(configured, base_env)
    };
    let mut seen = HashSet::new();
    candidates.retain(|candidate| seen.insert(candidate.format()));
    candidates
}

fn posix_candidates(
    configured: Option<String>,
    base_env: &BTreeMap<String, String>,
) -> Vec<ShellCandidate> {
    let default_shell = base_env
        .get("SHELL")
        .cloned()
        .unwrap_or_else(|| "bash".to_owned());
    [
        shell_candidate_from_command(configured),
        shell_candidate_from_command(normalize_shell_command(Some(&default_shell))),
        shell_candidate_from_command(normalize_shell_command(
            base_env.get("SHELL").map(String::as_str),
        )),
        shell_candidate_from_command(Some("/bin/zsh".to_owned())),
        shell_candidate_from_command(Some("/bin/bash".to_owned())),
        shell_candidate_from_command(Some("/bin/sh".to_owned())),
        shell_candidate_from_command(Some("zsh".to_owned())),
        shell_candidate_from_command(Some("bash".to_owned())),
        shell_candidate_from_command(Some("sh".to_owned())),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The program of `candidate`, whose name is looked up on `path_env`.
pub async fn find_shell(
    candidate: &ShellCandidate,
    cwd: &Path,
    path_env: Option<&str>,
) -> Option<PathBuf> {
    if cfg!(windows) {
        windows::probe(&candidate.shell, cwd, path_env).await
    } else {
        probe_shell_executable(candidate, cwd, path_env).await
    }
}

/// Probes candidate paths on disk using `/bin/sh` with a short timeout so a stalled mount does
/// not hang the server's runtime.
async fn probe_shell_executable(
    candidate: &ShellCandidate,
    cwd: &Path,
    path_env: Option<&str>,
) -> Option<PathBuf> {
    let shell_command = if candidate.shell.contains('/') {
        resolve_against(cwd, &candidate.shell)
    } else {
        PathBuf::from(&candidate.shell)
    };
    let explicit = candidate.shell.contains('/');
    let paths: Vec<String> = if explicit {
        vec![shell_command.to_string_lossy().into_owned()]
    } else {
        path_env
            .unwrap_or("")
            .split(':')
            .map(|entry| {
                let unquoted = entry.trim_matches('"');
                resolve_against(cwd, unquoted)
                    .join(&candidate.shell)
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    };
    let valid_paths: Vec<String> = paths.into_iter().filter(|p| !p.contains('\0')).collect();
    if valid_paths.is_empty() {
        return None;
    }
    let mut cmd = tokio::process::Command::new("/bin/sh");
    cmd.arg("-c")
        .arg("for file do if [ -f \"$file\" ] && [ -x \"$file\" ]; then printf \"%s\" \"$file\"; exit 0; fi; done; exit 1")
        .arg("terminal-shell-probe")
        .args(&valid_paths)
        .env_clear();
    let output = output_within(&mut cmd, SHELL_LOOKUP_TIMEOUT).await.ok()?;
    if !output.status.success() {
        return None;
    }
    let resolved = String::from_utf8(output.stdout).ok()?;
    (!resolved.is_empty()).then(|| PathBuf::from(resolved))
}

fn resolve_against(cwd: &Path, raw: &str) -> PathBuf {
    if raw.is_empty() {
        return cwd.to_path_buf();
    }
    tern_server_paths::lexical(&cwd.join(raw))
}

impl ShellCandidate {
    pub fn format(&self) -> String {
        if self.args.is_empty() {
            self.shell.clone()
        } else {
            format!("{} {}", self.shell, self.args.join(" "))
        }
    }
}
