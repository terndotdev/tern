//! Entries proven to sit at their literal path below the profile, ported from upstream's
//! `AntigravityProfilePaths.ts`, and the file reads the readers share.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use nix::fcntl::OFlag;

/// What the last segment of a managed path must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
}

/// A managed entry: its path and what `lstat` read of it.
#[derive(Debug)]
pub struct ManagedEntry {
    pub path: PathBuf,
    pub info: Metadata,
}

/// `antigravityManagedPath`: proves a native runtime entry is at its literal path below the
/// canonical profile. Every component exists with the expected type and none is a link, since a
/// link could point at another child's transcript or another session's database under the same
/// profile.
pub fn managed_path(
    profile_root: &Path,
    segments: &[&str],
    kind: EntryKind,
) -> Option<ManagedEntry> {
    let mut current = profile_root.to_path_buf();
    let mut info = None;
    for (index, segment) in segments.iter().enumerate() {
        current.push(segment);
        let entry = fs::symlink_metadata(&current).ok()?;
        let expect_file = kind == EntryKind::File && index == segments.len() - 1;
        let wrong_type = if expect_file {
            !entry.is_file()
        } else {
            !entry.is_dir()
        };
        if entry.file_type().is_symlink() || wrong_type {
            return None;
        }
        info = Some(entry);
    }
    let info = info?;
    (fs::canonicalize(&current).ok()? == current).then_some(ManagedEntry {
        path: current,
        info,
    })
}

/// `antigravityProfileRoot`: the profile's canonical path.
pub fn profile_root(profile_directory: &Path) -> Option<PathBuf> {
    fs::canonicalize(profile_directory).ok()
}

/// A folder's entry names. Node's `readdir` lists them sorted by their bytes (libuv sorts what
/// `scandir` returns), so this does too.
pub(crate) fn read_dir_names(path: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(path)? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

/// `readFile(path, "utf8")`: the file's text, with bytes that are not UTF-8 as U+FFFD.
pub(crate) fn read_text(path: &Path) -> io::Result<String> {
    Ok(String::from_utf8_lossy(&fs::read(path)?).into_owned())
}

/// Opens a file for reading without following a link at its last component (`O_NOFOLLOW`).
pub(crate) fn open_no_follow(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(OFlag::O_NOFOLLOW.bits())
        .open(path)
}

/// The bytes from `start` to `end`, fewer when the file ends first.
pub(crate) fn read_range(file: &File, start: u64, end: u64) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0; usize::try_from(end.saturating_sub(start)).unwrap_or(0)];
    let mut filled = 0;
    while filled < buffer.len() {
        let read = file.read_at(&mut buffer[filled..], start + filled as u64)?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    buffer.truncate(filled);
    Ok(buffer)
}
