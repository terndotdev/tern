//! Paths as Node's `path` module reads them on the OS the server runs on:
//! `path.posix` on macOS and Linux and `path.win32` on Windows. Both are
//! compiled for the tests everywhere, so a change to either is checked on
//! every OS.
//!
//! Paths are strings, as in Node: a request names them in JSON, an answer
//! echoes them back as they were resolved, and the database keeps them.
//!
//! A path relative to a folder is the exception to the OS's own form: it has
//! `/` between its names on every OS ([`relative`]), as Git prints and takes
//! them, as an answer's `relativePath` carries them, and as upstream turns
//! them into before it reads them (`toPosixPath`).

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub mod access;
pub mod links;
#[cfg(any(not(windows), test))]
mod posix;
pub mod programs;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(any(windows, test))]
mod win32;

#[cfg(not(windows))]
use posix as platform;
#[cfg(windows)]
use win32 as platform;

pub use platform::{
    basename, dirname, is_absolute, is_plain_name, is_separator, join, normalize, relative,
};

/// The segments with `.` and `..` folded. `..` above an absolute root is
/// dropped.
fn fold<'a>(segments: impl Iterator<Item = &'a str>, absolute: bool) -> Vec<&'a str> {
    let mut folded: Vec<&str> = Vec::new();
    for segment in segments {
        match segment {
            "" | "." => {}
            ".." => {
                if folded.last().is_some_and(|last| *last != "..") {
                    folded.pop();
                } else if !absolute {
                    folded.push("..");
                }
            }
            segment => folded.push(segment),
        }
    }
    folded
}

/// The way from one folder to another below the same root, joined by `/`.
fn relative_segments(from: &[&str], to: &[&str], same: impl Fn(&str, &str) -> bool) -> String {
    let common = from
        .iter()
        .zip(to)
        .take_while(|(left, right)| same(left, right))
        .count();
    let mut parts: Vec<&str> = vec![".."; from.len() - common];
    parts.extend(&to[common..]);
    parts.join("/")
}

/// `path.resolve` from an absolute base: later absolute parts restart it.
/// `None` when no part is absolute, since Node would then resolve against
/// the process's working folder, as [`resolve_here`] does.
#[cfg(not(windows))]
pub fn resolve(parts: &[&str]) -> Option<String> {
    posix::resolve(parts)
}

/// `path.resolve` from an absolute base: later absolute parts restart it,
/// and a path without a drive is on the one the server runs on. `None` when
/// no part is absolute, since Node would then resolve against the process's
/// working folder, as [`resolve_here`] does.
#[cfg(windows)]
pub fn resolve(parts: &[&str]) -> Option<String> {
    win32::resolve(parts, &current_drive())
}

/// `path.resolve`: what is left relative is in the server's working folder.
pub fn resolve_here(parts: &[&str]) -> String {
    let here = current_dir();
    let parts: Vec<&str> = std::iter::once(&*here)
        .chain(parts.iter().copied())
        .collect();
    resolve(&parts).unwrap_or(here)
}

/// The server's working folder, or the root when it is gone.
fn current_dir() -> String {
    let root = if cfg!(windows) { r"C:\" } else { "/" };
    std::env::current_dir().map_or_else(
        |_| root.to_owned(),
        |folder| folder.to_string_lossy().into_owned(),
    )
}

/// The drive a path without one is on, such as `C:`.
#[cfg(windows)]
fn current_drive() -> String {
    let here = normalize(&current_dir());
    match here.as_bytes() {
        [_, b':', ..] => here[..2].to_owned(),
        _ => "C:".to_owned(),
    }
}

/// `path.resolve` on an absolute path that need not be text: `.` and `..`
/// folded, links left as they are.
pub fn lexical(path: &Path) -> PathBuf {
    let path = plain(path.to_path_buf());
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            component => resolved.push(component),
        }
    }
    resolved
}

/// `path.extname`.
pub fn extname(path: &str) -> String {
    let base = basename(path);
    let bytes = base.as_bytes();
    // A leading dot names a hidden file, not an extension.
    let start = bytes
        .iter()
        .position(|byte| *byte != b'.')
        .unwrap_or(bytes.len());
    match base[start..].rfind('.') {
        Some(index) => base[start + index..].to_owned(),
        None => String::new(),
    }
}

/// The names a path holds, with what it starts from, such as `C:`.
pub fn segments(path: &str) -> impl Iterator<Item = &str> {
    path.split(is_separator).filter(|name| !name.is_empty())
}

