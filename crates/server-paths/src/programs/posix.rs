//! Programs on macOS and Linux.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::path_value;

/// An explicit path when it is an executable file, else the first executable
/// match on `PATH`. An empty component of a `PATH` that is not empty is the
/// working directory.
pub fn find(command: &str, environment: &HashMap<String, String>) -> Option<PathBuf> {
    if command.contains('/') {
        let path = PathBuf::from(command);
        return runnable(&path).then_some(path);
    }
    let path = path_value(environment);
    if path.is_empty() {
        return None;
    }
    // `anchorsCwd`: a match through an empty component is made absolute, a
    // literal "." is not.
    let anchors_cwd = path
        .split(':')
        .find(|entry| entry.is_empty() || *entry == ".")
        == Some("");
    let mut seen: Vec<&str> = Vec::new();
    for entry in path.split(':') {
        let entry = if entry.is_empty() { "." } else { entry };
        if seen.contains(&entry) {
            continue;
        }
        seen.push(entry);
        let candidate = if anchors_cwd && entry == "." {
            std::env::current_dir().ok()?.join(command)
        } else {
            Path::new(entry).join(command)
        };
        if runnable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Whether `path` is a file, its links followed, that this process may run
/// (`access(X_OK)`).
pub fn runnable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
        && nix::unistd::access(path, nix::unistd::AccessFlags::X_OK).is_ok()
}

/// See [`super::home`].
pub fn home(environment: &HashMap<String, String>) -> Option<&str> {
    environment.get("HOME").map(String::as_str)
}

/// The files a program called `name` can be.
pub fn file_names(name: &str) -> Vec<String> {
    vec![name.to_owned()]
}
