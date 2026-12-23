//! The environment the user's login shell sets, read as own mode starts, and again when a provider's
//! CLI is missing and the user may have installed it since ([`reread`]): upstream's server
//! runs `fixPath` (`apps/server/src/os-jank.ts`) at start, so the agents it starts find the CLIs
//! the user's shell finds even when tern starts from Finder, whose `PATH` is only
//! `/usr/bin:/bin:/usr/sbin:/sbin`. The Rust adapters take this environment for the agents they
//! start instead of tern-server's own ([`process_environment`]).
//!
//! Own mode cannot change its own environment (`std::env::set_var` is unsafe), so the result is
//! kept here and merged where an agent's environment is made.
//!
//! Windows has no login shell to ask: every program, one started from the Start menu too, gets
//! the user's whole environment. What an installer adds later is in the registry, so own mode
//! reads `PATH` there, at start and again as it reads the shell elsewhere
//! (`programs::installed_environment`).

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{PoisonError, RwLock};
use std::time::{Duration, Instant};

use tern_server_paths::programs;

/// What the login shell is asked for (`LOGIN_SHELL_ENV_NAMES`, without upstream's feature flags).
/// `__MISE_DIFF` is mise's record of the PATH entries it added, which must travel with the PATH.
/// The Android SDK's folder is tern's own addition: devices find the SDK by it.
const NAMES: [&str; 6] = [
    "PATH",
    "__MISE_DIFF",
    "FNM_MULTISHELL_PATH",
    "JAVA_HOME",
    "ANDROID_HOME",
    "ANDROID_SDK_ROOT",
];
/// What the login shell sets only where tern-server started without it, or with it empty.
const UNLESS_SET: [&str; 3] = ["JAVA_HOME", "ANDROID_HOME", "ANDROID_SDK_ROOT"];
/// `LOGIN_SHELL_TIMEOUT`, as `readEnvironmentFromLoginShell` waits.
const TIMEOUT: Duration = Duration::from_secs(5);
/// How long `launchctl getenv PATH` may take (`readPathFromLaunchctl`).
const LAUNCHCTL_TIMEOUT: Duration = Duration::from_secs(2);
/// A profile that prints more than this is not read further.
const MAX_OUTPUT: u64 = 1 << 20;

static HYDRATED: RwLock<Option<HashMap<String, String>>> = RwLock::new(None);

/// Reads the login shell once, before own mode starts its runtime. A shell that cannot be read
/// leaves the environment as it is, as upstream's does, with a warning.
pub fn hydrate() {
    if current().is_some() {
        return;
    }
    let mut environment = programs::installed_environment();
    if cfg!(unix) {
        hydrate_home(&mut environment);
        hydrate_path(&mut environment, read_login_shell, read_launchctl_path);
    }
    keep(environment);
}

/// Reads the login shell again, since an installer such as Homebrew adds its folder to the
/// shell's profile while tern runs, or on Windows to the registry. A shell that does not answer
/// now leaves what was read before. Does nothing before [`hydrate`], as in tests that never start
/// own mode.
pub async fn reread() {
    let Some(before) = current() else {
        return;
    };
    let read = tokio::task::spawn_blocking(move || {
        let mut environment = programs::installed_environment();
        let answered = cfg!(windows) || {
            hydrate_home(&mut environment);
            // launchd's PATH only stands in for a shell that never answered.
            hydrate_path(&mut environment, read_login_shell, || None)
        };
        answered
            .then_some(environment)
            .filter(|environment| *environment != before)
    });
    match read.await {
        Ok(Some(environment)) => keep(environment),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "could not read the login shell again"),
    }
}

