use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::sync::oneshot;

use crate::viewers::Grid;

use super::attach::{AttachGuard, apply_attach_snapshot_retention};
use super::streams::should_forward_stream_event;
use super::*;

mod attach;
mod history;
mod paste;
#[cfg(windows)]
mod windows;

/// How long a shell may take to answer. Starting one is slow on a busy machine.
const WAIT: Duration = Duration::from_secs(60);

/// Terminals whose shells start in a scratch home in `dir`, away from the developer's startup
/// files and history. The tests type POSIX commands, which Git Bash runs on Windows.
fn manager_in(dir: &Path) -> Arc<TerminalManager> {
    let shell = cfg!(windows).then(git_bash);
    manager_with_shell(dir, shell)
}

/// [`manager_in`], with `shell` set as the user's.
fn manager_with_shell(dir: &Path, shell: Option<String>) -> Arc<TerminalManager> {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    TerminalManager::with_environment(
        dir.join("logs"),
        None,
        PortDiscovery::new(),
        [
            ("HOME".to_owned(), Some(home.to_string_lossy().into_owned())),
            ("XDG_CONFIG_HOME".to_owned(), None),
            ("TERN_TERMINAL_SHELL".to_owned(), shell),
        ],
    )
    .unwrap()
}

/// The Bash that comes with Git for Windows, which is in a folder of its own.
fn git_bash() -> String {
    use tern_server_paths::programs;

    let git = programs::find("git", &programs::process_environment()).unwrap();
    git.ancestors()
        .map(|folder| folder.join("bin").join("bash.exe"))
        .find(|bash| bash.is_file())
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

/// Gives each test's zsh its own history file. Shells share `$HOME/.zsh_history` otherwise,
/// and a shell killed while starting leaves its lock behind, stalling the next for 10 seconds.
fn shell_env(cwd: &Path) -> Option<BTreeMap<String, String>> {
    Some(BTreeMap::from([(
        "ZDOTDIR".to_owned(),
        cwd.to_string_lossy().into_owned(),
    )]))
}

fn open_input(thread_id: &str, terminal_id: &str, cwd: &Path) -> OpenInput {
    OpenInput {
        thread_id: thread_id.into(),
        terminal_id: terminal_id.into(),
        cwd: cwd.to_string_lossy().into_owned(),
        worktree_path: None,
        cols: Some(80),
        rows: Some(24),
        env: shell_env(cwd),
        provider_instance_id: None,
        stop_on_settle: false,
    }
}

fn attach_input(thread_id: &str, terminal_id: &str, cwd: &Path) -> AttachInput {
    AttachInput {
        thread_id: thread_id.into(),
        terminal_id: terminal_id.into(),
        cwd: Some(cwd.to_string_lossy().into_owned()),
        worktree_path: None,
        cols: Some(80),
        rows: Some(24),
        env: shell_env(cwd),
        provider_instance_id: None,
        stop_on_settle: None,
        restart_if_not_running: false,
        resume: false,
        max_history_bytes: None,
        supports_snapshot_sequence_state: false,
    }
}

fn write_input(thread_id: &str, terminal_id: &str, data: impl Into<String>) -> WriteInput {
    WriteInput {
        thread_id: thread_id.into(),
        terminal_id: terminal_id.into(),
        data: data.into(),
        bracketed_paste: None,
        plain_write: None,
        binary: false,
        reply: false,
        expected_pid: None,
    }
}

fn split_write(
    thread_id: &str,
    terminal_id: &str,
    data: impl Into<String>,
    phase: WritePhase,
) -> WriteInput {
    WriteInput {
        plain_write: Some(phase),
        ..write_input(thread_id, terminal_id, data)
    }
}
