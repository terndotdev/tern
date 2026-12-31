//! Finding a program on `PATH`, and the environment one starts with, as
//! upstream's `packages/shared/src/shell.ts` reads them on each OS.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::PathBuf;

#[cfg(not(windows))]
mod posix;
#[cfg(any(windows, test))]
mod windows;

#[cfg(not(windows))]
use posix as platform;
#[cfg(windows)]
use windows as platform;

pub use platform::{file_names, runnable};

/// `resolveCommandPath`: `command` itself when it is the path of a program,
/// else the first program of its name on `environment`'s `PATH`. On Windows
/// the name may leave out its extension, which `PATHEXT` then gives.
/// Upstream keeps a miss for 30 seconds; tern looks again each time.
pub fn find(command: &str, environment: &HashMap<String, String>) -> Option<PathBuf> {
    platform::find(command, environment)
}

/// What to start `command` by, with `environment`. Windows looks a bare name
/// up as an `.exe` alone, so there it is the whole path of what [`find`]
/// finds, npm's `.cmd` among them; elsewhere the system looks it up itself.
/// `command` stays as it is when there is none, and starting it says so.
pub fn executable(command: &str, environment: &HashMap<String, String>) -> PathBuf {
    cfg!(windows)
        .then(|| find(command, environment))
        .flatten()
        .unwrap_or_else(|| PathBuf::from(command))
}

/// The `PATH` of `environment`, however its name is written.
fn path_value(environment: &HashMap<String, String>) -> &str {
    ["PATH", "Path", "path"]
        .iter()
        .find_map(|name| environment.get(*name))
        .map_or("", String::as_str)
}

/// The user's home folder in `environment`, as Node's `os.homedir` reads it:
/// `HOME`, and on Windows `USERPROFILE`.
pub fn home(environment: &HashMap<String, String>) -> Option<&str> {
    platform::home(environment)
}

/// Sets `name` in `environment`. Windows reads a name in any case, so there a
/// `Path` sets the `PATH` the environment has.
pub fn set(environment: &mut HashMap<String, String>, name: &str, value: String) {
    let known = cfg!(windows)
        .then(|| {
            environment
                .keys()
                .find(|known| known.eq_ignore_ascii_case(name))
                .cloned()
        })
        .flatten();
    environment.insert(known.unwrap_or_else(|| name.to_owned()), value);
}

/// This process's environment as the rest of the server reads it, with
/// `PATH` under that name, which Windows writes `Path`. A variable that is
/// not text is left out.
pub fn process_environment() -> HashMap<String, String> {
    let environment = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    #[cfg(windows)]
    let environment = windows::named(environment);
    environment
}

/// [`process_environment`] with the folders installers put programs in,
/// which one adds to the registry on Windows while the server runs with the
/// `PATH` it started with (`resolveWindowsEnvironment`). Elsewhere it goes to
/// the profile of the user's shell, which the server asks itself.
pub fn installed_environment() -> HashMap<String, String> {
    with_installed(process_environment())
}

/// `environment` with those folders after the ones on its own `PATH`, unless
/// [`keeps_own_path`].
pub fn with_installed(environment: HashMap<String, String>) -> HashMap<String, String> {
    #[cfg(windows)]
    if !keeps_own_path() {
        return windows::with_installed(environment, &windows::installed_paths());
    }
    environment
}

/// Whether the server looks for programs only on the `PATH` it was started
/// with, which `TERN_INSTALLED_PATH=off` asks for. A test cannot hide the
/// programs of the person who runs it otherwise: the registry and the login
/// shell name their folders whatever `PATH` and home the server is given.
pub fn keeps_own_path() -> bool {
    asks_for_own_path(std::env::var_os("TERN_INSTALLED_PATH").as_deref())
}

/// Any other value is as good as none.
fn asks_for_own_path(installed_path: Option<&OsStr>) -> bool {
    installed_path.is_some_and(|value| value == "off")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_off_keeps_the_path_the_server_was_given() {
        let asks = |value: &str| asks_for_own_path(Some(OsStr::new(value)));
        assert!(asks("off"));
        for other in ["", "on", "0", "OFF"] {
            assert!(!asks(other), "{other:?}");
        }
        assert!(!asks_for_own_path(None));
    }
}
