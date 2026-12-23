//! Shell resolution, spawn environment preparation, subprocess inspection, and signal cleanup.
//!
//! Ported from `upstream/apps/server/src/terminal/Manager.ts`.

mod env;
mod inspect;
mod locale;
mod shell;
#[cfg(unix)]
mod signal;
#[cfg(test)]
mod tests;

pub use env::{
    create_spawn_env, current_base_env, expand_home_path, home_directory,
    resolve_provider_instance_env, with_installed_programs,
};
pub use inspect::{
    ProcessTable, SubprocessInspectResult, derive_subprocess_inspect, inspect_terminal_subprocess,
    normalize_child_command_name, parse_ps_tpgid_output, read_foreground_process_group,
    snapshot_process_table,
};
pub use locale::system_utf8_locale;
pub use shell::{ShellCandidate, find_shell, normalize_shell_command, resolve_shell_candidates};
#[cfg(unix)]
pub use signal::{escalate_kill, signal_process};

pub const AGENT_THREAD_ENV: &str = "TERN_THREAD_ID";
