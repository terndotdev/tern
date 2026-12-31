//! Which `claude` an instance runs when the user set no path: the one on `PATH`, else the one
//! Anthropic's installer (`https://claude.ai/install.sh`, `install.ps1`) puts in the home folder.
//! That installer links `~/.local/bin/claude` (`%USERPROFILE%\.local\bin\claude.exe` on
//! Windows), which the login shell of an app started from the Dock or a desktop menu often
//! leaves off `PATH`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tern_server_paths::programs;

/// What `binaryPath` runs when the user set none, or set the bare name.
pub const DEFAULT: &str = "claude";

/// The names a `claude` on `PATH` goes by: Anthropic's installer, Homebrew and npm.
#[cfg(windows)]
const ON_PATH: &[&str] = &["claude.exe", "claude.cmd"];
#[cfg(not(windows))]
const ON_PATH: &[&str] = &["claude"];

/// The launcher Anthropic's installer puts under `~/.local/bin`.
#[cfg(windows)]
const NATIVE: &str = "claude.exe";
#[cfg(not(windows))]
const NATIVE: &str = "claude";

/// Whether `binary` is what the user leaves to the lookup.
pub fn is_default(binary: &str) -> bool {
    binary.is_empty() || binary == DEFAULT
}

/// Where Anthropic's installer puts `claude` under `home`, `None` without a home.
pub fn native_install(home: &str) -> Option<PathBuf> {
    (!home.is_empty()).then(|| Path::new(home).join(".local").join("bin").join(NATIVE))
}

/// The `claude` to run when the user set none: [`DEFAULT`] while one is on `path`, else the
/// installer's under `home` when `runnable` says it can run, else [`DEFAULT`], whose check then
/// says it is missing.
pub fn lookup(path: Option<&str>, home: &str, runnable: impl Fn(&Path) -> bool) -> String {
    let on_path = path
        .into_iter()
        .flat_map(std::env::split_paths)
        .filter(|directory| directory.is_absolute())
        .any(|directory| ON_PATH.iter().any(|name| runnable(&directory.join(name))));
    if on_path {
        return DEFAULT.to_owned();
    }
    native_install(home)
        .filter(|native| runnable(native))
        .map_or_else(|| DEFAULT.to_owned(), |native| native.display().to_string())
}

/// `binary` as the Claude Agent SDK can start it with `environment`
/// (`resolveClaudeSdkExecutablePath`). On Windows the SDK looks nothing up on `PATH` and runs no
/// script, so there it is the whole path of the program `binary` names, behind the launcher npm
/// or WinGet put on `PATH`. A `binary` that names none stays, and its check says it is missing.
pub fn executable(binary: String, environment: &HashMap<String, String>) -> String {
    if !cfg!(windows) {
        return binary;
    }
    let Some(found) = programs::find(&binary, environment) else {
        return binary;
    };
    let is_script = found.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    });
    let program = if is_script {
        behind_launcher(&found, Path::is_file).unwrap_or_else(|| {
            tracing::warn!(
                launcher = %found.display(),
                "no Claude Code program is beside its launcher, which the Claude Agent SDK cannot run"
            );
            found
        })
    } else {
        found
    };
    program.display().to_string()
}

/// The program the launcher script `launcher` starts: in npm's package beside it, or in WinGet's
/// `Packages` beside its `Links`.
fn behind_launcher(launcher: &Path, is_file: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let folder = launcher.parent()?;
    let npm = ["node_modules", "@anthropic-ai", "claude-code", "bin"];
    let winget = [
        "Packages",
        "Anthropic.ClaudeCode_Microsoft.Winget.Source_8wekyb3d8bbwe",
    ];
    [
        Some(folder.join(PathBuf::from_iter(npm))),
        folder
            .parent()
            .map(|root| root.join(PathBuf::from_iter(winget))),
    ]
    .into_iter()
    .flatten()
    .map(|folder| folder.join("claude.exe"))
    .find(|program| is_file(program))
}

/// Whether an instance that runs `binary` would run another `claude` if it looked again: it
/// was left to the lookup, found none, and the installer's is under `home` now, or on Windows
/// [`executable`] finds one in `environment` now.
pub fn installed_since(binary: &str, home: &str, environment: &HashMap<String, String>) -> bool {
    let installed =
        binary == DEFAULT && native_install(home).is_some_and(|native| runnable(&native));
    installed || executable(binary.to_owned(), environment) != binary
}