/// Whether what [`relative`] answered leaves the folder it is relative to.
pub fn is_outside(relative: &str) -> bool {
    relative == ".." || relative.starts_with("../") || is_absolute(relative)
}

/// Whether `candidate` is `root` or inside it, as upstream's `isWithinRoot`.
pub fn is_within_root(candidate: &str, root: &str) -> bool {
    !is_outside(&relative(root, candidate))
}

/// `expandHomePath`: `~` and `~/…` name the home folder.
pub fn expand_home(value: &str, home: &str) -> String {
    if value == "~" {
        return home.to_owned();
    }
    match value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        Some(rest) => join(&[home, rest]),
        None => value.to_owned(),
    }
}

/// Two leading separators name a UNC or device path on Windows.
pub fn is_network_path(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('/' | '\\'), Some('/' | '\\'))
    )
}

/// Whether Windows would sign in to another computer to look at `path`: it is
/// on a network share, and none of `folders` holds it. An agent or a page can
/// name such a path, so the server refuses it before it looks.
pub fn is_on_unknown_share(path: &str, folders: &[String]) -> bool {
    cfg!(windows)
        && is_network_path(path)
        && !folders.iter().any(|folder| is_within_root(path, folder))
}

/// `C:`, `C:\…` or `C:/…`.
pub fn is_windows_drive_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/' || bytes[2] == b'\\')
}

pub fn is_windows_absolute_path(value: &str) -> bool {
    value.starts_with("\\\\") || is_windows_drive_path(value)
}

/// `.`, `..`, or a path starting with either and a separator.
pub fn is_explicit_relative_path(value: &str) -> bool {
    value == "."
        || value == ".."
        || ["./", "../", ".\\", "..\\"]
            .iter()
            .any(|prefix| value.starts_with(prefix))
}

/// `fs.realpath`: the path with its links followed, written as every program
/// takes it. `std::fs::canonicalize` answers `\\?\C:\…` on Windows, which
/// Git refuses, so the server calls this instead.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).map(plain)
}

/// `path` without the `\\?\` prefix Windows' own functions answer with,
/// where it names the same file without it.
#[cfg(windows)]
pub fn plain(path: PathBuf) -> PathBuf {
    match path.to_str() {
        Some(text) => PathBuf::from(&*win32::plain(text)),
        None => path,
    }
}

/// Only Windows has a second way to write a path.
#[cfg(not(windows))]
pub fn plain(path: PathBuf) -> PathBuf {
    path
}

/// How long [`move_folder`] waits for what is open in a folder.
const MOVE_TIMEOUT: Duration = Duration::from_secs(3);

/// Gives a folder a new name, where there is nothing yet.
///
/// Windows moves no folder while a file in it is open, and a virus scanner
/// opens each one for a moment after it was written or run. So there this
/// tries for a few seconds, on the caller's thread.
pub fn move_folder(from: &Path, to: &Path) -> io::Result<()> {
    move_folder_with(MOVE_TIMEOUT, to, || std::fs::rename(from, to))
}

/// Moves a folder to `to` with `rename`, for as long as `wait`.
fn move_folder_with(
    wait: Duration,
    to: &Path,
    rename: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let in_use = |error: &io::Error| is_in_use(error) && to.symlink_metadata().is_err();
    again(wait, in_use, rename)
}

/// Moves, replaces or removes a file or folder with `change`. Windows
/// refuses that while a program has the file open, or one in the folder, so
/// there this tries for as long as `wait`, on the caller's thread.
pub fn when_free<T>(wait: Duration, change: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    again(wait, is_in_use, change)
}

fn again<T>(
    wait: Duration,
    may_end: impl Fn(&io::Error) -> bool,
    mut change: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let give_up = Instant::now() + wait;
    loop {
        match change() {
            Err(error) if may_end(&error) && Instant::now() < give_up => {
                std::thread::sleep(Duration::from_millis(50));
            }
            done => return done,
        }
    }
}

