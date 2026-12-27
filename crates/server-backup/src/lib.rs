//! Moving tern to another computer (`docs/backup.md`). [`Backup::export`] writes what the user
//! chose to one file, without a credential in it. On the other computer [`Backup::inspect`]
//! checks the file and says what it would change, [`Backup::import`] makes it ready with the
//! paths of that computer, and [`pending::open`] puts it in place when the server starts next,
//! before anything is open, keeping what was there and giving it back when something fails.

mod agents;
mod app;
mod archive;
mod chats;
mod export;
mod import;
mod missing;
pub mod pending;
mod places;
mod relocate;
mod remap;
mod secrets;
#[cfg(test)]
mod tests;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;
use tern_protocol::backup::{
    BACKUP_ERROR, BackupError, BackupErrorReason, BackupFolders, BackupRef,
};
use tern_server_paths::access;

/// Why something was not done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub reason: BackupErrorReason,
    pub message: String,
    pub paths: Vec<String>,
}

impl Failure {
    pub fn new(reason: BackupErrorReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
            paths: Vec::new(),
        }
    }

    fn about(mut self, paths: impl IntoIterator<Item = String>) -> Self {
        self.paths.extend(paths);
        self
    }

    /// As the client gets it.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(BackupError {
            tag: BACKUP_ERROR.to_owned(),
            reason: self.reason,
            message: self.message.clone(),
            paths: self.paths.clone(),
        })
        .unwrap_or_default()
    }
}

/// A file that could not be read or written.
fn disk<P: AsRef<Path> + ?Sized>(path: &P) -> impl Fn(io::Error) -> Failure {
    let path = path.as_ref().display().to_string();
    move |error| {
        Failure::new(BackupErrorReason::Disk, format!("{path}: {error}")).about([path.clone()])
    }
}

type EnvironmentId = Box<dyn Fn() -> io::Result<String> + Send + Sync>;

/// Exports and imports for the server on one base folder. Every call blocks, one at a time.
pub struct Backup {
    base: PathBuf,
    home: Option<PathBuf>,
    environment_id: EnvironmentId,
    /// The file the user looks at, read into a folder of its own.
    opened: Mutex<Option<import::Opened>>,
}

impl Backup {
    /// For the server that holds `base`'s owner lock. `home` is the user's home folder, which
    /// holds the AI CLIs' own.
    pub fn new(base: PathBuf, home: Option<PathBuf>, environment_id: EnvironmentId) -> Self {
        // Whole, since it is written into plans and looked for in text.
        let base = std::path::absolute(&base).unwrap_or(base);
        // An export that was cut off leaves its copy of the database.
        let cut_off = base.join(export::EXPORTS);
        if let Err(error) = std::fs::remove_dir_all(&cut_off)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "cannot clear an export that broke off");
        }
        Self {
            base,
            home,
            environment_id,
            opened: Mutex::new(None),
        }
    }

    fn state(&self) -> PathBuf {
        self.base.join("userdata")
    }

    fn database(&self) -> PathBuf {
        self.state().join(tern_server_store::db::FILE_NAME)
    }

    fn home(&self) -> Result<&Path, Failure> {
        self.home
            .as_deref()
            .ok_or_else(|| Failure::new(BackupErrorReason::Disk, "The home folder is unknown."))
    }

    fn lock(&self) -> MutexGuard<'_, Option<import::Opened>> {
        self.opened.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drops an import that was opened or is staged.
    pub fn discard(&self, input: &BackupRef) -> Result<(), Failure> {
        let mut opened = self.lock();
        if opened
            .as_ref()
            .is_some_and(|opened| opened.id == input.import_id)
        {
            *opened = None;
            pending::forget(&self.base)?;
        }
        Ok(())
    }

    /// The last import this server took in or gave up.
    pub fn last_import(&self) -> tern_protocol::backup::BackupLastImport {
        pending::last(&self.base)
    }
}

/// The time as tern's files and database write it.
fn now() -> String {
    tern_server_wire::time::format_iso(jiff::Timestamp::now())
}

/// The folders the app names, which have to be whole paths.
fn check_folders(folders: &BackupFolders) -> Result<(), Failure> {
    for folder in [&folders.config, &folders.data] {
        absolute(folder)?;
    }
    Ok(())
}

fn absolute(path: &str) -> Result<&Path, Failure> {
    let path = Path::new(path);
    if path.is_absolute() {
        return Ok(path);
    }
    let shown = path.display().to_string();
    let message = format!("{shown} is not an absolute path.");
    Err(Failure::new(BackupErrorReason::Folder, message).about([shown]))
}

/// `folder`, which is there, written so that Windows takes the path of a file in it however long
/// it gets: starting with `\\?\`. The standard library sees to that itself, but `tempfile` hands
/// Windows a path as it is. Only for such calls, never to show or keep.
fn of_any_length(folder: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(folder)
}

/// A new folder under `parent` that only the user can open.
fn private_folder(parent: &Path, name: &str) -> Result<PathBuf, Failure> {
    let folder = parent.join(name);
    access::make_private_all(&folder).map_err(disk(&folder))?;
    Ok(folder)
}
