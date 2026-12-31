//! The editors own mode can open files in, and `shell.openInEditor`.
//!
//! Ported from `apps/server/src/process/externalLauncher.ts` and
//! `packages/shared/src/editor.ts`: an editor is available when one of its
//! commands is on `PATH` or in the places its installer puts it, and the file
//! manager is the system's (`open` on macOS, `xdg-open` in a Linux desktop
//! session, Explorer on Windows). A launch runs detached, so the editor
//! outlives the call.
//!
//! Left out: WSL (Explorer and path translation from Linux), the `--version`
//! probes that tell Cursor's IDE from its agent CLI and Zed from OpenZFS's
//! `zed` on `PATH`, Linux's `xdg-mime` and D-Bus checks, and remote open
//! links.

mod windows;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::json;
use tern_protocol::editor::{
    self, EDITORS, Editor, FILE_MANAGER, LaunchEditorInput, LaunchError, LaunchStyle, Position,
    RevealKind,
};
use tern_server_paths::programs;

/// The system the server runs on, as far as launching editors goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Linux,
    Windows,
    Other,
}

impl Os {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Other
        }
    }
}

/// Where editors are looked for and launched.
#[derive(Debug, Clone)]
pub struct Host {
    pub os: Os,
    /// The environment launches get, and whose `PATH` and home folder
    /// lookups read.
    pub env: HashMap<String, String>,
    /// The system's applications folder on macOS, `/Applications`.
    pub applications: PathBuf,
}

impl Host {
    /// This machine, with the environment the login shell set
    /// (`login_shell`), as upstream's server reads it after `fixPath`.
    pub fn current() -> Self {
        Self {
            os: Os::current(),
            env: super::login_shell::process_environment(),
            applications: PathBuf::from("/Applications"),
        }
    }

    fn var(&self, name: &str) -> Option<&str> {
        self.env
            .get(name)
            .map(String::as_str)
            .filter(|value| !value.trim().is_empty())
    }

    fn home(&self) -> Option<PathBuf> {
        programs::home(&self.env)
            .filter(|home| !home.trim().is_empty())
            .map(PathBuf::from)
    }

    /// Whether a Linux desktop session is there to open windows in.
    fn graphical(&self) -> bool {
        self.var("DISPLAY").is_some() || self.var("WAYLAND_DISPLAY").is_some()
    }
}

/// The ids of the editors `host` can open files in, in [`EDITORS`]' order
/// (`buildAvailableEditors`).
pub fn available(host: &Host) -> Vec<&'static str> {
    EDITORS
        .iter()
        .filter(|editor| match editor.commands {
            None => file_manager_command(host).is_some(),
            Some(_) => resolve_command(editor, host).is_some(),
        })
        .map(|editor| editor.id)
        .collect()
}

/// How the file manager shows a file in its folder, when it can
/// (`fileManagerRevealKindForPlatform`).
pub fn reveal_kind(host: &Host) -> Option<RevealKind> {
    match host.os {
        Os::Mac => Some(RevealKind::Finder),
        Os::Linux if host.graphical() => Some(RevealKind::Files),
        Os::Windows => Some(RevealKind::FileExplorer),
        Os::Linux | Os::Other => None,
    }
}

/// What the config snapshot says about editors (`resolveEditorConfig`).
pub fn config(host: &Host) -> serde_json::Value {
    let editors = available(host);
    let reveal = editors
        .contains(&FILE_MANAGER)
        .then(|| reveal_kind(host))
        .flatten();
    let mut config = json!({ "availableEditors": editors });
    if let Some(kind) = reveal {
        config["shellRevealInFileManager"] = json!(true);
        config["shellRevealInFileManagerKind"] = json!(kind);
    }
    config
}

/// The `shell.openInEditor` payload in `payload`, as upstream's schema
/// decodes it: the paths trimmed and not blank, the position counted from
/// one. A `~/` path is under the home folder, since a launch runs no shell
/// to expand it. `None` when it does not match.
pub fn decode(payload: &str, host: &Host) -> Option<LaunchEditorInput> {
    let mut input: LaunchEditorInput = serde_json::from_str(payload).ok()?;
    let path = |value: &str| {
        let value = value.trim();
        (!value.is_empty()).then(|| expand_home(value, host))
    };
    input.cwd = path(&input.cwd)?;
    input.project_root = match input.project_root.as_deref() {
        Some(root) => Some(path(root)?),
        None => None,
    };
    let counted = |part: Option<u32>| part != Some(0);
    if !input
        .position
        .is_none_or(|position| counted(position.line) && counted(position.column))
    {
        return None;
    }
    Some(input)
}

/// `path` with a leading `~` for the home folder (`expandHomePath`).
fn expand_home(path: &str, host: &Host) -> String {
    match host.home() {
        Some(home) => tern_server_paths::expand_home(path, &home.to_string_lossy()),
        None => path.to_owned(),
    }
}

