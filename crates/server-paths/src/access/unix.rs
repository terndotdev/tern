//! Owners and modes.

use std::fs::{DirBuilder, File, Metadata, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::SystemTime;

use nix::fcntl::OFlag;
use nix::unistd::{AccessFlags, access, geteuid};

use super::Identity;

/// Opens a file or folder to read, unless `path` is a link.
pub fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        // Opening a pipe someone put there must not wait for its other end.
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path)
}

/// Whether the user may put entries in a folder and take them out.
pub fn may_change(folder: &Path) -> bool {
    access(folder, AccessFlags::W_OK | AccessFlags::X_OK).is_ok()
}

/// Says a file or folder changed just now.
pub fn touch(path: &Path) -> io::Result<()> {
    File::open(path)?.set_modified(SystemTime::now())
}

pub fn identity(file: &File) -> io::Result<Identity> {
    Ok(numbers(&file.metadata()?))
}

/// [`identity`] of what is at `path`, which may be a link.
pub fn identity_at(path: &Path) -> io::Result<Identity> {
    Ok(numbers(&path.symlink_metadata()?))
}

fn numbers(metadata: &Metadata) -> Identity {
    Identity {
        volume: metadata.dev(),
        number: metadata.ino().into(),
    }
}

/// How many names a file has. One the user made has a single one until
/// another program links to it.
pub fn names(file: &File) -> io::Result<u64> {
    Ok(file.metadata()?.nlink())
}

/// Whether the user owns a file or folder.
pub fn is_owned(file: &File) -> io::Result<bool> {
    allows(file, 0)
}

/// Whether the user owns a file or folder, and no one else may read or
/// change it.
pub fn is_private(file: &File) -> io::Result<bool> {
    allows(file, 0o077)
}

/// Whether the user owns a file or folder, and no one else may change it.
pub fn is_users_own(file: &File) -> io::Result<bool> {
    allows(file, 0o022)
}

fn allows(file: &File, not_others: u32) -> io::Result<bool> {
    let metadata = file.metadata()?;
    Ok(metadata.uid() == geteuid().as_raw() && metadata.mode() & not_others == 0)
}

/// Makes a folder only the user may reach. It fails where there is one.
pub fn make_private(folder: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(folder)
}

/// Lets only the user reach a folder that is there.
pub fn keep_private(folder: &Path) -> io::Result<()> {
    std::fs::set_permissions(folder, Permissions::from_mode(0o700))
}

/// Lets only the user reach a file of theirs. It is [`io::ErrorKind::Unsupported`] on a drive that
/// keeps no modes, such as one in FAT.
pub fn keep_file_private(file: &Path) -> io::Result<()> {
    if is_private(&open(file)?)? {
        return Ok(());
    }
    let kept = std::fs::set_permissions(file, Permissions::from_mode(0o600));
    if kept.is_ok() && is_private(&open(file)?)? {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "The drive cannot keep {} from other users of this computer.",
            file.display()
        ),
    ))
}
