//! The folders a reservation's records and home are in. A name in one is
//! looked up without following a link, and what is not the user's alone is
//! refused.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use tern_server_paths::access::{self, Identity};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(super) use unix::{Folder, sync};
#[cfg(windows)]
pub(super) use windows::{Folder, sync};

pub(super) fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub(super) fn require(ok: bool) -> io::Result<()> {
    if ok { Ok(()) } else { Err(invalid()) }
}

impl Folder {
    /// Opens `path` one name at a time from the root, so none of it is a link.
    pub(super) fn from_root(path: &Path) -> io::Result<Self> {
        let mut parts = path.components().peekable();
        let mut root = PathBuf::new();
        while let Some(part) =
            parts.next_if(|part| matches!(part, Component::Prefix(_) | Component::RootDir))
        {
            root.push(part);
        }
        require(root.is_absolute() && path.parent().is_some())?;
        let mut current = Self::open(&root)?;
        for part in parts {
            let Component::Normal(name) = part else {
                return Err(invalid());
            };
            current = current.folder(name)?;
        }
        Ok(current)
    }

    /// The folder `name` in this one, which must be the user's alone.
    pub(super) fn private_folder(&self, name: &str) -> io::Result<Self> {
        let folder = self.folder(name.as_ref())?;
        folder.require_private()?;
        Ok(folder)
    }

    /// The file `name` in this folder, which must be the user's alone and have no other name.
    pub(super) fn private_file(&self, name: &str) -> io::Result<File> {
        let file = self.file(name)?;
        require(
            file.metadata()?.is_file() && access::is_private(&file)? && access::names(&file)? == 1,
        )?;
        Ok(file)
    }

    /// Writes a file of the user's alone where there is none.
    pub(super) fn create(&self, name: &str, contents: &[u8]) -> io::Result<()> {
        let mut file = self.new_file(name)?;
        file.write_all(contents)?;
        file.sync_all()
    }

    pub(super) fn require_private(&self) -> io::Result<()> {
        require(access::is_private(self.handle())?)
    }

    /// Refuses a folder someone else can change, though others may read it.
    pub(super) fn require_users_own(&self) -> io::Result<()> {
        require(access::is_users_own(self.handle())?)
    }

    pub(super) fn identity(&self) -> io::Result<Identity> {
        access::identity(self.handle())
    }
}
