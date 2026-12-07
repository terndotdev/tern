//! Shell resolution, spawn environment preparation, subprocess inspection, and signal cleanup.
//!
//! Ported from `upstream/apps/server/src/terminal/Manager.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use regex::Regex;
use serde_json::Value;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

use crate::sanitize::truncate_wire_label;

pub const AGENT_THREAD_ENV: &str = "T3CODE_THREAD_ID";
const SHELL_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_PROCESS_KILL_GRACE: Duration = Duration::from_millis(1_000);

const TERMINAL_ENV_BLOCKLIST: &[&str] = &[
    "PORT",
    "ELECTRON_RENDERER_PORT",
    "ELECTRON_RUN_AS_NODE",
    "TMUX",
    "TMUX_PANE",
    "STY",
    "WINDOW",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID",
];

const INTERACTIVE_SHELL_NAMES: &[&str] = &[
    "bash", "zsh", "fish", "sh", "dash", "ksh", "mksh", "tcsh", "csh", "nu",
];

const BUILTIN_DEFAULT_INSTANCES: &[(&str, &str)] = &[
    ("codex", "codex"),
    ("claudeAgent", "claudeAgent"),
    ("cursor", "cursor"),
    ("opencode", "opencode"),
    ("pi", "pi"),
    ("grok", "grok"),
    ("kiro", "kiro"),
    ("fx", "fx"),
    ("antigravity", "antigravity"),
    ("muse", "muse"),
];

static FLAG_SPLIT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+-").unwrap());

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellCandidate {
    pub shell: String,
    pub args: Vec<String>,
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
        if let Some(parent) = proc_info.parent() {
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
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed).trim();
    (!base.is_empty()).then(|| base.to_owned())
}

/// Reads `/proc/<pid>/stat` field 8 (`tpgid`) on Linux when childless shell-named processes are
/// ambiguous.
#[cfg(target_os = "linux")]
pub fn read_foreground_process_group(terminal_pid: u32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{terminal_pid}/stat")).ok()?;
    let after_comm = stat.rfind(')')? + 2;
    let field = stat.get(after_comm..)?.split(' ').nth(5)?;
    field.parse::<i32>().ok()
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn read_foreground_process_group(terminal_pid: u32) -> Option<i32> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut child = Command::new("ps")
        .args(["-o", "tpgid=", "-p", &terminal_pid.to_string()])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stdout.read_to_string(&mut buf);
        buf
    });
    let deadline = std::time::Instant::now() + SHELL_LOOKUP_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    }?;
    let out = reader.join().ok()?;
    if !status.success() {
        return None;
    }
    parse_ps_tpgid_output(&out)
}

