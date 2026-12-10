//! The managed folder's cross-process lock, as `proper-lockfile` takes it (`withManagedLock`): a
//! `<managed>.lock` folder made with `mkdir`, its time touched every 10 seconds while held, and
//! taken over once it is 30 seconds stale. A bridge still running on the same base folder during
//! the switch to Rust takes the same lock, so the two never interleave.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::InstallError;

const STALE: Duration = Duration::from_secs(30);
const UPDATE: Duration = Duration::from_secs(10);
const RETRIES: u32 = 60;
const MIN_WAIT: Duration = Duration::from_millis(25);
const MAX_WAIT: Duration = Duration::from_millis(150);

/// The lock, held until dropped.
pub(crate) struct ManagedLock {
    path: PathBuf,
    touch: tokio::task::AbortHandle,
}

impl Drop for ManagedLock {
    fn drop(&mut self) {
        self.touch.abort();
        let _ = std::fs::remove_dir(&self.path);
    }
}

fn stale(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|info| info.modified())
        .is_ok_and(|modified| {
            SystemTime::now()
                .duration_since(modified)
                .is_ok_and(|age| age > STALE)
        })
}

/// Takes the lock beside `managed`, so removing `managed` itself stays possible under it.
pub(crate) async fn lock(managed: &Path, operation: &str) -> Result<ManagedLock, InstallError> {
    let path = PathBuf::from(format!("{}.lock", managed.display()));
    let failed = |detail: &str| InstallError::new(operation, detail);
    let mut attempt = 0;
    loop {
        match std::fs::create_dir(&path) {
            Ok(()) => break,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if stale(&path) {
                    let _ = std::fs::remove_dir(&path);
                    continue;
                }
                if attempt == RETRIES {
                    return Err(failed(
                        "Another Antigravity installation is already in progress. Try again.",
                    ));
                }
                let wait = MIN_WAIT
                    .saturating_mul(2u32.saturating_pow(attempt))
                    .min(MAX_WAIT);
                attempt += 1;
                tokio::time::sleep(wait).await;
            }
            Err(_) => {
                return Err(failed(
                    "Could not lock the managed Antigravity directory. Try again.",
                ));
            }
        }
    }
    let touched = path.clone();
    let touch = tokio::spawn(async move {
        loop {
            tokio::time::sleep(UPDATE).await;
            let now = std::fs::FileTimes::new().set_modified(SystemTime::now());
            let _ = std::fs::File::open(&touched).and_then(|dir| dir.set_times(now));
        }
    });
    Ok(ManagedLock {
        path,
        touch: touch.abort_handle(),
    })
}