/// Opens what `input` names in its editor, as `launchEditor` does.
pub fn launch(input: LaunchEditorInput, host: &Host) -> Result<(), LaunchError> {
    let launch = plan(input, host)?;
    run(&launch, host)
}

/// The command a file manager opens with on `host`
/// (`fileManagerCommandForPlatform`).
fn file_manager_command(host: &Host) -> Option<&'static str> {
    let command = match host.os {
        Os::Mac => "open",
        Os::Linux if host.graphical() => "xdg-open",
        Os::Windows => windows::EXPLORER,
        Os::Linux | Os::Other => return None,
    };
    programs::find(command, &host.env).map(|_| command)
}

/// An editor's command, found, with what goes before the file.
#[derive(Debug, PartialEq, Eq)]
struct Resolved {
    command: String,
    base_args: Vec<String>,
}

/// JetBrains Toolbox's launch scripts, and how the name of one ends.
struct Toolbox {
    scripts: PathBuf,
    suffix: &'static str,
}

/// The names an editor is installed under (`installNames`).
fn install_names(editor: &'static Editor) -> &'static [&'static str] {
    match editor.id {
        "vscode" => &["Visual Studio Code"],
        "vscode-insiders" => &["Visual Studio Code - Insiders"],
        // `Antigravity.app` is the separate Hub, not the IDE.
        "antigravity" => &["Antigravity IDE"],
        "idea" => &[
            "IntelliJ IDEA",
            "IntelliJ IDEA CE",
            "IntelliJ IDEA Ultimate",
        ],
        "pycharm" => &["PyCharm", "PyCharm CE"],
        "rider" => &["Rider", "JetBrains Rider"],
        _ => std::slice::from_ref(&editor.label),
    }
}

/// Whether `entry` is `name`'s bundle with a version after it, as JetBrains
/// Toolbox names them (`isVersionedBundle`).
fn is_versioned_bundle(entry: &str, name: &str) -> bool {
    entry
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix(' '))
        .and_then(|rest| rest.strip_suffix(".app"))
        .is_some_and(|version| {
            version.starts_with(|c: char| c.is_ascii_digit())
                && version.chars().all(|c| c.is_ascii_digit() || c == '.')
        })
}