#[cfg(not(unix))]
pub fn read_foreground_process_group(_terminal_pid: u32) -> Option<i32> {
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
    let root_is_command = shell.is_some()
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

pub fn inspect_terminal_subprocess(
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
    let Some(group) = read_foreground_process_group(terminal_pid) else {
        return quick;
    };
    derive_subprocess_inspect(table, terminal_pid, shell, Some(group))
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
    let args = if name == "zsh" {
        vec!["-o".to_owned(), "nopromptsp".to_owned()]
    } else if cfg!(target_os = "macos") && name == "bash" {
        vec!["-l".to_owned()]
    } else {
        Vec::new()
    };
    Some(ShellCandidate {
        shell: command,
        args,
    })
}

pub fn resolve_shell_candidates(
    terminal_shell: Option<&str>,
    base_env: &BTreeMap<String, String>,
) -> Vec<ShellCandidate> {
    let configured = terminal_shell
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let default_shell = base_env
        .get("SHELL")
        .cloned()
        .unwrap_or_else(|| "bash".to_owned());
    let raw = [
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
    ];
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    for candidate in raw.into_iter().flatten() {
        if seen.insert(candidate.format()) {
            ordered.push(candidate);
        }
    }
    ordered
}

/// Probes candidate paths on disk using `/bin/sh` with a short timeout so a stalled mount does
/// not hang the server's runtime.
pub async fn probe_shell_executable(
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
        .env_clear()
        .kill_on_drop(true);
    let output = tokio::time::timeout(SHELL_LOOKUP_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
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
    let path = Path::new(raw);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    normalize_lexical(&joined)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

pub fn expand_home_path(value: &str, home: &Path) -> String {
    if value == "~" {
        return home.to_string_lossy().into_owned();
    }
    if let Some(rest) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        return home.join(rest).to_string_lossy().into_owned();
    }
    value.to_owned()
}

fn expand_home_variable(name: &str, value: &str, home: &Path) -> String {
    if matches!(name, "CODEX_HOME" | "CLAUDE_CONFIG_DIR" | "GROK_HOME") {
        expand_home_path(value, home)
    } else {
        value.to_owned()
    }
}

fn should_exclude_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper.starts_with("T3CODE_")
        || upper.starts_with("VITE_")
        || TERMINAL_ENV_BLOCKLIST.contains(&upper.as_str())
}

fn strip_appimage_runtime_env(env: &mut BTreeMap<String, String>) {
    if !env.contains_key("APPIMAGE") && !env.contains_key("APPDIR") {
        return;
    }
    for key in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
        env.remove(key);
    }
    let Some(app_dir) = env.get("APPDIR").cloned() else {
        return;
    };
    let app_parts: Vec<&str> = app_dir
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if app_parts.is_empty() || !app_dir.starts_with('/') {
        return;
    }
    for key in [
        "PATH",
        "LD_LIBRARY_PATH",
        "XDG_DATA_DIRS",
        "GSETTINGS_SCHEMA_DIR",
    ] {
        let Some(value) = env.get(key).cloned() else {
            continue;
        };
        let sep = if key == "LD_LIBRARY_PATH" {
            |c: char| c == ':' || c == ';'
        } else {
            |c: char| c == ':'
        };
        let kept: Vec<&str> = value
            .split(sep)
            .filter(|segment| {
                if !segment.starts_with('/') {
                    return true;
                }
                let parts: Vec<&str> = segment
                    .split('/')
                    .filter(|p| !p.is_empty() && *p != ".")
                    .collect();
                parts.len() < app_parts.len()
                    || parts.contains(&"..")
                    || parts[..app_parts.len()] != app_parts[..]
            })
            .collect();
        if kept.is_empty() {
            env.remove(key);
        } else if kept.len() == 1 && kept[0].is_empty() {
            env.insert(key.to_owned(), ":".to_owned());
        } else {
            env.insert(key.to_owned(), kept.join(":"));
        }
    }
}

pub fn create_spawn_env(
    base_env: &BTreeMap<String, String>,
    runtime_env: Option<&BTreeMap<String, String>>,
    home: &Path,
    thread_id: &str,
    app_version: &str,
) -> Vec<(OsString, OsString)> {
    let mut spawn_env = BTreeMap::new();
    for (key, value) in base_env {
        if should_exclude_env_key(key) {
            continue;
        }
        spawn_env.insert(key.clone(), value.clone());
    }
    spawn_env.insert("TERM_PROGRAM".to_owned(), "t3code".to_owned());
    spawn_env.insert("TERM_PROGRAM_VERSION".to_owned(), app_version.to_owned());
    if let Some(runtime) = runtime_env {
        for (key, value) in runtime {
            spawn_env.insert(key.clone(), expand_home_variable(key, value, home));
        }
    }
    spawn_env.insert(AGENT_THREAD_ENV.to_owned(), thread_id.to_owned());
    let colorterm_unset = spawn_env.get("COLORTERM").is_none_or(String::is_empty);
    let runtime_overrode_colorterm = runtime_env.is_some_and(|env| env.contains_key("COLORTERM"));
    if colorterm_unset && !runtime_overrode_colorterm {
        spawn_env.insert("COLORTERM".to_owned(), "truecolor".to_owned());
    }
    let fish_features = spawn_env.get("fish_features").cloned();
    if !fish_features
        .as_deref()
        .is_some_and(|f| f.contains("query-term"))
    {
        let next = match fish_features {
            Some(existing) if !existing.is_empty() => format!("{existing},no-query-term"),
            _ => "no-query-term".to_owned(),
        };
        spawn_env.insert("fish_features".to_owned(), next);
    }
    strip_appimage_runtime_env(&mut spawn_env);
    spawn_env
        .into_iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect()
}

pub fn current_base_env() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

