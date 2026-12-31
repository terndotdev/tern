//! Paths of the OS a test runs on, links, what a folder holds, and files that others may use or
//! the user may not.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// `path`, written as macOS and Linux write it, as an absolute path of this
/// OS: `/work/a.ts` is `C:\work\a.ts` on Windows.
pub fn local(path: &str) -> String {
    if cfg!(windows) && path.starts_with('/') {
        crate::resolve(&[r"C:\", path]).unwrap_or_else(|| path.to_owned())
    } else {
        path.to_owned()
    }
}

/// `path`, written with `/`, in `folder` as this OS writes it.
pub fn under(folder: &Path, path: &str) -> PathBuf {
    folder.join(PathBuf::from_iter(path.split('/')))
}

/// Makes `link` lead to a file or folder at `target`, and never a second name of a file. Windows
/// lets anyone link a folder, and a file only in Developer Mode or as an administrator, which CI's
/// runners are, as it does a folder by a relative path. Without that right it fails and says so,
/// and the test with it.
pub fn link(target: &Path, link: &Path) -> io::Result<()> {
    make_link(target, link).map_err(|error| {
        if crate::links::needs_developer_mode(&error) {
            io::Error::new(
                error.kind(),
                "Windows lets this account make no link like this one. Turn on Developer Mode in Windows Settings, or run the test as an administrator.",
            )
        } else {
            error
        }
    })
}

#[cfg(unix)]
fn make_link(target: &Path, link: &Path) -> io::Result<()> {
    crate::links::make_lasting(target, link)
}

/// A junction, and with it what tern makes, leads to a whole path alone.
#[cfg(windows)]
fn make_link(target: &Path, link: &Path) -> io::Result<()> {
    if target.is_absolute() {
        crate::links::make_lasting(target, link)
    } else if link.parent().unwrap_or(link).join(target).is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

/// Every entry under `root` and `root` itself: its kind, its bytes or link, its permissions and
/// when it changed. Two that are equal say nothing there was written.
pub fn snapshot(root: &Path) -> io::Result<BTreeMap<PathBuf, String>> {
    let mut entries = BTreeMap::new();
    let mut waiting = vec![root.to_owned()];
    while let Some(path) = waiting.pop() {
        let at =
            |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
        let metadata = path.symlink_metadata().map_err(at)?;
        let what = if metadata.is_symlink() {
            format!("link {:?}", path.read_link().map_err(at)?)
        } else if metadata.is_dir() {
            for entry in path.read_dir().map_err(at)? {
                waiting.push(entry.map_err(at)?.path());
            }
            "folder".to_owned()
        } else {
            format!("file {:?}", std::fs::read(&path).map_err(at)?)
        };
        let changed = metadata.modified().map_err(at)?;
        let permissions = metadata.permissions();
        entries.insert(path, format!("{what} {permissions:?} {changed:?}"));
    }
    Ok(entries)
}

/// What [`keep_from_user`] takes away.
#[derive(Clone, Copy, Debug)]
pub enum Right {
    /// Reading a file.
    Read,
    /// Putting entries in a folder.
    Add,
}

pub use platform::Kept;

/// Takes a right to a file or folder from the user who runs the test, until what this answers is
/// dropped. Root on Unix keeps every right all the same.
pub fn keep_from_user(path: &Path, right: Right) -> io::Result<Kept> {
    platform::keep_from_user(path, right)
}

#[cfg(unix)]
mod platform {
    use std::fs::Permissions;
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use super::Right;

    /// Gives back what [`super::keep_from_user`] took, when it is dropped.
    #[derive(Debug)]
    pub struct Kept(PathBuf, Permissions);

    pub(super) fn keep_from_user(path: &Path, right: Right) -> io::Result<Kept> {
        let before = std::fs::metadata(path)?.permissions();
        let bits = match right {
            Right::Read => 0o444,
            Right::Add => 0o222,
        };
        std::fs::set_permissions(path, Permissions::from_mode(before.mode() & !bits))?;
        Ok(Kept(path.to_owned(), before))
    }

    impl Drop for Kept {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, self.1.clone());
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::path::{Path, PathBuf};

    use super::{EVERYONE, Right, icacls};

    /// Gives back what [`super::keep_from_user`] took, when it is dropped.
    #[derive(Debug)]
    pub struct Kept(PathBuf);

    pub(super) fn keep_from_user(path: &Path, right: Right) -> io::Result<Kept> {
        let rights = match right {
            Right::Read => "(RD)",
            // A file, and a folder.
            Right::Add => "(WD,AD)",
        };
        icacls(path, "/deny", &format!("{EVERYONE}:{rights}"))?;
        Ok(Kept(path.to_owned()))
    }

    impl Drop for Kept {
        fn drop(&mut self) {
            let _ = icacls(&self.0, "/remove:d", EVERYONE);
        }
    }
}

/// Lets every user of the computer read a file or folder, and change it too when `change` says so.
#[cfg(unix)]
pub fn let_others_in(path: &Path, change: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = std::fs::metadata(path)?.permissions();
    let own = permissions.mode() & if change { 0o700 } else { 0o500 };
    permissions.set_mode(permissions.mode() | own >> 3 | own >> 6);
    std::fs::set_permissions(path, permissions)
}

/// Lets every user of the computer read a file or folder, and change it too when `change` says so.
#[cfg(windows)]
pub fn let_others_in(path: &Path, change: bool) -> io::Result<()> {
    let inherited = if path.is_dir() { "(OI)(CI)" } else { "" };
    let rights = if change { "M" } else { "R" };
    icacls(path, "/grant", &format!("{EVERYONE}:{inherited}{rights}"))
}

/// Everyone, by the number every language of Windows knows.
#[cfg(windows)]
const EVERYONE: &str = "*S-1-1-0";

/// Changes the access list of a file or folder with the program Windows has for it.
#[cfg(windows)]
fn icacls(path: &Path, change: &str, entry: &str) -> io::Result<()> {
    let output = std::process::Command::new("icacls")
        .arg(path)
        .args([change, entry])
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    }
}
