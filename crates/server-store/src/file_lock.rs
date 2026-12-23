//! A lock on an open file that tern and the programs it helps, such as the
//! local login helper, take across processes.

use std::fs::{File, TryLockError};
use std::io;
use std::ops::Deref;
use std::path::Path;

/// A file that is locked until this is dropped. Closing the file alone does not
/// let go of it: a program another thread is just starting has a copy of the
/// descriptor until it execs, and the lock stays as long as any copy does, so
/// the next lock would find the file in use.
pub struct FileLock(File);

impl FileLock {
    /// Locks `file` against every other lock, or fails at once.
    pub fn exclusive(file: File) -> Result<Self, TryLockError> {
        file.try_lock()?;
        Ok(Self(file))
    }

    /// Locks `file` against exclusive locks only, or fails at once.
    pub fn shared(file: File) -> Result<Self, TryLockError> {
        file.try_lock_shared()?;
        Ok(Self(file))
    }
}

/// What to lock for a lock on `folder`: the folder itself.
#[cfg(unix)]
pub fn of_folder(folder: &Path) -> io::Result<File> {
    File::open(folder)
}

/// What to lock for a lock on `folder`: Windows locks no folder, so an empty
/// file in it, which stays there.
#[cfg(windows)]
pub fn of_folder(folder: &Path) -> io::Result<File> {
    open(&folder.join(".tern.lock"))
}

/// The file at `path` that is there only to be locked.
#[cfg(windows)]
pub(crate) fn open(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

impl Deref for FileLock {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        // The file closes next, which lets go of the lock unless it was copied.
        let _ = self.0.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_on_a_folder_keeps_others_out() {
        let folder = tempfile::tempdir().unwrap();
        let open = || of_folder(folder.path()).unwrap();
        let lock = FileLock::exclusive(open()).unwrap();
        assert!(FileLock::shared(open()).is_err());
        // What is in the folder can still be made and moved away.
        std::fs::create_dir(folder.path().join("a")).unwrap();
        std::fs::rename(folder.path().join("a"), folder.path().join("b")).unwrap();
        drop(lock);
        assert!(FileLock::shared(open()).is_ok());
    }

    #[test]
    fn a_dropped_lock_is_free_while_a_copy_of_its_file_is_open() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let open = || File::open(file.path()).unwrap();
        let lock = FileLock::exclusive(open()).unwrap();
        // As a program that is just starting holds it.
        let copy = lock.try_clone().unwrap();
        assert!(FileLock::shared(open()).is_err());
        drop(lock);
        let shared = FileLock::shared(open()).unwrap();
        assert!(FileLock::shared(open()).is_ok());
        assert!(FileLock::exclusive(open()).is_err());
        drop(shared);
        assert!(FileLock::exclusive(open()).is_ok());
        drop(copy);
    }
}