pub fn home_directory(base_env: &BTreeMap<String, String>) -> PathBuf {
    base_env
        .get("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Resolves `providerInstanceId` environment variables from settings (`for_bridge` view so secrets
/// are filled in), matching `resolveProviderInstanceTerminalEnvironment`.
pub fn resolve_provider_instance_env(
    settings: &Value,
    provider_instance_id: &str,
    extra_env: Option<&BTreeMap<String, String>>,
    home: &Path,
) -> Result<BTreeMap<String, String>, String> {
    let mut instances: HashMap<String, Value> = settings
        .get("providerInstances")
        .and_then(Value::as_object)
        .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();

    for (id, driver) in BUILTIN_DEFAULT_INSTANCES {
        instances
            .entry((*id).to_owned())
            .or_insert_with(|| serde_json::json!({ "driver": driver }));
    }

    if let Some(projects) = settings
        .get("projectSettingsOverrides")
        .and_then(Value::as_object)
    {
        for overrides in projects.values() {
            let Some(project_instances) = overrides
                .get("providerInstances")
                .and_then(Value::as_object)
            else {
                continue;
            };
            for (id, project_override) in project_instances {
                if project_override.get("enabled").and_then(Value::as_bool) != Some(true) {
                    continue;
                }
                if let Some(existing) = instances.get_mut(id)
                    && existing.get("enabled").and_then(Value::as_bool) != Some(true)
                    && let Some(obj) = existing.as_object_mut()
                {
                    obj.insert("enabled".to_owned(), Value::Bool(true));
                }
            }
        }
    }

    let Some(instance) = instances.get(provider_instance_id) else {
        return Err(format!("not_found:{provider_instance_id}"));
    };

    let mut resolved: BTreeMap<String, String> = extra_env.cloned().unwrap_or_default();
    if let Some(variables) = instance.get("environment").and_then(Value::as_array) {
        for var in variables {
            let Some(name) = var.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(value) = var.get("value").and_then(Value::as_str) else {
                continue;
            };
            resolved.insert(name.to_owned(), expand_home_variable(name, value, home));
        }
    }

    let driver = instance.get("driver").and_then(Value::as_str).unwrap_or("");
    let config = instance.get("config");
    if driver == "codex"
        && let Some(cfg) = config
    {
        let shadow = cfg
            .get("shadowHomePath")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let home_path = cfg
            .get("homePath")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if !shadow.is_empty() {
            resolved.insert(
                "CODEX_HOME".to_owned(),
                normalize_lexical(&PathBuf::from(expand_home_path(shadow, home)))
                    .to_string_lossy()
                    .into_owned(),
            );
        } else if !home_path.is_empty() {
            resolved.insert(
                "CODEX_HOME".to_owned(),
                normalize_lexical(&PathBuf::from(expand_home_path(home_path, home)))
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    } else if driver == "claudeAgent"
        && let Some(home_path) = config
            .and_then(|c| c.get("homePath"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        resolved.insert(
            "CLAUDE_CONFIG_DIR".to_owned(),
            normalize_lexical(&PathBuf::from(expand_home_path(home_path, home)))
                .to_string_lossy()
                .into_owned(),
        );
    }

    Ok(resolved)
}

pub fn signal_process(pid: u32, signal: Signal) -> Result<(), nix::errno::Errno> {
    let Ok(raw) = i32::try_from(pid) else {
        return Err(nix::errno::Errno::ESRCH);
    };
    kill(Pid::from_raw(raw), signal)
}

/// Sends SIGHUP + SIGTERM, waits up to `DEFAULT_PROCESS_KILL_GRACE` for `exited`, then SIGKILL.
pub async fn escalate_kill(
    pid: u32,
    mut exited: tokio::sync::watch::Receiver<bool>,
    thread_id: &str,
    terminal_id: &str,
) {
    let _ = signal_process(pid, Signal::SIGHUP);
    if let Err(error) = signal_process(pid, Signal::SIGTERM) {
        if error != nix::errno::Errno::ESRCH {
            tracing::warn!(thread_id, terminal_id, pid, %error, "failed to send SIGTERM to terminal");
        }
        return;
    }
    if *exited.borrow() {
        return;
    }
    let waited = tokio::time::timeout(DEFAULT_PROCESS_KILL_GRACE, async {
        while !*exited.borrow_and_update() {
            if exited.changed().await.is_err() {
                break;
            }
        }
    })
    .await;
    if waited.is_ok() {
        return;
    }
    if let Err(error) = signal_process(pid, Signal::SIGKILL)
        && error != nix::errno::Errno::ESRCH
    {
        tracing::warn!(thread_id, terminal_id, pid, %error, "failed to send SIGKILL to terminal");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_subprocesses_and_ignores_childless_shell_helpers() {
        let mut table = ProcessTable::default();
        table.command_by_pid.insert(100, "/bin/zsh".to_owned());
        table.command_by_pid.insert(101, "zsh".to_owned());
        table.children_by_parent.insert(100, vec![101]);

        let prompt_helper = derive_subprocess_inspect(&table, 100, Some("/bin/zsh"), None);
        assert!(!prompt_helper.has_running_subprocess);
        assert!(prompt_helper.process_ids.is_empty());

        table.command_by_pid.insert(102, "python3".to_owned());
        table.children_by_parent.get_mut(&100).unwrap().push(102);
        table.command_by_pid.insert(103, "node".to_owned());
        table.children_by_parent.insert(102, vec![103]);

        let active = derive_subprocess_inspect(&table, 100, Some("/bin/zsh"), None);
        assert!(active.has_running_subprocess);
        assert_eq!(active.child_command.as_deref(), Some("python3"));
        assert_eq!(active.process_ids, vec![100, 101, 102, 103]);
    }

    #[test]
    fn resolves_exec_replaced_root_as_active_command() {
        let mut table = ProcessTable::default();
        table.command_by_pid.insert(200, "vim".to_owned());
        let active = derive_subprocess_inspect(&table, 200, Some("/bin/zsh"), None);
        assert!(active.has_running_subprocess);
        assert_eq!(active.child_command.as_deref(), Some("vim"));
        assert_eq!(active.process_ids, vec![200]);
    }

    #[test]
    fn builds_spawn_env_stripping_t3code_and_preserving_explicit_colorterm() {
        let base = BTreeMap::from([
            ("PATH".to_owned(), "/usr/bin".to_owned()),
            ("T3CODE_SECRET".to_owned(), "hidden".to_owned()),
            ("TMUX".to_owned(), "/tmp/tmux".to_owned()),
        ]);
        let runtime = BTreeMap::from([
            ("COLORTERM".to_owned(), String::new()),
            ("CODEX_HOME".to_owned(), "~/my-codex".to_owned()),
        ]);
        let env: BTreeMap<String, String> = create_spawn_env(
            &base,
            Some(&runtime),
            Path::new("/Users/alice"),
            "t-1",
            "0.1.0",
        )
        .into_iter()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
        assert!(!env.contains_key("T3CODE_SECRET"));
        assert!(!env.contains_key("TMUX"));
        assert_eq!(env.get("T3CODE_THREAD_ID").map(String::as_str), Some("t-1"));
        assert_eq!(env.get("TERM_PROGRAM").map(String::as_str), Some("t3code"));
        assert_eq!(env.get("COLORTERM").map(String::as_str), Some(""));
        assert_eq!(
            env.get("CODEX_HOME").map(String::as_str),
            Some("/Users/alice/my-codex")
        );
        assert_eq!(
            env.get("fish_features").map(String::as_str),
            Some("no-query-term")
        );
    }

    #[test]
    fn resolves_shell_candidates_with_override_and_deduplication() {
        let base = BTreeMap::from([("SHELL".to_owned(), "/bin/zsh".to_owned())]);
        let candidates = resolve_shell_candidates(Some("/bin/bash"), &base);
        assert_eq!(candidates[0].shell, "/bin/bash");
        assert_eq!(candidates[1].shell, "/bin/zsh");
        assert_eq!(candidates[1].args, vec!["-o", "nopromptsp"]);
    }

    #[test]
    fn parses_ps_tpgid_output_for_foreground_groups() {
        assert_eq!(parse_ps_tpgid_output("  4321\n"), Some(4321));
        assert_eq!(parse_ps_tpgid_output("0\n"), None);
        assert_eq!(parse_ps_tpgid_output("-1\n"), None);
        assert_eq!(parse_ps_tpgid_output(""), None);
        assert_eq!(parse_ps_tpgid_output("tpgid"), None);
    }

    #[cfg(unix)]
    #[test]
    fn reads_foreground_process_group_for_live_pty_child() {
        let cwd = std::env::current_dir().unwrap();
        let (pty, _rx) = crate::pty::PtyHandle::spawn(
            Path::new("/bin/sh"),
            &["-c".into(), "sleep 1".into()],
            &cwd,
            &[("PATH".into(), "/usr/bin:/bin".into())],
            crate::viewers::Grid { cols: 80, rows: 24 },
        )
        .unwrap();
        let tpgid = read_foreground_process_group(pty.pid);
        assert!(
            tpgid.is_some_and(|g| g > 0),
            "expected valid tpgid, got {tpgid:?}"
        );
        let _ = signal_process(pty.pid, Signal::SIGKILL);
    }
}
