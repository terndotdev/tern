//! Shell resolution, spawn environment preparation, subprocess inspection, and signal cleanup.
//!
//! Ported from `upstream/apps/server/src/terminal/Manager.ts`.

mod env;
mod inspect;
mod shell;
mod signal;
#[cfg(test)]
mod tests;

pub use env::{
    create_spawn_env, current_base_env, expand_home_path, home_directory,
    resolve_provider_instance_env,
};
pub use inspect::{
    ProcessTable, SubprocessInspectResult, derive_subprocess_inspect, inspect_terminal_subprocess,
    normalize_child_command_name, parse_ps_tpgid_output, read_foreground_process_group,
    snapshot_process_table,
};
pub use shell::{
    ShellCandidate, normalize_shell_command, probe_shell_executable, resolve_shell_candidates,
};
pub use signal::{escalate_kill, signal_process};

pub const AGENT_THREAD_ENV: &str = "T3CODE_THREAD_ID";
