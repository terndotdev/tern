//! The sweep of a session's runtime temp folder (`retireAntigravityRuntimeTempDirs` in upstream's
//! `AntigravitySessionFiles.ts`). It runs only over private runtimes before launch, since Windows
//! does not protect a live runtime's extracted files from deletion. Leftovers move aside at once,
//! and their slow deletion (seconds on Windows) runs off the startup path.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use super::paths::read_dir_names;

const LEFTOVERS_WARNING: &str = "Could not remove leftover Antigravity runtime temp files.";

/// The retired runtimes the sweep found, to delete later.
#[derive(Debug, Default)]
pub(crate) struct RetiredRuntimes {
    paths: Vec<PathBuf>,
}

impl RetiredRuntimes {
    /// Deletes them, warning for any that stays.
    #[allow(
        dead_code,
        reason = "Antigravity's driver deletes retired runtimes off its startup"
    )]
    pub(crate) fn remove(self) {
        for path in self.paths {
            if remove_force(&path).is_err() {
                tracing::warn!("{LEFTOVERS_WARNING}");
            }
        }
    }
}

/// `fs.remove(path, {recursive: true, force: true})`: a missing entry is no error.
fn remove_force(path: &Path) -> io::Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    };
    match removed {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// `makeTempDirectory({directory, prefix})`: a new folder named `prefix` and six random
/// characters, as `mkdtemp` names it.
fn make_temp_dir(parent: &Path, prefix: &str) -> io::Result<PathBuf> {
    loop {
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let path = parent.join(format!("{prefix}{}", &suffix[..6]));
        match fs::create_dir(&path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            created => return created.map(|()| path),
        }
    }
}

/// `retireAntigravityRuntimeTempDirs`: moves the runtime temp folder aside as
/// `<name>.old-*/runtime` and returns every retired runtime beside it, this one and older ones,
/// to delete later. A folder that cannot be moved, such as on a full disk, is deleted at once.
#[allow(
    dead_code,
    reason = "Antigravity's driver sweeps its runtime before a session starts"
)]
pub(crate) fn retire_runtime_temp_dirs(temp_directory: &Path) -> RetiredRuntimes {
    retire_with(temp_directory, make_temp_dir)
}

pub(crate) fn retire_with(
    temp_directory: &Path,
    make_temp: impl FnOnce(&Path, &str) -> io::Result<PathBuf>,
) -> RetiredRuntimes {
    let parent = temp_directory.parent().unwrap_or(Path::new("."));
    let prefix = format!(
        "{}.old-",
        temp_directory
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default()
    );
    if temp_directory.exists() {
        let moved = make_temp(parent, &prefix)
            .and_then(|retired| fs::rename(temp_directory, retired.join("runtime")));
        if moved.is_err() && remove_force(temp_directory).is_err() {
            tracing::warn!("{LEFTOVERS_WARNING}");
            return RetiredRuntimes::default();
        }
    }
    let entries = read_dir_names(parent).unwrap_or_default();
    RetiredRuntimes {
        paths: entries
            .into_iter()
            .filter(|entry| entry.starts_with(&prefix))
            .map(|entry| parent.join(entry))
            .collect(),
    }
}