fn entries(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Finds how to start `editor` on `host` (`resolveEditorCommand`): its
/// commands on `PATH` first, then where its installer puts it.
fn resolve_command(editor: &'static Editor, host: &Host) -> Option<Resolved> {
    let commands = editor.commands?;
    let base_args: Vec<String> = editor.base_args.iter().map(|&arg| arg.to_owned()).collect();
    // Zed's macOS bundle comes first, as OpenZFS installs a zed too; Linux
    // packages name it zeditor for the same reason. On Windows its previews
    // put a zed on `PATH` as well, maybe before the stable one.
    let prefer_install = matches!(host.os, Os::Mac | Os::Windows) && editor.id == "zed";
    let prefer_zeditor = host.os == Os::Linux && editor.id == "zed";
    if !prefer_install && !prefer_zeditor {
        for &command in commands {
            if programs::find(command, &host.env).is_some() {
                return Some(Resolved {
                    command: command.to_owned(),
                    base_args,
                });
            }
        }
    }

    let home = host.home();
    let names = install_names(editor);
    let command = commands[0];
    let jetbrains = editor.launch_style == LaunchStyle::LineColumn;
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut toolbox: Option<Toolbox> = None;
    match host.os {
        Os::Mac => {
            let roots = home
                .iter()
                .map(|home| home.join("Applications"))
                .chain([host.applications.clone()]);
            for root in roots {
                let mut bundles: Vec<String> =
                    names.iter().map(|name| format!("{name}.app")).collect();
                for entry in entries(&root) {
                    let matches = names.iter().any(|name| {
                        entry == format!("{name}.app") || is_versioned_bundle(&entry, name)
                    });
                    if matches && !bundles.contains(&entry) {
                        bundles.push(entry);
                    }
                }
                for bundle in bundles {
                    let contents = root.join(bundle).join("Contents");
                    if jetbrains || editor.id == "zed" {
                        let binary = if editor.id == "zed" { "cli" } else { command };
                        candidates.push(contents.join("MacOS").join(binary));
                    } else {
                        let bin = contents.join("Resources/app/bin");
                        candidates.push(bin.join(command));
                        candidates.push(bin.join("code"));
                    }
                }
            }
            if let Some(home) = home.as_ref().filter(|_| jetbrains) {
                let dir = home.join("Library/Application Support/JetBrains/Toolbox/scripts");
                candidates.push(dir.join(command));
                toolbox = Some(Toolbox {
                    scripts: dir,
                    suffix: "",
                });
            }
        }
        Os::Linux => {
            let mut dirs: Vec<PathBuf> = home
                .iter()
                .map(|home| home.join(".local/bin"))
                .chain(["/usr/local/bin", "/usr/bin", "/snap/bin"].map(PathBuf::from))
                .collect();
            let data_home = host
                .var("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
            if let Some(data_home) = data_home.filter(|_| jetbrains) {
                let dir = data_home.join("JetBrains/Toolbox/scripts");
                dirs.push(dir.clone());
                toolbox = Some(Toolbox {
                    scripts: dir,
                    suffix: "",
                });
            }
            if prefer_zeditor {
                for name in ["zeditor", "zed"] {
                    candidates.push(PathBuf::from(name));
                    candidates.extend(dirs.iter().map(|dir| dir.join(name)));
                }
            } else {
                for dir in &dirs {
                    candidates.extend(commands.iter().map(|name| dir.join(name)));
                }
            }
        }
        Os::Windows => (candidates, toolbox) = windows::installed(editor, command, host),
        Os::Other => {}
    }
    if prefer_install {
        candidates.extend(commands.iter().map(PathBuf::from));
    }
    if let Some(Toolbox { scripts, suffix }) = toolbox {
        // Toolbox names a script `idea1`, `idea2`, ... while `idea` is
        // taken, and keeps that name after the other install is gone. They
        // come after every usual place.
        let mut numbered: Vec<String> = entries(&scripts)
            .into_iter()
            .filter(|entry| {
                entry
                    .strip_prefix(command)
                    .and_then(|rest| rest.strip_suffix(suffix))
                    .is_some_and(|number| {
                        !number.is_empty() && number.chars().all(|c| c.is_ascii_digit())
                    })
            })
            .collect();
        numbered.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        candidates.extend(numbered.iter().map(|entry| scripts.join(entry)));
    }
    let found = candidates
        .into_iter()
        .find(|candidate| programs::find(&candidate.to_string_lossy(), &host.env).is_some())?;
    Some(Resolved {
        command: found.to_string_lossy().into_owned(),
        // Kiro's bundled command takes the file without `ide`.
        base_args: if editor.id == "kiro" && matches!(host.os, Os::Mac | Os::Windows) {
            Vec::new()
        } else {
            base_args
        },
    })
}

/// A process to start for a launch.
#[derive(Debug, PartialEq, Eq)]
struct Launch {
    editor: &'static str,
    target: String,
    command: String,
    args: Vec<String>,
    /// Whether the launch reports its failure only through its exit status,
    /// as `open -R` does, so the call waits for it.
    wait: bool,
    /// Whether the arguments are the command line as it is, for a program on
    /// Windows that reads it its own way.
    verbatim: bool,
}

/// `path:line[:column]` at the end of a target (`TARGET_WITH_POSITION_PATTERN`).
#[expect(
    clippy::expect_used,
    reason = "the fixed pattern has balanced groups, valid digit classes and bounded pattern size"
)]
static TARGET_WITH_POSITION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*?):(\d+)(?::(\d+))?$").expect("a valid pattern"));

/// A number in a colon-separated part of a path, which Zed would read as a
/// position.
#[expect(
    clippy::expect_used,
    reason = "the fixed pattern uses a digit class and a balanced two-way alternative"
)]
static NUMBER_SEGMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r":\d+(:|$)").expect("a valid pattern"));

/// A path with the place it names, each part as written.
struct Placed<'a> {
    path: &'a str,
    line: String,
    column: Option<String>,
}

fn parse_target(target: &str) -> Option<Placed<'_>> {
    let captures = TARGET_WITH_POSITION.captures(target)?;
    let path = captures.get(1).map(|path| path.as_str())?;
    if path.is_empty() {
        return None;
    }
    Some(Placed {
        path,
        line: captures[2].to_owned(),
        column: captures.get(3).map(|column| column.as_str().to_owned()),
    })
}

/// Whether JavaScript's `Number(segment)` is a number, not `NaN`: blank
/// text is zero, and hex, octal and binary literals count.
fn is_js_number(segment: &str) -> bool {
    let text = segment.trim();
    if text.is_empty() {
        return true;
    }
    for prefix in ["0x", "0X", "0o", "0O", "0b", "0B"] {
        if let Some(digits) = text.strip_prefix(prefix) {
            let radix = match prefix.as_bytes()[1] {
                b'x' | b'X' => 16,
                b'o' | b'O' => 8,
                _ => 2,
            };
            return !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix));
        }
    }
    let unsigned = text.trim_start_matches(['+', '-']);
    if text.len() - unsigned.len() > 1 {
        return false;
    }
    unsigned == "Infinity"
        || (unsigned
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
            && unsigned.parse::<f64>().is_ok())
}

