//! A lock on an open file that tern and the programs it helps, such as the
//! local login helper, take across processes.

use std::fs::{File, TryLockError};
use std::ops::Deref;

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