/// Whether `path` is a file this user can run.
pub fn runnable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[&str]) -> String {
        std::env::join_paths(list).unwrap().into_string().unwrap()
    }

    #[test]
    fn a_claude_on_path_wins_over_the_installers() {
        let home = if cfg!(windows) {
            r"C:\Users\me"
        } else {
            "/home/me"
        };
        let native = native_install(home).unwrap();
        let bin = if cfg!(windows) { r"C:\bin" } else { "/opt/bin" };
        let on_path = Path::new(bin).join(ON_PATH[0]);
        let path = paths(&[bin]);

        let both = |candidate: &Path| candidate == on_path || candidate == native;
        assert_eq!(lookup(Some(&path), home, both), DEFAULT);

        let only_native = |candidate: &Path| candidate == native;
        assert_eq!(
            lookup(Some(&path), home, only_native),
            native.display().to_string()
        );
        assert_eq!(
            lookup(None, home, only_native),
            native.display().to_string()
        );

        assert_eq!(lookup(Some(&path), home, |_| false), DEFAULT);
        // Without a home there is no installer's to find.
        assert_eq!(lookup(None, "", |_| true), DEFAULT);
    }

    #[test]
    fn a_relative_path_entry_is_not_looked_in() {
        let home = if cfg!(windows) {
            r"C:\Users\me"
        } else {
            "/home/me"
        };
        let path = paths(&["bin"]);
        let relative = Path::new("bin").join(ON_PATH[0]);
        assert_eq!(
            lookup(Some(&path), home, |candidate| candidate == relative),
            DEFAULT
        );
    }

    #[test]
    fn a_launcher_script_gives_way_to_the_program_it_starts() {
        let root = Path::new(if cfg!(windows) { r"C:\me" } else { "/me" });
        let npm = root.join("npm/node_modules/@anthropic-ai/claude-code/bin/claude.exe");
        let launcher = root.join("npm").join("claude.cmd");
        assert_eq!(
            behind_launcher(&launcher, |path| path == npm),
            Some(npm.clone())
        );
        let winget = root.join(
            "WinGet/Packages/Anthropic.ClaudeCode_Microsoft.Winget.Source_8wekyb3d8bbwe/claude.exe",
        );
        let link = root.join("WinGet").join("Links").join("claude.cmd");
        assert_eq!(
            behind_launcher(&link, |path| path == winget),
            Some(winget.clone())
        );
        assert_eq!(behind_launcher(&launcher, |path| path == winget), None);
    }

    /// The Claude Agent SDK starts only a program by its whole path on Windows.
    // Not on macOS, Linux: the SDK finds a program by its name there.
    #[cfg(windows)]
    #[test]
    fn the_sdk_gets_the_whole_path_of_the_program_on_path() {
        let scratch = tempfile::tempdir().unwrap();
        let program = scratch
            .path()
            .join(r"node_modules\@anthropic-ai\claude-code\bin\claude.exe");
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        let launcher = scratch.path().join("claude.cmd");
        std::fs::write(&launcher, "").unwrap();
        let environment =
            HashMap::from([("PATH".to_owned(), scratch.path().display().to_string())]);
        assert!(installed_since(DEFAULT, "", &environment));
        let found = || executable(DEFAULT.to_owned(), &environment);
        assert_eq!(found(), launcher.display().to_string());
        std::fs::write(&program, "").unwrap();
        assert_eq!(found(), program.display().to_string());
        assert_eq!(executable(DEFAULT.to_owned(), &HashMap::new()), DEFAULT);
    }

    #[test]
    fn only_a_default_binary_finds_a_later_install() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().to_str().unwrap();
        let installed_since = |binary: &str| installed_since(binary, home, &HashMap::new());
        assert!(!installed_since(DEFAULT));

        let native = native_install(home).unwrap();
        std::fs::create_dir_all(native.parent().unwrap()).unwrap();
        std::fs::write(&native, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert!(!installed_since(DEFAULT), "not runnable yet");
            std::fs::set_permissions(&native, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(installed_since(DEFAULT));
        // A path the user set, or the installer's already found, never moves.
        assert!(!installed_since("/opt/tools/claude"));
        assert!(!installed_since(&native.display().to_string()));
    }
}