/// What follows an editor's base arguments to open `target`
/// (`resolveCommandEditorArgs`).
fn editor_args(
    editor: &Editor,
    target: &str,
    is_directory: bool,
    project_root: Option<&str>,
    position: Option<Position>,
) -> Vec<String> {
    let placed = match position {
        None => parse_target(target),
        Some(position) => position.line.map(|line| Placed {
            path: target,
            line: line.to_string(),
            column: position.column.map(|column| column.to_string()),
        }),
    };
    let positioned = match &placed {
        Some(placed) => std::iter::once(placed.path)
            .chain([placed.line.as_str()])
            .chain(placed.column.as_deref())
            .collect::<Vec<_>>()
            .join(":"),
        None => target.to_owned(),
    };
    match editor.launch_style {
        LaunchStyle::DirectPath => vec![positioned],
        LaunchStyle::Goto => {
            // An existing folder wins over a position: `build:2026` is a
            // legal folder name. A new window keeps the user's last one.
            if is_directory {
                return vec!["--new-window".to_owned(), target.to_owned()];
            }
            // VS Code splits every numeric colon segment, even in the name.
            if position.is_some() && target.split(':').any(is_js_number) {
                return vec![target.to_owned()];
            }
            match placed {
                Some(_) => vec!["--goto".to_owned(), positioned],
                None => vec![target.to_owned()],
            }
        }
        LaunchStyle::LineColumn => {
            let Some(placed) = placed else {
                return vec![target.to_owned()];
            };
            // Only a positioned file gets the root: a folder would open as a
            // second project.
            let mut args: Vec<String> = project_root.map(str::to_owned).into_iter().collect();
            args.extend(["--line".to_owned(), placed.line]);
            if let Some(column) = placed.column {
                // JetBrains IDEs count columns from 0, targets from 1.
                let column = column.parse::<u64>().unwrap_or(0).saturating_sub(1);
                args.extend(["--column".to_owned(), column.to_string()]);
            }
            args.push(placed.path.to_owned());
            args
        }
    }
}

/// Whether there is a file `path`, or it cannot be told. Windows refuses a
/// name no file can have, such as one with a position after it.
fn may_exist(path: &str) -> bool {
    Path::new(path)
        .try_exists()
        .unwrap_or_else(|error| error.kind() != std::io::ErrorKind::InvalidFilename)
}

/// What to start for `input` on `host` (`resolveEditorLaunch`).
fn plan(input: LaunchEditorInput, host: &Host) -> Result<Launch, LaunchError> {
    let Some(editor) = editor::find(&input.editor) else {
        return Err(LaunchError::UnknownEditor {
            editor: input.editor,
        });
    };
    let target = input.cwd;
    // No Windows path holds one, and each ends an argument of a script or of
    // Explorer.
    if host.os == Os::Windows && target.contains(['"', '\r', '\n']) {
        return Err(LaunchError::UnsupportedTarget {
            editor: editor.id.to_owned(),
        });
    }
    let mut position = input.position;
    if editor.id == "zed"
        && let Some(line) = position.and_then(|position| position.line)
    {
        // Zed reads an existing path before a position, so a spelling that
        // could be either stays as written.
        let column = position
            .and_then(|position| position.column)
            .map(|column| format!(":{column}"))
            .unwrap_or_default();
        let spelled = format!("{target}:{line}{column}");
        if NUMBER_SEGMENT.is_match(&target) || may_exist(&spelled) {
            position = Some(Position::default());
        }
    }
    if let Some(commands) = editor.commands {
        let Some(resolved) = resolve_command(editor, host) else {
            return Err(LaunchError::CommandNotFound {
                editor: editor.id.to_owned(),
                command: commands[0].to_owned(),
            });
        };
        let is_directory = editor.launch_style == LaunchStyle::Goto && Path::new(&target).is_dir();
        let mut args = resolved.base_args;
        args.extend(editor_args(
            editor,
            &target,
            is_directory,
            input.project_root.as_deref(),
            position,
        ));
        return Ok(Launch {
            editor: editor.id,
            target,
            command: resolved.command,
            args,
            wait: false,
            verbatim: false,
        });
    }
    let unsupported = || LaunchError::UnsupportedEditor {
        editor: editor.id.to_owned(),
    };
    if editor.id != FILE_MANAGER {
        return Err(unsupported());
    }
    let command = file_manager_command(host).ok_or_else(unsupported)?;
    let reveal = input.reveal == Some(true);
    // Explorer opens a folder of its own in place of one that is not there.
    if (reveal || host.os == Os::Windows) && !may_exist(&target) {
        return Err(LaunchError::RevealTargetMissing {
            editor: editor.id.to_owned(),
            target,
        });
    }
    if host.os == Os::Windows {
        let replaced = windows::explorer_is_replaced();
        return Ok(windows::file_manager(target, reveal, replaced, host));
    }
    if !reveal {
        return Ok(Launch {
            editor: editor.id,
            args: vec![target.clone()],
            target,
            command: command.to_owned(),
            wait: false,
            verbatim: false,
        });
    }
    if host.os == Os::Mac {
        // `open -R` says Finder could not show it only through its exit
        // status.
        return Ok(Launch {
            editor: editor.id,
            args: vec!["-R".to_owned(), target.clone()],
            target,
            command: "open".to_owned(),
            wait: true,
            verbatim: false,
        });
    }
    let parent = Path::new(&target)
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .unwrap_or_else(|| target.clone());
    Ok(Launch {
        editor: editor.id,
        target,
        command: command.to_owned(),
        args: vec![parent],
        wait: false,
        verbatim: false,
    })
}

