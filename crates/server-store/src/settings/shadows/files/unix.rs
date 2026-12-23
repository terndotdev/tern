//! Names are looked up in the open folder, wherever its own name leads now.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::Path;

use rustix::fs::{
    AtFlags, Mode, OFlags, RenameFlags, mkdirat, open, openat, renameat, renameat_with, unlinkat,
};

use crate::file_lock::FileLock;

const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Makes the names in the folder at `path` last through a power loss.
pub(in super::super) fn sync(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

pub(in super::super) struct Folder(File);

impl Folder {
    pub(in super::super) fn open(path: &Path) -> io::Result<Self> {
        Ok(Self(File::from(open(path, FOLDER, Mode::empty())?)))
    }

    pub(super) fn handle(&self) -> &File {
        &self.0
    }

    pub(super) fn folder(&self, name: &OsStr) -> io::Result<Self> {
        Ok(Self(File::from(openat(
            &self.0,
            name,
            FOLDER,
            Mode::empty(),
        )?)))
    }

    pub(super) fn file(&self, name: &str) -> io::Result<File> {
        Ok(File::from(openat(
            &self.0,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?))
    }

    pub(super) fn new_file(&self, name: &str) -> io::Result<File> {
        Ok(File::from(openat(
            &self.0,
            name,
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?))
    }

    /// Makes a folder of the user's alone. It fails where there is something.
    pub(in super::super) fn make_folder(&self, name: &str) -> io::Result<()> {
        Ok(mkdirat(&self.0, name, Mode::RWXU)?)
    }

    /// Puts the file `from` in place of `to`.
    pub(in super::super) fn replace(&self, from: &str, to: &str) -> io::Result<()> {
        Ok(renameat(&self.0, from, &self.0, to)?)
    }

    /// Names the folder `from` `to`, where there is nothing yet.
    pub(in super::super) fn rename_folder(&self, from: &str, to: &str) -> io::Result<()> {
        Ok(renameat_with(
            &self.0,
            from,
            &self.0,
            to,
            RenameFlags::NOREPLACE,
        )?)
    }

    pub(in super::super) fn remove_file(&self, name: &str) -> io::Result<()> {
        Ok(unlinkat(&self.0, name, AtFlags::empty())?)
    }

    pub(in super::super) fn sync(&self) -> io::Result<()> {
        self.0.sync_all()
    }

    /// Keeps every other program that locks the folder out of it.
    pub(in super::super) fn lock(&self) -> io::Result<FileLock> {
        Ok(FileLock::exclusive(self.0.try_clone()?)?)
    }

    /// What to lock for a lock on `file`, which has this `name` here: the file itself.
    pub(in super::super) fn to_lock(&self, _name: &str, file: &File) -> io::Result<File> {
        file.try_clone()
    }
}
