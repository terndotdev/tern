//! Helpers for the command-line tools features run on this computer: where to
//! look for one, whether a chosen tool can run, why not, and what a failed run
//! said.

use std::path::{Path, PathBuf};

/// Why a chosen CLI cannot run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    Missing,
    NotExecutable,
    /// What running it said.
    Failed(String),
}

/// The places to look for the tool `name`, in the order to try them: the path
/// the user chose, each folder on `path` (a `PATH`), then the `known` places
/// installers put it. A place named twice is tried once.
pub fn candidates(
    name: &str,
    chosen: Option<&str>,
    path: Option<&str>,
    home: Option<&Path>,
    known: impl IntoIterator<Item = PathBuf>,
) -> Vec<PathBuf> {
    let names = platform::program_names(name);
    // An empty or relative entry means the working folder, which is no place
    // to look for a tool.
    let on_path = std::env::split_paths(path.unwrap_or_default())
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| {
            let places: Vec<PathBuf> = names.iter().map(|name| folder.join(name)).collect();
            places
        });
    let mut candidates: Vec<PathBuf> = Vec::new();
    for candidate in chosen
        .and_then(|chosen| chosen_path(chosen, home))
        .into_iter()
        .chain(on_path)
        .chain(known)
    {
        if !candidates
            .iter()
            .any(|known| platform::same_place(known, &candidate))
        {
            candidates.push(candidate);
        }
    }
    candidates
}

/// The path a typed setting names, its `~/` read as the home folder, or `None`
/// when nothing is typed.
pub fn chosen_path(typed: &str, home: Option<&Path>) -> Option<PathBuf> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    let under_home = typed
        .strip_prefix('~')
        .and_then(|rest| rest.strip_prefix(platform::SEPARATORS));
    Some(match (under_home, home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(typed),
    })
}

/// Whether `path` is a file this user can run.
pub fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && platform::runs(path, &meta))
}

#[cfg(unix)]
mod platform {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    /// What can follow `~` in a typed path.
    pub(super) const SEPARATORS: &[char] = &['/'];

    /// An execute bit is set.
    pub(super) fn runs(_path: &Path, meta: &std::fs::Metadata) -> bool {
        meta.permissions().mode() & 0o111 != 0
    }

    /// The files the tool `name` can be.
    pub(super) fn program_names(name: &str) -> Vec<String> {
        vec![name.to_owned()]
    }

    pub(super) fn same_place(a: &Path, b: &Path) -> bool {
        a == b
    }
}

#[cfg(windows)]
mod platform {
    use std::path::{Path, PathBuf};

    /// What can follow `~` in a typed path.
    pub(super) const SEPARATORS: &[char] = &['/', '\\'];

    /// Windows runs a file by its extension, from `PATHEXT`.
    pub(super) fn runs(path: &Path, _meta: &std::fs::Metadata) -> bool {
        super::runs_by_extension(path, std::env::var_os("PATHEXT").as_deref())
    }

    /// The files the tool `name` can be.
    pub(super) fn program_names(name: &str) -> Vec<String> {
        super::names_by_extension(name, std::env::var_os("PATHEXT").as_deref())
    }

    /// Windows reads a path the same in any case.
    pub(super) fn same_place(a: &Path, b: &Path) -> bool {
        let folded = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
        a == b || folded(a) == folded(b)
    }
}

/// Whether Windows runs `path` by its extension: one of `pathext`'s
/// (`.COM;.EXE;.BAT;.CMD` when it is unset), in any case.
pub fn runs_by_extension(path: &Path, pathext: Option<&std::ffi::OsStr>) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    extensions(pathext).any(|known| known.eq_ignore_ascii_case(extension))
}

/// The files Windows can mean by the program `name`, in the order it tries
/// them: `name` with each extension of `pathext` that starts a program, and
/// not a script host's.
pub fn names_by_extension(name: &str, pathext: Option<&std::ffi::OsStr>) -> Vec<String> {
    let programs: Vec<&str> = extensions(None).collect();
    extensions(pathext)
        .filter(|extension| {
            programs
                .iter()
                .any(|program| program.eq_ignore_ascii_case(extension))
        })
        .map(|extension| format!("{name}.{}", extension.to_ascii_lowercase()))
        .collect()
}

/// The extensions `pathext` lists, without their dots.
fn extensions(pathext: Option<&std::ffi::OsStr>) -> impl Iterator<Item = &str> {
    pathext
        .and_then(|list| list.to_str())
        .filter(|list| !list.trim().is_empty())
        .unwrap_or(DEFAULT_PATHEXT)
        .split(';')
        .filter_map(|extension| extension.trim().strip_prefix('.'))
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

    #[test]
    fn windows_finds_a_program_by_the_extensions_that_start_one() {
        assert_eq!(
            names_by_extension("node", Some(OsStr::new(".EXE;.CMD;.VBS;.JS;.PS1"))),
            ["node.exe", "node.cmd"]
        );
        assert_eq!(
            names_by_extension("node", None),
            ["node.com", "node.exe", "node.bat", "node.cmd"]
        );
    }

    // Not on Windows: `a_windows_path_is_read_with_its_drives_spaces_and_any_case` covers it.
    #[cfg(unix)]
    #[test]
    fn a_tool_is_looked_for_where_the_user_chose_then_on_path_then_in_known_places() {
        let home = Path::new("/home/jo");
        assert_eq!(
            candidates(
                "tool",
                Some(" ~/my bin/tool "),
                Some("/usr/bin::relative:/opt/도구:/usr/bin"),
                Some(home),
                ["/opt/도구/tool", "/usr/local/bin/tool"].map(PathBuf::from),
            ),
            [
                "/home/jo/my bin/tool",
                "/usr/bin/tool",
                "/opt/도구/tool",
                "/usr/local/bin/tool",
            ]
            .map(PathBuf::from)
        );
        assert!(candidates("tool", Some("  "), None, None, []).is_empty());
        // Without a home, `~` stays as typed.
        assert_eq!(chosen_path("~/tool", None), Some("~/tool".into()));
    }

    // Not on macOS, Linux: `a_tool_is_looked_for_where_the_user_chose_then_on_path_then_in_known_places` covers it.
    #[cfg(windows)]
    #[test]
    fn a_windows_path_is_read_with_its_drives_spaces_and_any_case() {
        let home = Path::new(r"C:\Users\김 조");
        let found = candidates(
            "tool",
            Some(r"~\my bin\tool.exe"),
            // A quoted entry holds a semicolon, a relative one and one with no
            // drive are left out, and the same folder in another case is one.
            Some(
                r#"C:\Program Files\Tool;;relative;\rooted;"D:\a;b";c:\program files\TOOL\;E:\도구"#,
            ),
            Some(home),
            [PathBuf::from(r"c:/Program Files/tool/TOOL.EXE")],
        );
        let found: Vec<&Path> = found
            .iter()
            .map(PathBuf::as_path)
            .filter(|path| path.extension().is_some_and(|extension| extension == "exe"))
            .collect();
        assert_eq!(
            found,
            [
                r"C:\Users\김 조\my bin\tool.exe",
                r"C:\Program Files\Tool\tool.exe",
                r"D:\a;b\tool.exe",
                r"E:\도구\tool.exe",
            ]
            .map(Path::new)
        );
        assert_eq!(
            chosen_path("~/tool.exe", Some(home)),
            Some(home.join("tool.exe"))
        );
    }
}
