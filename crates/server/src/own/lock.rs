//! The owner lock: one server at a time on a state folder, as upstream's
//! `serverOwnership.ts` admits one.
//!
//! The lock is an exclusive transaction on `server-owner.sqlite`, which never
//! holds data and is never removed. The system releases it when the process
//! exits, even when killed, so a crashed owner never blocks the next start.
//! Upstream and own mode take the same lock, so neither starts on a folder
//! the other serves.

use std::fmt;
use std::fs::OpenOptions;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode};

pub const FILE_NAME: &str = "server-owner.sqlite";

/// An idle service launcher probes the lock for a moment; the owner waits
/// that probe out, as upstream does.
const PROBE_WAIT: Duration = Duration::from_millis(250);

/// The held lock. Dropping it releases the folder.
pub struct OwnerLock {
    /// Only held, never used; the lock makes it shareable across threads.
    _connection: std::sync::Mutex<Connection>,
}

#[derive(Debug)]
pub enum LockError {
    /// Another server holds the folder.
    Owned(PathBuf),
    /// The lock file was replaced while it was taken, so another server may
    /// hold the file that is there now.
    Replaced(PathBuf),
    Io(PathBuf, std::io::Error),
    Sqlite(PathBuf, rusqlite::Error),
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Owned(dir) => write!(
                f,
                "another server already owns {}; stop it or use another folder",
                dir.display()
            ),
            Self::Replaced(path) => write!(
                f,
                "{} was replaced while it was being locked; another server may use the folder",
                path.display()
            ),
            Self::Io(path, error) => write!(f, "cannot lock {}: {error}", path.display()),
            Self::Sqlite(path, error) => write!(f, "cannot lock {}: {error}", path.display()),
        }
    }
}

impl std::error::Error for LockError {}

/// Takes the lock on `state_dir` (upstream's `userdata` folder), making the
/// folder and the lock file when they are missing.
pub fn acquire(state_dir: &Path) -> Result<OwnerLock, LockError> {
    let path = state_dir.join(FILE_NAME);
    let io = |error| LockError::Io(path.clone(), error);
    std::fs::create_dir_all(state_dir).map_err(io)?;
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o644)
        .open(&path)
        .map_err(io)?;
    let before = std::fs::metadata(&path).map_err(io)?;
    let connection =
        Connection::open(&path).map_err(|error| LockError::Sqlite(path.clone(), error))?;
    connection
        .busy_timeout(PROBE_WAIT)
        .map_err(|error| LockError::Sqlite(path.clone(), error))?;
    if let Err(error) = connection.execute_batch("BEGIN EXCLUSIVE;") {
        return Err(match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
                LockError::Owned(state_dir.to_path_buf())
            }
            _ => LockError::Sqlite(path, error),
        });
    }
    let after = std::fs::metadata(&path).map_err(io)?;
    if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
        return Err(LockError::Replaced(path));
    }
    Ok(OwnerLock {
        _connection: std::sync::Mutex::new(connection),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_owner_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("userdata");
        let first = acquire(&state).unwrap();
        assert!(matches!(acquire(&state), Err(LockError::Owned(_))));
        drop(first);
        assert!(acquire(&state).is_ok());
    }

    #[test]
    fn the_lock_file_stays_when_released() {
        let dir = tempfile::tempdir().unwrap();
        drop(acquire(dir.path()).unwrap());
        assert!(dir.path().join(FILE_NAME).exists());
    }
}
