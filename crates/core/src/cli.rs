//! Helpers for the command-line tools features run on this Mac: whether a
//! chosen tool can run, why not, and what a failed run said.

use std::path::Path;

/// Why a chosen CLI cannot run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    Missing,
    NotExecutable,
    /// What running it said.
    Failed(String),
}

/// Whether `path` is a file this user can run.
pub fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && platform::runs(path, &meta))
}

#[cfg(unix)]
mod platform {
    use std::os::unix::fs::PermissionsExt as _;

    /// An execute bit is set.
    pub(super) fn runs(_path: &std::path::Path, meta: &std::fs::Metadata) -> bool {
        meta.permissions().mode() & 0o111 != 0
    }
}

#[cfg(windows)]
mod platform {
    /// Windows runs a file by its extension, from `PATHEXT`.
    pub(super) fn runs(path: &std::path::Path, _meta: &std::fs::Metadata) -> bool {
        super::runs_by_extension(path, std::env::var_os("PATHEXT").as_deref())
    }
}

/// Whether Windows runs `path` by its extension: one of `pathext`'s
/// (`.COM;.EXE;.BAT;.CMD` when it is unset), in any case.
pub fn runs_by_extension(path: &Path, pathext: Option<&std::ffi::OsStr>) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    let list = pathext
        .and_then(|list| list.to_str())
        .filter(|list| !list.trim().is_empty())
        .unwrap_or(DEFAULT_PATHEXT);
    list.split(';').any(|known| {
        known
            .trim()
            .strip_prefix('.')
            .is_some_and(|known| known.eq_ignore_ascii_case(extension))
    })
}

/// What `PATHEXT` holds on Windows when nothing changed it, less the script
/// hosts tern does not start.
pub const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// What a failed command said, from its error output or else its output.
pub fn error_text(stderr: &[u8], stdout: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    let text = if stderr.trim().is_empty() {
        String::from_utf8_lossy(stdout)
    } else {
        stderr
    };
    text.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn windows_runs_a_file_by_an_extension_from_pathext_in_any_case() {
        let list = Some(OsStr::new(".COM;.EXE;.BAT;.CMD;.PS1"));
        assert!(runs_by_extension(
            Path::new(r"C:\Program Files\nodejs\node.exe"),
            list
        ));
        assert!(runs_by_extension(
            Path::new(r"C:\Users\Jo\AppData\Roaming\npm\codex.CMD"),
            list
        ));
        assert!(runs_by_extension(Path::new("script.ps1"), list));
        assert!(!runs_by_extension(Path::new("notes.txt"), list));
        assert!(!runs_by_extension(Path::new("node"), list));
    }

    #[test]
    fn windows_falls_back_to_its_default_list_when_pathext_is_unset_or_empty() {
        for list in [None, Some(OsStr::new("")), Some(OsStr::new("  "))] {
            assert!(runs_by_extension(Path::new("tool.exe"), list));
            assert!(runs_by_extension(Path::new("tool.cmd"), list));
            assert!(!runs_by_extension(Path::new("tool.ps1"), list));
        }
    }
}
