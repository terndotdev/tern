//! Only a folder created for a random named or InPrivate profile can be
//! reclaimed. Never derive a deletion target from a display name, a path
//! reported by WebView2, or a directory listing alone.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

pub(super) struct Folder {
    parent: PathBuf,
    name: String,
}

fn ordinary(path: &Path, directory: bool) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return Err(ErrorKind::InvalidInput.into());
        }
    }
    if (directory && meta.is_dir()) || (!directory && meta.is_file()) {
        Ok(())
    } else {
        Err(ErrorKind::InvalidInput.into())
    }
}

/// Disallow renaming a directory above the store during cleanup. Open
/// junctions themselves so a replacement cannot redirect the check.
#[cfg(windows)]
fn pin(dir: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const READ_WRITE: u32 = 3;
    const BACKUP_SEMANTICS: u32 = 0x02000000;
    const OPEN_REPARSE_POINT: u32 = 0x00200000;
    let file = File::options()
        .read(true)
        .share_mode(READ_WRITE)
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(dir)?;
    ordinary(dir, true)?;
    Ok(file)
}

impl Folder {
    pub fn new(parent: &Path, key: &str) -> Option<Self> {
        let id = key
            .strip_prefix("tern-")
            .or_else(|| key.strip_prefix("private-"))?;
        if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self {
            parent: parent.into(),
            name: format!("preview-{key}"),
        })
    }

    fn root(&self) -> PathBuf {
        self.parent.join(&self.name)
    }

    pub fn data(&self) -> PathBuf {
        self.root().join("data")
    }

    fn marker(&self) -> PathBuf {
        self.root().join("tern-owner")
    }

    fn owner(&self) -> io::Result<File> {
        ordinary(&self.parent, true)?;
        ordinary(&self.root(), true)?;
        ordinary(&self.marker(), false)?;
        if fs::read(self.marker())? != self.name.as_bytes() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        File::options().read(true).write(true).open(self.marker())
    }

    // A shared lock for every controller, including creation and hidden
    // controllers. A second tern process cannot remove a store still in use.
    pub fn acquire(&self) -> io::Result<File> {
        fs::create_dir_all(&self.parent)?;
        ordinary(&self.parent, true)?;
        match fs::create_dir(self.root()) {
            Ok(()) => File::create_new(self.marker())?.write_all(self.name.as_bytes())?,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let guard = self.owner()?;
        guard.try_lock_shared()?;
        fs::create_dir_all(self.data())?;
        ordinary(&self.data(), true)?;
        Ok(guard)
    }

    // Keep the PID across an application exit. A reused PID can delay a
    // retry, but is never signalled. Never truncate an existing file.
    pub fn record(&self, pid: u32) -> io::Result<()> {
        let path = self.root().join(format!("browser-{pid}"));
        match File::create_new(&path) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => ordinary(&path, false),
            Err(error) => Err(error),
        }
    }

    pub fn remove(&self, exited: impl Fn(u32) -> bool) -> io::Result<()> {
        if let Err(error) = self.root().symlink_metadata() {
            return if error.kind() == ErrorKind::NotFound {
                Ok(())
            } else {
                Err(error)
            };
        }
        #[cfg(windows)]
        let _parent = pin(&self.parent)?;
        #[cfg(windows)]
        let root = pin(&self.root())?;
        let guard = self.owner()?;
        guard.try_lock()?;
        let mut records = Vec::new();
        for entry in fs::read_dir(self.root())? {
            let path = entry?.path();
            if path == self.marker() || path == self.data() {
                continue;
            }
            ordinary(&path, false)?;
            let pid = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("browser-"))
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|pid| *pid != 0)
                .ok_or(ErrorKind::InvalidData)?;
            if !exited(pid) {
                return Err(ErrorKind::WouldBlock.into());
            }
            records.push(path);
        }
        match ordinary(&self.data(), true) {
            Ok(()) => {
                if records.is_empty() && fs::read_dir(self.data())?.next().is_some() {
                    return Err(ErrorKind::InvalidData.into());
                }
                // remove_dir_all does not follow symlinks. Never remove the
                // wrapper recursively or use an entry read from disk here.
                fs::remove_dir_all(self.data())?;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        for path in records {
            fs::remove_file(path)?;
        }
        fs::remove_file(self.marker())?;
        drop(guard);
        #[cfg(windows)]
        drop(root);
        if let Err(error) = fs::remove_dir(self.root()) {
            // Keep the retry possible if a scanner still holds the wrapper.
            if ordinary(&self.root(), true).is_ok() && fs::read_dir(self.root())?.next().is_none() {
                File::create_new(self.marker())?.write_all(self.name.as_bytes())?;
            }
            return Err(error);
        }
        Ok(())
    }

    pub fn abandoned(parent: &Path) -> Vec<Self> {
        if ordinary(parent, true).is_err() {
            return Vec::new();
        }
        fs::read_dir(parent)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let key = name.to_str()?.strip_prefix("preview-")?;
                key.starts_with("private-")
                    .then(|| Self::new(parent, key))?
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: &str = "private-11111111111111111111111111111111";

    #[test]
    fn cleanup_waits_for_every_controller_and_browser_and_can_retry() {
        let root = tempfile::tempdir().unwrap();
        let folder = Folder::new(root.path(), KEY).unwrap();
        let tab = folder.acquire().unwrap();
        let popup = folder.acquire().unwrap();
        folder.record(7).unwrap();
        folder.record(9).unwrap();
        fs::write(folder.data().join("cookie"), "test").unwrap();
        drop(tab);
        assert!(folder.remove(|_| true).is_err());
        drop(popup);
        let pending = Folder::abandoned(root.path()).pop().unwrap();
        assert!(pending.remove(|pid| pid == 7).is_err());
        assert!(folder.data().join("cookie").exists());
        pending.remove(|_| true).unwrap();
        assert!(!folder.root().exists());
        folder.remove(|_| true).unwrap();
    }

    #[test]
    fn no_cleanup_for_default_inline_names_paths_or_unowned_directories() {
        let root = tempfile::tempdir().unwrap();
        for key in [
            "",
            "preview",
            "inline",
            "private-../preview",
            "../tern",
            "tern-a",
        ] {
            assert!(Folder::new(root.path(), key).is_none());
        }
        let folder = Folder::new(root.path(), KEY).unwrap();
        fs::create_dir_all(folder.data()).unwrap();
        let keep = folder.data().join("keep");
        fs::write(&keep, "test").unwrap();
        assert!(folder.acquire().is_err());
        fs::write(folder.marker(), "different").unwrap();
        assert!(folder.remove(|_| true).is_err());
        assert!(keep.exists());
    }

    #[test]
    fn a_private_retry_never_sweeps_named_stores_or_foreign_files() {
        let root = tempfile::tempdir().unwrap();
        let named = Folder::new(root.path(), "tern-0123456789abcdef0123456789abcdef").unwrap();
        drop(named.acquire().unwrap());
        assert!(Folder::abandoned(root.path()).is_empty());
        let keep = named.root().join("keep");
        fs::write(&keep, "unrelated").unwrap();
        assert!(named.remove(|_| true).is_err());
        assert!(keep.exists());
        fs::remove_file(keep).unwrap();
        named.remove(|_| true).unwrap();
        assert!(!named.root().exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_redirected_store_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let folder = Folder::new(root.path(), KEY).unwrap();
        drop(folder.acquire().unwrap());
        let keep = root.path().join("keep");
        fs::write(&keep, "test").unwrap();
        fs::remove_dir(folder.data()).unwrap();
        std::os::unix::fs::symlink(root.path(), folder.data()).unwrap();
        assert!(folder.remove(|_| true).is_err());
        assert!(keep.exists());
    }
}
