//! The process table and what runs in a terminal's foreground.

use std::collections::{HashMap, HashSet};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::sanitize::truncate_wire_label;

const INTERACTIVE_SHELL_NAMES: &[&str] = &[
    "bash", "zsh", "fish", "sh", "dash", "ksh", "mksh", "tcsh", "csh", "nu",
];

#[cfg(all(unix, not(target_os = "linux")))]
const FOREGROUND_GROUP_LOOKUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Clone, Debug, Default)]
pub struct ProcessTable {
    pub children_by_parent: HashMap<u32, Vec<u32>>,
    pub command_by_pid: HashMap<u32, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubprocessInspectResult {
    pub has_running_subprocess: bool,
    pub child_command: Option<String>,
    pub process_ids: Vec<u32>,
}

pub fn snapshot_process_table() -> anyhow::Result<ProcessTable> {
    let mut system = System::new()?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let mut table = ProcessTable::default();
    for (pid, proc_info) in system.processes() {
        let pid_num = pid.as_u32();
        let name = proc_info.name().to_string_lossy().trim().to_owned();
        table.command_by_pid.insert(pid_num, name);
        // On Windows a program keeps the ID of a parent that is gone, which may be another
        // program's by now. That one started later than its supposed child.
        let started = proc_info.start_time();
        let taken = |parent: &Pid| {
            cfg!(windows)
                && started != 0
                && system
                    .process(*parent)
                    .is_some_and(|parent| parent.start_time() > started)
        };
        if let Some(parent) = proc_info.parent().filter(|parent| !taken(parent)) {
            table
                .children_by_parent
                .entry(parent.as_u32())
                .or_default()
                .push(pid_num);
        }
    }
    Ok(table)
}

pub fn normalize_child_command_name(raw: &str) -> Option<String> {
    let mut trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if (trimmed.starts_with('[') && trimmed.ends_with(']'))
        || (trimmed.starts_with('(') && trimmed.ends_with(')'))
    {
        trimmed = trimmed[1..trimmed.len() - 1].trim();
    }
    if cfg!(windows) {
        return windows_program_name(trimmed);
    }
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed).trim();
    (!base.is_empty()).then(|| base.to_owned())
}

/// `git` for `C:\Program Files\Git\cmd\git.exe`.
pub(super) fn windows_program_name(command: &str) -> Option<String> {
    let base = command.rsplit(['/', '\\']).next().unwrap_or(command).trim();
    let name = base
        .len()
        .checked_sub(".exe".len())
        .and_then(|end| base.split_at_checked(end))
        .filter(|(_, extension)| extension.eq_ignore_ascii_case(".exe"))
        .map_or(base, |(name, _)| name);
    (!name.is_empty()).then(|| name.to_owned())
}

/// Reads `/proc/<pid>/stat` field 8 (`tpgid`) on Linux when childless shell-named processes are
/// ambiguous.
#[cfg(target_os = "linux")]
pub async fn read_foreground_process_group(terminal_pid: u32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{terminal_pid}/stat")).ok()?;
    let after_comm = stat.rfind(')')? + 2;
    let field = stat.get(after_comm..)?.split(' ').nth(5)?;
    field.parse::<i32>().ok()
}

#[cfg(all(unix, not(target_os = "linux")))]
pub async fn read_foreground_process_group(terminal_pid: u32) -> Option<i32> {
    let mut cmd = tokio::process::Command::new("ps");
    cmd.args(["-o", "tpgid=", "-p", &terminal_pid.to_string()])
        .stderr(std::process::Stdio::null());
    let output = crate::util::output_within(&mut cmd, FOREGROUND_GROUP_LOOKUP_TIMEOUT)
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_ps_tpgid_output(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(not(unix))]
pub async fn read_foreground_process_group(_terminal_pid: u32) -> Option<i32> {
    None
}

pub fn parse_ps_tpgid_output(raw: &str) -> Option<i32> {
    let tpgid = raw.trim().parse::<i32>().ok()?;
    (tpgid > 0).then_some(tpgid)
}

pub fn derive_subprocess_inspect(
    table: &ProcessTable,
    terminal_pid: u32,
    shell: Option<&str>,
    foreground_process_group: Option<i32>,
) -> SubprocessInspectResult {
    let command_name = |pid: u32| {
        table
            .command_by_pid
            .get(&pid)
            .and_then(|raw| normalize_child_command_name(raw))
    };
    let shell_name = command_name(terminal_pid);
    // `exec` replaces a shell with the command itself, which Windows has no counterpart to.
    let root_is_command = !cfg!(windows)
        && shell.is_some()
        && shell_name.as_deref().is_some_and(|name| {
            let expected = normalize_child_command_name(shell.unwrap_or_default());
            Some(name) != expected.as_deref()
                && !INTERACTIVE_SHELL_NAMES.contains(&name.strip_prefix('-').unwrap_or(name))
        });

    let child_pid = if root_is_command {
        Some(terminal_pid)
    } else {
        table
            .children_by_parent
            .get(&terminal_pid)
            .and_then(|children| {
                children.iter().copied().find(|&pid| {
                    shell_name.is_none()
                        || command_name(pid) != shell_name
                        || table
                            .children_by_parent
                            .get(&pid)
                            .is_some_and(|grand| !grand.is_empty())
                        || foreground_process_group
                            .is_some_and(|group| group != terminal_pid as i32)
                })
            })
    };

    let Some(child_pid) = child_pid else {
        return SubprocessInspectResult {
            has_running_subprocess: false,
            child_command: None,
            process_ids: Vec::new(),
        };
    };

    let mut seen = HashSet::from([terminal_pid]);
    let mut process_ids = vec![terminal_pid];
    let mut pending = vec![terminal_pid];
    while let Some(parent_pid) = pending.pop() {
        if let Some(children) = table.children_by_parent.get(&parent_pid) {
            for &pid in children {
                if seen.insert(pid) {
                    process_ids.push(pid);
                    pending.push(pid);
                }
            }
        }
    }

    let child_command = command_name(child_pid).map(|name| truncate_wire_label(&name));
    SubprocessInspectResult {
        has_running_subprocess: true,
        child_command,
        process_ids,
    }
}

pub async fn inspect_terminal_subprocess(
    table: &ProcessTable,
    terminal_pid: u32,
    shell: Option<&str>,
) -> SubprocessInspectResult {
    let quick = derive_subprocess_inspect(table, terminal_pid, shell, None);
    if quick.has_running_subprocess {
        return quick;
    }
    let has_childless_shell_child = table
        .children_by_parent
        .get(&terminal_pid)
        .is_some_and(|children| !children.is_empty());
    if !has_childless_shell_child {
        return quick;
    }
    let Some(group) = read_foreground_process_group(terminal_pid).await else {
        return quick;
    };
    derive_subprocess_inspect(table, terminal_pid, shell, Some(group))
}
