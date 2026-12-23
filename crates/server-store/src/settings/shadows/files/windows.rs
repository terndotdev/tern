//! Windows opens a file by its whole path. A folder something is open in keeps its name there, as
//! one with a lock in it does for as long as the lock is held; the others are the user's alone, and
//! are compared by what they are after they were used.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use tern_server_paths::access;

use crate::file_lock::{self, FileLock};

/// NTFS writes down every change of a name before it makes it, and has no call for this.
pub(in super::super) fn sync(_path: &Path) -> io::Result<()> {
    Ok(())
}

pub(in super::super) struct Folder {
    handle: File,
    path: PathBuf,
}

impl Folder {
    pub(in super::super) fn open(path: &Path) -> io::Result<Self> {
        let handle = access::open(path)?;
        if !handle.metadata()?.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
        Ok(Self {
            handle,
            path: path.to_owned(),
        })
    }

    pub(super) fn handle(&self) -> &File {
        &self.handle
    }

    pub(super) fn folder(&self, name: &OsStr) -> io::Result<Self> {
        Self::open(&self.path.join(name))
    }

    pub(super) fn file(&self, name: &str) -> io::Result<File> {
        access::open(&self.path.join(name))
    }

    /// The folder's access list, which the file takes, is what makes it the user's alone.
    pub(super) fn new_file(&self, name: &str) -> io::Result<File> {
        File::create_new(self.path.join(name))
    }

    /// Makes a folder of the user's alone. It fails where there is something.
    pub(in super::super) fn make_folder(&self, name: &str) -> io::Result<()> {
        access::make_private(&self.path.join(name))
    }

    /// Puts the file `from` in place of `to`.
    pub(in super::super) fn replace(&self, from: &str, to: &str) -> io::Result<()> {
        std::fs::rename(self.path.join(from), self.path.join(to))
    }

    /// Names the folder `from` `to`, where there is nothing yet. Only a program that holds the
    /// records' lock puts something there.
    pub(in super::super) fn rename_folder(&self, from: &str, to: &str) -> io::Result<()> {
        match self.path.join(to).symlink_metadata() {
            Err(error) if error.kind() == ErrorKind::NotFound => self.replace(from, to),
            Err(error) => Err(error),
            Ok(_) => Err(ErrorKind::AlreadyExists.into()),
        }
    }

    pub(in super::super) fn remove_file(&self, name: &str) -> io::Result<()> {
        std::fs::remove_file(self.path.join(name))
    }

    pub(in super::super) fn sync(&self) -> io::Result<()> {
        sync(&self.path)
    }

    /// Keeps every other program that locks the folder out of it.
    pub(in super::super) fn lock(&self) -> io::Result<FileLock> {
        Ok(FileLock::exclusive(file_lock::of_folder(&self.path)?)?)
    }

    /// What to lock for a lock on the file that has this `name` here: a file beside it, since no
    /// one could read a locked one.
    pub(in super::super) fn to_lock(&self, name: &str, _file: &File) -> io::Result<File> {
        file_lock::open(&self.path.join(format!("{name}.lock")))
    }
}
