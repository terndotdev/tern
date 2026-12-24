//! Moving tern to another computer (`docs/backup.md`): [`Backup::export`] writes what the user
//! chose to one file, without a credential in it.

mod agents;
mod app;
mod archive;
mod chats;
mod export;
mod places;
mod secrets;
#[cfg(test)]
mod tests;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;
use tern_protocol::backup::{BACKUP_ERROR, BackupError, BackupErrorReason, BackupFolders};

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

/// Exports from the server on one base folder. Every call blocks, one at a time.
pub struct Backup {
    base: PathBuf,
    home: Option<PathBuf>,
    environment_id: EnvironmentId,
    one: Mutex<()>,
}

impl Backup {
    /// For the server that holds `base`'s owner lock. `home` is the user's home folder, which
    /// holds the AI CLIs' own.
    pub fn new(base: PathBuf, home: Option<PathBuf>, environment_id: EnvironmentId) -> Self {
        // Whole, since another computer looks for it in text.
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
            one: Mutex::new(()),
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

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.one.lock().unwrap_or_else(PoisonError::into_inner)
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