/// Whether Windows refused a change because a program has a file open: the
/// file itself, or one in the folder.
fn is_in_use(error: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    cfg!(windows)
        && (error.kind() == io::ErrorKind::PermissionDenied
            || error.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How long a change gets that must go through, which only stops a test that hangs.
    const PATIENCE: Duration = Duration::from_secs(60);

    #[test]
    fn an_extension_follows_the_last_dot_of_a_name() {
        assert_eq!(extname("a/.bashrc"), "");
        assert_eq!(extname("a/b.tar.gz"), ".gz");
        assert_eq!(extname("a/b."), ".");
    }

    #[test]
    fn a_folder_holds_itself_and_what_is_below_it() {
        let path = |names: &[&str]| resolve_here(names);
        let root = path(&["a"]);
        assert!(is_within_root(&root, &root));
        assert!(is_within_root(&path(&["a", "b"]), &root));
        assert!(is_within_root(&path(&["a", "..b"]), &root));
        assert!(!is_within_root(&path(&["ab"]), &root));
        assert!(!is_within_root(&path(&["a", ".."]), &root));
    }

    #[test]
    fn home_and_windows_paths_read_as_upstream_reads_them() {
        let home = resolve_here(&["h"]);
        assert_eq!(expand_home("~", &home), home);
        assert_eq!(expand_home("~/x/", &home), join(&[&home, "x/"]));
        assert_eq!(expand_home("~x", &home), "~x");
        assert!(is_network_path("\\/host"));
        assert!(!is_network_path("/host"));
        assert!(is_windows_absolute_path("C:"));
        assert!(is_windows_absolute_path("c:\\x"));
        assert!(!is_windows_absolute_path("C:x"));
        assert!(is_explicit_relative_path(".\\x"));
        assert!(!is_explicit_relative_path(".x"));
    }

    #[test]
    fn a_real_path_is_one_other_programs_take_and_joins_with_slashes() {
        let folder = tempfile::tempdir().unwrap();
        let real = canonicalize(folder.path()).unwrap();
        assert!(!real.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(lexical(&real.join("a").join("..")), real);
        std::fs::create_dir(real.join("docs")).unwrap();
        std::fs::write(real.join("docs/a.md"), "a").unwrap();
        assert!(canonicalize(real.join("docs/a.md")).is_ok());
    }

    #[test]
    fn a_folder_moves_once_nothing_is_open_in_it_and_never_over_another() {
        let scratch = tempfile::tempdir().unwrap();
        let [from, to] = ["from", "to"].map(|name| scratch.path().join(name));
        std::fs::create_dir(&from).unwrap();
        std::fs::write(from.join("file"), "a").unwrap();
        // A virus scanner, done with the file once the folder was refused to move.
        let mut open = Some(std::fs::File::open(from.join("file")).unwrap());
        let tries = std::cell::Cell::new(0);
        let mut rename = || {
            tries.set(tries.get() + 1);
            let moved = std::fs::rename(&from, &to);
            open = None;
            moved
        };
        move_folder_with(PATIENCE, &to, &mut rename).unwrap();
        assert!(to.join("file").is_file() && !from.exists());
        // Another program, such as this computer's own scanner, can hold it up once more.
        let before = tries.get();
        assert!(before >= if cfg!(windows) { 2 } else { 1 });

        // Another folder there does not go by itself, so nothing waits for it.
        std::fs::create_dir(&from).unwrap();
        assert!(move_folder_with(PATIENCE, &to, &mut rename).is_err());
        assert!(to.join("file").is_file() && from.exists());
        assert_eq!(tries.get(), before + 1);
    }

    #[test]
    fn a_change_that_stays_refused_fails_once_the_wait_is_over() {
        let refused = || Err::<(), _>(io::Error::from(io::ErrorKind::PermissionDenied));
        let error = again(Duration::ZERO, |_| true, refused).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn a_file_moves_and_goes_once_no_program_has_it_open() {
        let scratch = tempfile::tempdir().unwrap();
        let [from, to] = ["from", "to"].map(|name| scratch.path().join(name));
        std::fs::write(&from, "a").unwrap();
        // As SQLite opens its files, and most programs of Windows.
        let hold = |path: &Path| {
            let mut options = std::fs::File::options();
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
            Some(options.read(true).open(path).unwrap())
        };
        // The program closes the file once a change of it was refused.
        let mut program = hold(&from);
        when_free(PATIENCE, || {
            let moved = std::fs::rename(&from, &to);
            program = None;
            moved
        })
        .unwrap();
        let mut program = hold(&to);
        when_free(PATIENCE, || {
            let removed = std::fs::remove_file(&to);
            program = None;
            removed
        })
        .unwrap();
        assert!(!from.exists() && !to.exists());
        let gone = when_free(PATIENCE, || std::fs::remove_file(&to));
        assert_eq!(gone.unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
