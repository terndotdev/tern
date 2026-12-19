//! Which `claude` an instance runs when the user set no path: the one on `PATH`, else the one
//! Anthropic's installer (`https://claude.ai/install.sh`, `install.ps1`) puts in the home folder.
//! That installer links `~/.local/bin/claude` (`%USERPROFILE%\.local\bin\claude.exe` on
//! Windows), which the login shell of an app started from the Dock or a desktop menu often
//! leaves off `PATH`.

use std::path::{Path, PathBuf};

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

/// Whether an instance that runs `binary` would run another `claude` if it looked again: it
/// was left to the lookup, found none, and the installer's is under `home` now.
pub fn installed_since(binary: &str, home: &str) -> bool {
    binary == DEFAULT && native_install(home).is_some_and(|native| runnable(&native))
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
    fn only_a_default_binary_finds_a_later_install() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().to_str().unwrap();
        assert!(!installed_since(DEFAULT, home));

        let native = native_install(home).unwrap();
        std::fs::create_dir_all(native.parent().unwrap()).unwrap();
        std::fs::write(&native, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert!(!installed_since(DEFAULT, home), "not runnable yet");
            std::fs::set_permissions(&native, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(installed_since(DEFAULT, home));
        // A path the user set, or the installer's already found, never moves.
        assert!(!installed_since("/opt/tools/claude", home));
        assert!(!installed_since(&native.display().to_string(), home));
    }
}