/// How long a launch that is waited for, `open -R`, may take before it is
/// stopped and reported as failed, so a stalled Finder does not hold the
/// request and its worker for good.
const WAITED_LAUNCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Waits for `child` up to `timeout`; when it runs longer, stops and reaps
/// it and answers `None`.
fn wait_bounded(
    child: &mut std::process::Child,
    timeout: std::time::Duration,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Starts `launch`, detached unless it must be waited for
/// (`launchEditorProcess`).
fn run(launch: &Launch, host: &Host) -> Result<(), LaunchError> {
    // A command named on `PATH` runs from where the lookup found it, as
    // the spawn's own lookup reads the server's `PATH`, not the login
    // shell's.
    let Some(program) = programs::find(&launch.command, &host.env) else {
        return Err(LaunchError::CommandNotFound {
            editor: launch.editor.to_owned(),
            command: launch.command.clone(),
        });
    };
    let failed = |why: String| LaunchError::EditorSpawn {
        command: launch.command.clone(),
        args: launch.args.clone(),
        cause: Box::new(json!({ "name": "Error", "message": why })),
        editor: launch.editor.to_owned(),
        target: launch.target.clone(),
    };
    let mut command = Command::new(program);
    platform::arguments(&mut command, launch);
    command
        .env_clear()
        // Inherited, it would make an Electron editor run as Node and exit.
        .envs(
            host.env
                .iter()
                .filter(|(name, _)| name.as_str() != "ELECTRON_RUN_AS_NODE"),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Its own process group, so stopping the server leaves it open.
    platform::own_group(&mut command);
    if launch.wait {
        let mut child = command.spawn().map_err(|error| failed(error.to_string()))?;
        let status = wait_bounded(&mut child, WAITED_LAUNCH_TIMEOUT)
            .map_err(|error| failed(error.to_string()))?
            .ok_or_else(|| {
                failed(format!(
                    "{} did not finish within {} seconds",
                    launch.command,
                    WAITED_LAUNCH_TIMEOUT.as_secs()
                ))
            })?;
        if !status.success() {
            let code = status
                .code()
                .map_or_else(|| "a signal".to_owned(), |code| code.to_string());
            return Err(failed(format!(
                "{} exited with status {code}",
                launch.command
            )));
        }
        return Ok(());
    }
    let mut child = command.spawn().map_err(|error| failed(error.to_string()))?;
    // Reaped when it ends, so it leaves no zombie behind.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(unix)]
mod platform {
    use std::os::unix::process::CommandExt as _;
    use std::process::Command;

    pub(super) fn arguments(command: &mut Command, launch: &super::Launch) {
        command.args(&launch.args);
    }

    pub(super) fn own_group(command: &mut Command) {
        command.process_group(0);
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::process::CommandExt as _;
    use std::process::Command;

    /// `CREATE_NEW_PROCESS_GROUP`.
    const NEW_GROUP: u32 = 0x0000_0200;
    /// `CREATE_NO_WINDOW`: an editor's `.cmd` would open a console window.
    const NO_WINDOW: u32 = 0x0800_0000;

    pub(super) fn arguments(command: &mut Command, launch: &super::Launch) {
        for argument in &launch.args {
            if launch.verbatim {
                command.raw_arg(argument);
            } else {
                command.arg(argument);
            }
        }
    }

    pub(super) fn own_group(command: &mut Command) {
        command.creation_flags(NEW_GROUP | NO_WINDOW);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waited_launch_that_stalls_is_stopped_at_the_timeout() {
        // It runs far longer than the test waits.
        let mut stalls = if cfg!(windows) {
            let mut ping = Command::new("ping");
            ping.args(["-n", "600", "127.0.0.1"]);
            ping
        } else {
            let mut sleep = Command::new("sleep");
            sleep.arg("600");
            sleep
        };
        let mut child = stalls.stdout(Stdio::null()).spawn().unwrap();
        let started = std::time::Instant::now();
        let status = wait_bounded(&mut child, std::time::Duration::from_millis(100)).unwrap();
        assert_eq!(status, None);
        assert!(started.elapsed() < crate::PATIENCE);
        // Reaped: nothing is left to wait for.
        assert!(child.try_wait().unwrap().is_some());

        let mut ends = Command::new(if cfg!(windows) { "hostname" } else { "true" });
        let mut child = ends.stdout(Stdio::null()).spawn().unwrap();
        let status = wait_bounded(&mut child, crate::PATIENCE).unwrap();
        assert!(status.is_some_and(|status| status.success()));
    }

    fn host(os: Os, path: &Path) -> Host {
        Host {
            os,
            env: HashMap::from([("PATH".to_owned(), path.display().to_string())]),
            applications: path.join("no-applications"),
        }
    }

    /// The program `name` in `dir`, as a command names it: Windows runs a
    /// file by its extension, which a command leaves out.
    fn executable(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        for name in &programs::file_names(name)[..1] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        path
    }

    fn command(id: &str, host: &Host) -> PathBuf {
        let resolved = resolve_command(editor::find(id).unwrap(), host).unwrap();
        PathBuf::from(resolved.command)
    }

    fn args(id: &str, target: &str, root: Option<&str>, position: Option<Position>) -> Vec<String> {
        editor_args(editor::find(id).unwrap(), target, false, root, position)
    }

    fn at(line: u32, column: Option<u32>) -> Option<Position> {
        Some(Position {
            line: Some(line),
            column,
        })
    }

    #[test]
    fn each_launch_style_places_the_cursor_its_own_way() {
        assert_eq!(
            args("zed", "/a/b.rs", None, at(4, Some(2))),
            ["/a/b.rs:4:2"]
        );
        assert_eq!(
            args("vscode", "/a/b.rs", None, at(4, None)),
            ["--goto", "/a/b.rs:4"]
        );
        assert_eq!(
            args("idea", "/a/b.rs", Some("/a"), at(4, Some(3))),
            ["/a", "--line", "4", "--column", "2", "/a/b.rs"]
        );
    }

    #[test]
    fn without_a_position_the_target_s_own_suffix_is_read() {
        assert_eq!(
            args("vscode", "/a/b.rs:7:1", None, None),
            ["--goto", "/a/b.rs:7:1"]
        );
        assert_eq!(
            args("idea", "/a/b.rs:7", Some("/a"), None),
            ["/a", "--line", "7", "/a/b.rs"]
        );
        assert_eq!(args("vscode", "/a/b.rs", None, None), ["/a/b.rs"]);
    }

    #[test]
    fn position_patterns_preserve_path_colons_and_written_digits() {
        let target = r"C:\work\file.rs:007:02";
        let parsed = parse_target(target).map(|placed| (placed.path, placed.line, placed.column));
        assert_eq!(
            parsed,
            Some((r"C:\work\file.rs", "007".into(), Some("02".into())))
        );
        assert!(parse_target(":7").is_none());

        assert!(NUMBER_SEGMENT.is_match("/work/notes:42:part.txt"));
        assert!(!NUMBER_SEGMENT.is_match("/work/notes:42x"));
    }

    #[test]
    fn an_empty_position_opens_the_exact_path() {
        let empty = Some(Position::default());
        assert_eq!(args("zed", "/a/b.rs:7", None, empty), ["/a/b.rs:7"]);
        // With no line, a JetBrains IDE gets no project root either.
        assert_eq!(args("idea", "/a/b.rs:7", Some("/a"), empty), ["/a/b.rs:7"]);
    }

    #[test]
    fn vs_code_keeps_a_name_with_a_number_between_colons_as_it_is() {
        assert_eq!(
            args("vscode", "/a/notes:12:b.rs", None, at(3, None)),
            ["/a/notes:12:b.rs"]
        );
    }

    #[test]
    fn a_folder_opens_in_a_new_vs_code_window() {
        let vscode = editor::find("vscode").unwrap();
        assert_eq!(
            editor_args(vscode, "/a", true, None, at(3, None)),
            ["--new-window", "/a"]
        );
    }

    #[test]
    fn javascript_number_rules_decide_a_numeric_segment() {
        for number in ["", " ", "12", "0x1f", "1e3", "-4", "Infinity", "1."] {
            assert!(is_js_number(number), "{number:?}");
        }
        for not_number in ["b.rs", "inf", "NaN", "0x", "--1", "1_000"] {
            assert!(!is_js_number(not_number), "{not_number:?}");
        }
    }

    #[test]
    fn an_editor_is_available_when_its_command_is_on_path() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "code");
        executable(dir.path(), "zeditor");
        let host = host(Os::Other, dir.path());
        // Zed's second command counts too; no file manager on this system.
        assert_eq!(available(&host), ["vscode", "zed"]);
        assert_eq!(
            resolve_command(editor::find("cursor").unwrap(), &host),
            None
        );
    }

    #[test]
    fn a_file_that_cannot_run_is_not_a_command() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("code"), "").unwrap();
        assert!(available(&host(Os::Other, dir.path())).is_empty());
    }

    #[test]
    fn cursor_keeps_its_base_arguments() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "cursor");
        let resolved = resolve_command(editor::find("cursor").unwrap(), &host(Os::Mac, dir.path()));
        assert_eq!(
            resolved,
            Some(Resolved {
                command: "cursor".to_owned(),
                base_args: vec!["--classic".to_owned()],
            })
        );
    }

    #[test]
    fn on_macos_an_app_bundle_stands_in_for_a_missing_command() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = host(Os::Mac, &dir.path().join("empty"));
        host.applications = dir.path().join("Applications");
        let code = executable(
            &host.applications,
            "Visual Studio Code.app/Contents/Resources/app/bin/code",
        );
        let idea = executable(
            &host.applications,
            "IntelliJ IDEA CE 2025.3.app/Contents/MacOS/idea",
        );
        executable(
            &host.applications,
            "Kiro.app/Contents/Resources/app/bin/kiro",
        );
        assert_eq!(command("vscode", &host), code);
        assert_eq!(command("idea", &host), idea);
        // Kiro's bundled command takes no `ide`.
        let kiro = resolve_command(editor::find("kiro").unwrap(), &host).unwrap();
        assert!(kiro.base_args.is_empty());
    }

    #[test]
    fn on_macos_zed_s_bundle_wins_over_a_zed_on_path() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "zed");
        let mut host = host(Os::Mac, dir.path());
        host.applications = dir.path().join("Applications");
        let cli = executable(&host.applications, "Zed.app/Contents/MacOS/cli");
        assert_eq!(command("zed", &host), cli);
        std::fs::remove_dir_all(&host.applications).unwrap();
        assert_eq!(command("zed", &host), Path::new("zed"));
    }

    #[test]
    fn toolbox_s_numbered_scripts_come_after_the_usual_one() {
        let systems = [
            (
                Os::Mac,
                "Library/Application Support/JetBrains/Toolbox/scripts",
                "",
            ),
            (Os::Windows, "JetBrains/Toolbox/scripts", ".cmd"),
        ];
        // A script without an extension is no program on Windows.
        for (os, scripts, suffix) in systems.into_iter().skip(usize::from(cfg!(windows))) {
            let dir = tempfile::tempdir().unwrap();
            let mut host = host(os, &dir.path().join("empty"));
            for folder in ["HOME", "LOCALAPPDATA"] {
                host.env
                    .insert(folder.to_owned(), dir.path().display().to_string());
            }
            let script =
                |name: &str| executable(&dir.path().join(scripts), &format!("{name}{suffix}"));
            script("goland12");
            let second = script("goland2");
            assert_eq!(command("goland", &host), second);
            let usual = script("goland");
            assert_eq!(command("goland", &host), usual);
        }
    }

    #[test]
    fn on_windows_an_installed_editor_is_found_off_path() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = host(Os::Windows, &dir.path().join("empty"));
        let folder = |name: &str| dir.path().join(name).display().to_string();
        host.env.insert("LOCALAPPDATA".to_owned(), folder("Local"));
        host.env
            .insert("ProgramFiles".to_owned(), folder("Program Files"));
        let install = |name: &str| executable(dir.path(), name);
        let code = install("Local/Programs/Microsoft VS Code/bin/code.cmd");
        let kiro = install("Local/Programs/Kiro/bin/kiro.cmd");
        let idea = install(
            "Program Files/JetBrains/IntelliJ IDEA Community Edition 2025.3/bin/idea64.exe",
        );
        assert_eq!(command("vscode", &host), code);
        assert_eq!(command("kiro", &host), kiro);
        assert_eq!(command("idea", &host), idea);
        assert_eq!(available(&host), ["kiro", "vscode", "idea"]);

        // The stable Zed is taken over a preview that is on `PATH`.
        let preview = dir.path().join("Zed Preview");
        executable(&preview, "zed");
        host.env
            .insert("PATH".to_owned(), preview.display().to_string());
        assert_eq!(command("zed", &host), Path::new("zed"));
        let zed = install("Local/Programs/Zed/bin/zed.exe");
        assert_eq!(command("zed", &host), zed);
    }

    #[test]
    fn the_file_manager_needs_a_linux_desktop_session() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "xdg-open");
        let mut host = host(Os::Linux, dir.path());
        assert!(!available(&host).contains(&FILE_MANAGER));
        assert_eq!(config(&host)["shellRevealInFileManager"], json!(null));
        host.env
            .insert("WAYLAND_DISPLAY".to_owned(), "wayland-0".to_owned());
        assert!(available(&host).contains(&FILE_MANAGER));
        assert_eq!(
            config(&host)["shellRevealInFileManagerKind"],
            json!("files")
        );
    }

    #[test]
    fn finder_shows_a_file_and_waits_to_hear_it_could() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "open");
        let host = host(Os::Mac, dir.path());
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, "").unwrap();
        let file = file.display().to_string();
        let input = |reveal, cwd: &str| LaunchEditorInput {
            cwd: cwd.to_owned(),
            editor: FILE_MANAGER.to_owned(),
            position: None,
            project_root: None,
            reveal,
        };
        let launch = plan(input(Some(true), &file), &host).unwrap();
        assert_eq!(
            (launch.args, launch.wait),
            (vec!["-R".to_owned(), file.clone()], true)
        );
        let launch = plan(input(None, &file), &host).unwrap();
        assert_eq!((launch.args, launch.wait), (vec![file], false));
        let missing = dir.path().join("gone").display().to_string();
        assert!(matches!(
            plan(input(Some(true), &missing), &host),
            Err(LaunchError::RevealTargetMissing { .. })
        ));
    }

    #[test]
    fn explorer_gets_only_what_is_there_and_no_quote() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "explorer");
        let host = host(Os::Windows, dir.path());
        assert_eq!(
            config(&host)["shellRevealInFileManagerKind"],
            json!("file-explorer")
        );
        let open = |cwd: &Path| {
            let input = LaunchEditorInput {
                cwd: cwd.display().to_string(),
                editor: FILE_MANAGER.to_owned(),
                position: None,
                project_root: None,
                reveal: None,
            };
            plan(input, &host)
        };
        assert!(open(dir.path()).is_ok());
        assert!(matches!(
            open(&dir.path().join("gone")),
            Err(LaunchError::RevealTargetMissing { .. })
        ));
        assert!(matches!(
            open(&dir.path().join("a\" /select,b")),
            Err(LaunchError::UnsupportedTarget { .. })
        ));
    }

    #[test]
    fn a_missing_or_unknown_editor_says_which() {
        let dir = tempfile::tempdir().unwrap();
        let host = host(Os::Other, dir.path());
        let input = |editor: &str| LaunchEditorInput {
            cwd: "/a/b.rs".to_owned(),
            editor: editor.to_owned(),
            position: None,
            project_root: None,
            reveal: None,
        };
        assert_eq!(
            plan(input("zed"), &host),
            Err(LaunchError::CommandNotFound {
                editor: "zed".to_owned(),
                command: "zed".to_owned(),
            })
        );
        assert_eq!(
            plan(input(FILE_MANAGER), &host),
            Err(LaunchError::UnsupportedEditor {
                editor: FILE_MANAGER.to_owned(),
            })
        );
        assert!(matches!(
            plan(input("notepad"), &host),
            Err(LaunchError::UnknownEditor { .. })
        ));
    }

    #[test]
    fn zed_opens_a_path_that_could_be_a_position_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "zeditor");
        let host = host(Os::Other, dir.path());
        let input = |cwd: &str| LaunchEditorInput {
            cwd: cwd.to_owned(),
            editor: "zed".to_owned(),
            position: at(3, None),
            project_root: None,
            reveal: None,
        };
        assert_eq!(plan(input("/a/b.rs"), &host).unwrap().args, ["/a/b.rs:3"]);
        assert_eq!(plan(input("/a/b.rs:2"), &host).unwrap().args, ["/a/b.rs:2"]);
    }

    #[test]
    fn a_payload_is_trimmed_and_its_home_expanded() {
        let mut host = host(Os::Other, Path::new("/nowhere"));
        host.env.insert("HOME".to_owned(), "/Users/me".to_owned());
        let input = decode(
            r#"{"cwd":" ~/a/b.rs ","editor":"zed","projectRoot":"~","position":{"line":2}}"#,
            &host,
        )
        .unwrap();
        assert_eq!(input.cwd, tern_server_paths::normalize("/Users/me/a/b.rs"));
        assert_eq!(input.project_root.as_deref(), Some("/Users/me"));
        for refused in [
            r#"{"cwd":"  ","editor":"zed"}"#,
            r#"{"cwd":"/a","editor":"zed","projectRoot":""}"#,
            r#"{"cwd":"/a","editor":"zed","position":{"line":0}}"#,
            r#"{"cwd":"/a","editor":"zed","position":{"column":-1}}"#,
            r#"{"editor":"zed"}"#,
        ] {
            assert_eq!(decode(refused, &host), None, "{refused}");
        }
    }

    #[test]
    fn a_launch_whose_command_went_away_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let host = host(Os::Other, dir.path());
        let launch = Launch {
            editor: "zed",
            target: "/a".to_owned(),
            command: "zeditor".to_owned(),
            args: Vec::new(),
            wait: false,
            verbatim: false,
        };
        assert_eq!(
            run(&launch, &host),
            Err(LaunchError::CommandNotFound {
                editor: "zed".to_owned(),
                command: "zeditor".to_owned(),
            })
        );
    }
}