fn current() -> Option<HashMap<String, String>> {
    HYDRATED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn keep(environment: HashMap<String, String>) {
    tracing::info!(
        path = environment.get("PATH").map_or("", String::as_str),
        "the agents' PATH"
    );
    *HYDRATED.write().unwrap_or_else(PoisonError::into_inner) = Some(environment);
}

/// tern-server's environment with what the login shell set, once [`hydrate`] ran; its own
/// environment before then, as in tests that never start own mode.
pub fn process_environment() -> HashMap<String, String> {
    current().unwrap_or_else(programs::process_environment)
}

/// What [`hydrate`] read, to lay over tern-server's own environment; nothing before then.
pub fn hydrated() -> HashMap<String, String> {
    current().unwrap_or_default()
}

/// `hydratePosixHome`: `HOME` from the user's account when it is unset.
fn hydrate_home(environment: &mut HashMap<String, String>) {
    if environment
        .get("HOME")
        .is_some_and(|home| !home.trim().is_empty())
    {
        return;
    }
    if let Some(home) = platform::account_home()
        && !home.is_empty()
    {
        environment.insert("HOME".into(), home);
    }
}

/// `hydratePosixPath`: the first login shell that answers, else (on macOS) launchd's `PATH`,
/// applied as `applyLoginShellEnvironment` does. Whether a shell gave its `PATH`.
fn hydrate_path(
    environment: &mut HashMap<String, String>,
    read_shell: impl Fn(&str, &HashMap<String, String>) -> Result<HashMap<String, String>, String>,
    read_launchctl: impl Fn() -> Option<String>,
) -> bool {
    let user_shell = platform::account_shell();
    let mut shell_environment = HashMap::new();
    for shell in shell_candidates(environment.get("SHELL").map(String::as_str), user_shell) {
        match read_shell(&shell, environment) {
            Ok(read) => shell_environment = read,
            Err(error) => {
                tracing::warn!(shell, %error, "could not read PATH from the login shell");
            }
        }
        if shell_environment.contains_key("PATH") {
            break;
        }
    }
    let shell_path = shell_environment.get("PATH").cloned();
    let fallback = if shell_path.is_none() && cfg!(target_os = "macos") {
        read_launchctl()
    } else {
        None
    };
    let answered = shell_path.is_some();
    apply(environment, &shell_environment, fallback);
    answered
}

/// `applyLoginShellEnvironment`: the shell's `PATH` entries first, then the ones tern-server
/// started with that it lacks; mise's record with it; fnm's folder; [`UNLESS_SET`] when unset.
fn apply(
    environment: &mut HashMap<String, String>,
    shell: &HashMap<String, String>,
    fallback_path: Option<String>,
) {
    let shell_path = shell.get("PATH");
    let preferred = shell_path.cloned().or(fallback_path);
    if let Some(merged) = merge_path_entries(
        preferred.as_deref(),
        environment.get("PATH").map(String::as_str),
    ) {
        environment.insert("PATH".into(), merged);
    }
    if shell_path.is_some()
        && let Some(diff) = shell.get("__MISE_DIFF")
    {
        environment.insert("__MISE_DIFF".into(), diff.clone());
    }
    if shell_path.is_some()
        && let Some(multishell) = shell.get("FNM_MULTISHELL_PATH")
    {
        environment.insert("FNM_MULTISHELL_PATH".into(), multishell.clone());
    }
    for name in UNLESS_SET {
        if environment.get(name).is_none_or(String::is_empty)
            && let Some(value) = shell.get(name)
        {
            environment.insert(name.into(), value.clone());
        }
    }
}

/// `listLoginShellCandidates`: `$SHELL`, the account's shell, then the platform's default, each
/// once.
fn shell_candidates(shell: Option<&str>, user_shell: Option<String>) -> Vec<String> {
    let fallback = if cfg!(target_os = "macos") {
        "/bin/zsh"
    } else {
        "/bin/bash"
    };
    let mut candidates: Vec<String> = Vec::new();
    for candidate in [
        shell.map(str::to_owned),
        user_shell,
        Some(fallback.to_owned()),
    ]
    .into_iter()
    .flatten()
    {
        let candidate = candidate.trim().to_owned();
        if !candidate.is_empty() && !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    candidates
}

/// `mergePathEntries` with `:`: the entries of both, trimmed, in order, each once.
fn merge_path_entries(preferred: Option<&str>, inherited: Option<&str>) -> Option<String> {
    let mut merged: Vec<&str> = Vec::new();
    for entry in [preferred, inherited]
        .into_iter()
        .flatten()
        .flat_map(|path| path.split(':'))
        .map(str::trim)
    {
        if !entry.is_empty() && !merged.contains(&entry) {
            merged.push(entry);
        }
    }
    (!merged.is_empty()).then(|| merged.join(":"))
}

fn start_marker(name: &str) -> String {
    format!("__TERN_ENV_{name}_START__")
}

fn end_marker(name: &str) -> String {
    format!("__TERN_ENV_{name}_END__")
}

/// `buildEnvironmentCaptureCommand` for a POSIX shell or fish: each name between its markers.
fn capture_command(shell: &str, names: &[&str]) -> String {
    let capture = names
        .iter()
        .map(|name| {
            format!(
                "printf '%s\\n' '{}'; printenv {name} || /usr/bin/printenv {name} || true; printf '%s\\n' '{}'",
                start_marker(name),
                end_marker(name),
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let name = Path::new(shell)
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    // A DEBUG trap that echoes each command would print the markers.
    if ["bash", "zsh", "sh", "ksh", "ksh93"].contains(&name.as_str()) {
        format!("(trap - DEBUG) 2>/dev/null && trap - DEBUG; {capture}")
    } else {
        capture
    }
}

/// `extractEnvironmentValues`: the values printed between the markers; unset or empty ones are
/// left out.
fn extract(output: &str, names: &[&str]) -> HashMap<String, String> {
    let mut values = HashMap::new();
    for &name in names {
        let start = start_marker(name);
        let Some(index) = output.find(&start) else {
            continue;
        };
        let rest = &output[index + start.len()..];
        let rest = rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'))
            .unwrap_or(rest);
        let end = end_marker(name);
        // The end marker is a line of its own; the same text may appear inside the value.
        let mut value = None;
        let mut offset = 0;
        for line in rest.split_inclusive('\n') {
            if line.trim_end_matches(['\r', '\n']) == end {
                value = Some(rest[..offset].trim_end_matches('\n').trim_end_matches('\r'));
                break;
            }
            offset += line.len();
        }
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            values.insert(name.to_owned(), value.to_owned());
        }
    }
    values
}

/// `readEnvironmentFromLoginShell`: `shell -ilc <capture>` in its own process group, so job
/// control on a terminal tern-server inherited cannot stop it, killed after [`TIMEOUT`].
fn read_login_shell(
    shell: &str,
    environment: &HashMap<String, String>,
) -> Result<HashMap<String, String>, String> {
    read_named_variables(shell, environment, &NAMES)
}

pub(super) fn variables(names: &[&str]) -> HashMap<String, String> {
    let names = names
        .iter()
        .copied()
        .filter(|name| {
            let mut bytes = name.bytes();
            bytes
                .next()
                .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
                && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
        .collect::<Vec<_>>();
    if names.is_empty() {
        return HashMap::new();
    }
    let environment = process_environment();
    if cfg!(windows) {
        return names
            .iter()
            .filter_map(|name| Some(((*name).to_owned(), environment.get(*name)?.clone())))
            .collect();
    }
    let candidates = shell_candidates(
        environment.get("SHELL").map(String::as_str),
        platform::account_shell(),
    );
    candidates
        .first()
        .and_then(|shell| read_named_variables(shell, &environment, &names).ok())
        .unwrap_or_default()
}

fn read_named_variables(
    shell: &str,
    environment: &HashMap<String, String>,
    names: &[&str],
) -> Result<HashMap<String, String>, String> {
    let mut command = Command::new(shell);
    command
        .args(["-ilc", &capture_command(shell, names)])
        .env_clear()
        .envs(environment);
    let (status, output) = run_bounded(command, TIMEOUT)?;
    if !status.success() {
        return Err(format!("it exited with {status}"));
    }
    Ok(extract(&String::from_utf8_lossy(&output), names))
}

/// `readPathFromLaunchctl`, which upstream gives two seconds.
fn read_launchctl_path() -> Option<String> {
    let mut command = Command::new("/bin/launchctl");
    command.args(["getenv", "PATH"]);
    let (status, output) = run_bounded(command, LAUNCHCTL_TIMEOUT).ok()?;
    let path = String::from_utf8_lossy(&output).trim().to_owned();
    (status.success() && !path.is_empty()).then_some(path)
}

/// Runs `command` in its own process group, so job control on a terminal tern-server inherited
/// cannot stop it, with no input and its standard output read up to [`MAX_OUTPUT`]. Own mode
/// waits for this before it starts, so nothing here waits past `timeout`: not the program, and
/// not a process it left behind holding its output open. Past the deadline the whole group is
/// killed.
fn run_bounded(
    mut command: Command,
    timeout: Duration,
) -> Result<(std::process::ExitStatus, Vec<u8>), String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    platform::own_group(&mut command);
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let group = child.id();
    let stop = |child: &mut std::process::Child| {
        platform::kill_group(group);
        let _ = child.kill();
        let _ = child.wait();
    };
    let stdout = child.stdout.take();
    let (sender, output) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut read = Vec::new();
        if let Some(stdout) = stdout {
            let _ = stdout.take(MAX_OUTPUT).read_to_end(&mut read);
        }
        let _ = sender.send(read);
    });
    let deadline = Instant::now() + timeout;
    let timed_out = || format!("no answer within {} ms", timeout.as_millis());
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                stop(&mut child);
                return Err(timed_out());
            }
            Err(error) => {
                stop(&mut child);
                return Err(error.to_string());
            }
        }
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    match output.recv_timeout(remaining) {
        Ok(read) => Ok((status, read)),
        Err(_) => {
            // A process the program started still holds its output open.
            platform::kill_group(group);
            Err(timed_out())
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    fn account() -> Option<nix::unistd::User> {
        nix::unistd::User::from_uid(nix::unistd::getuid())
            .ok()
            .flatten()
    }

    /// The user's home folder, from their account.
    pub(super) fn account_home() -> Option<String> {
        account().map(|user| user.dir.display().to_string())
    }

    /// The user's login shell, from their account.
    pub(super) fn account_shell() -> Option<String> {
        account().map(|user| user.shell.display().to_string())
    }

    /// A process group of its own, which the group's id names.
    pub(super) fn own_group(command: &mut Command) {
        command.process_group(0);
    }

    /// SIGKILL to the group `group` leads.
    pub(super) fn kill_group(group: u32) {
        let group = nix::unistd::Pid::from_raw(group as i32);
        let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
    }
}

// Nothing here runs on Windows, which reads no login shell (see the top);
// what does stays able to run there.
#[cfg(windows)]
mod platform {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    pub(super) fn account_home() -> Option<String> {
        None
    }

    pub(super) fn account_shell() -> Option<String> {
        None
    }

    /// `CREATE_NEW_PROCESS_GROUP`, which keeps the console's Ctrl-C from it.
    pub(super) fn own_group(command: &mut Command) {
        command.creation_flags(0x0000_0200);
    }

    /// How long `taskkill` may take before tern stops waiting for it.
    const TASKKILL_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    /// Ends the process `group` names and what it started, waiting for
    /// `taskkill` at most `TASKKILL_WAIT` and ending one that stalls.
    pub(super) fn kill_group(group: u32) {
        let Ok(mut taskkill) = Command::new("taskkill")
            .args(["/PID", &group.to_string(), "/T", "/F"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            return;
        };
        let deadline = std::time::Instant::now() + TASKKILL_WAIT;
        while matches!(taskkill.try_wait(), Ok(None)) {
            if std::time::Instant::now() >= deadline {
                let _ = taskkill.kill();
                let _ = taskkill.wait();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(path: &str) -> HashMap<String, String> {
        HashMap::from([
            ("PATH".to_owned(), path.to_owned()),
            ("SHELL".to_owned(), "/bin/zsh".to_owned()),
        ])
    }

    #[test]
    fn the_login_shells_path_comes_first_and_keeps_what_tern_started_with() {
        let mut env = environment("/usr/bin:/bin:/usr/sbin:/sbin");
        hydrate_path(
            &mut env,
            |_, _| {
                Ok(HashMap::from([
                    ("PATH".to_owned(), "/opt/homebrew/bin:/usr/bin".to_owned()),
                    ("__MISE_DIFF".to_owned(), "diff".to_owned()),
                ]))
            },
            || panic!("launchd is asked only when no shell answers"),
        );
        assert_eq!(
            env["PATH"],
            "/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"
        );
        assert_eq!(env["__MISE_DIFF"], "diff");
    }

    /// tern started from Finder has none of the variables a shell profile exports, so the
    /// Android SDK the user named there comes from the login shell, unless tern already has one.
    #[test]
    fn the_android_sdk_the_shell_names_is_taken_unless_tern_has_one() {
        let shell = HashMap::from([
            ("PATH".to_owned(), "/usr/bin".to_owned()),
            ("ANDROID_HOME".to_owned(), "/shell/sdk".to_owned()),
            ("ANDROID_SDK_ROOT".to_owned(), "/shell/old-sdk".to_owned()),
            ("JAVA_HOME".to_owned(), "/shell/jbr".to_owned()),
        ]);
        let mut env = environment("/usr/bin:/bin");
        hydrate_path(&mut env, |_, _| Ok(shell.clone()), || None);
        assert_eq!(env["ANDROID_HOME"], "/shell/sdk");
        assert_eq!(env["ANDROID_SDK_ROOT"], "/shell/old-sdk");
        assert_eq!(env["JAVA_HOME"], "/shell/jbr");

        let mut env = environment("/usr/bin:/bin");
        env.insert("ANDROID_HOME".into(), "/own/sdk".into());
        env.insert("ANDROID_SDK_ROOT".into(), String::new());
        hydrate_path(&mut env, |_, _| Ok(shell.clone()), || None);
        assert_eq!(env["ANDROID_HOME"], "/own/sdk");
        assert_eq!(env["ANDROID_SDK_ROOT"], "/shell/old-sdk");
    }

    #[test]
    fn a_shell_that_cannot_be_read_leaves_the_path_or_takes_launchds() {
        let mut env = environment("/usr/bin:/bin");
        // Reading it again then keeps what an earlier read found.
        let answered = hydrate_path(
            &mut env,
            |_, _| Err("no answer".into()),
            || Some("/usr/local/bin:/usr/bin".to_owned()),
        );
        assert!(!answered);
        let expected = if cfg!(target_os = "macos") {
            "/usr/local/bin:/usr/bin:/bin"
        } else {
            "/usr/bin:/bin"
        };
        assert_eq!(env["PATH"], expected);
        assert!(!env.contains_key("__MISE_DIFF"));
    }

    #[test]
    fn each_shell_is_tried_once_the_users_first() {
        let fallback = if cfg!(target_os = "macos") {
            "/bin/zsh"
        } else {
            "/bin/bash"
        };
        assert_eq!(
            shell_candidates(Some(" /opt/homebrew/bin/fish "), Some(fallback.to_owned())),
            vec!["/opt/homebrew/bin/fish".to_owned(), fallback.to_owned()]
        );
        assert_eq!(shell_candidates(None, None), vec![fallback.to_owned()]);
    }

    // Windows reads no login shell; these run one.
    #[cfg(unix)]
    /// The regression of the switch to the Rust adapter: tern started from Finder runs with
    /// launchd's `PATH`, and the user's agy lives where only their shell profile looks.
    #[test]
    fn the_users_own_agy_is_found_on_the_login_shells_path_when_tern_starts_from_finder() {
        use std::os::unix::fs::PermissionsExt;
        use tern_server_acp_antigravity::local::antigravity_instance;

        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("homebrew/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let agy = bin.join("agy");
        std::fs::write(&agy, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o755)).unwrap();
        let entry = serde_json::json!({
            "driver": "antigravity",
            "config": { "setupMode": "existing" },
            "environment": [],
        });
        let mut env = environment("/usr/bin:/bin:/usr/sbin:/sbin");
        env.insert("HOME".into(), dir.path().display().to_string());
        let unhydrated = antigravity_instance(&entry, &env).unwrap();
        assert!(unhydrated.resolve_executable().is_err());

        let shell_path = format!("{}:/usr/bin", bin.display());
        hydrate_path(
            &mut env,
            |_, _| Ok(HashMap::from([("PATH".to_owned(), shell_path.clone())])),
            || None,
        );
        let hydrated = antigravity_instance(&entry, &env).unwrap();
        assert_eq!(hydrated.resolve_executable().unwrap(), agy);
    }

    // Windows reads no login shell; these run one.
    #[cfg(unix)]
    #[test]
    fn a_real_login_shell_is_read() {
        // A scratch home, so the developer's own profile never runs.
        let home = tempfile::tempdir().unwrap();
        let sdk = home.path().join("sdk").display().to_string();
        let env = HashMap::from([
            ("HOME".to_owned(), home.path().display().to_string()),
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("ANDROID_HOME".to_owned(), sdk.clone()),
        ]);
        let read = read_login_shell("/bin/sh", &env).expect("sh answers");
        assert!(read.get("PATH").is_some_and(|path| path.contains("/bin")));
        assert_eq!(read.get("ANDROID_HOME"), Some(&sdk));
        assert!(!read.contains_key("ANDROID_SDK_ROOT"));
    }

    // Windows reads no login shell; these run one.
    #[cfg(unix)]
    #[test]
    fn a_program_that_leaves_its_output_open_is_not_waited_for() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "sleep 30 & echo started"]);
        let started = Instant::now();
        assert!(run_bounded(command, Duration::from_millis(500)).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn values_are_read_between_their_markers_only() {
        let output = format!(
            "motd\n{}\n/a:/b\n{}\n{}\n{}\n",
            start_marker("PATH"),
            end_marker("PATH"),
            start_marker("JAVA_HOME"),
            end_marker("JAVA_HOME"),
        );
        let values = extract(&output, &NAMES);
        assert_eq!(values.get("PATH").map(String::as_str), Some("/a:/b"));
        assert!(!values.contains_key("JAVA_HOME"));
    }
}
