//! Links on disk. Windows keeps a link to a folder, which may also be a
//! junction, apart from one to a file, and removes each its own way.

use std::io;
use std::path::Path;

/// Removes a link and leaves what it points to.
#[cfg(not(windows))]
pub fn remove(link: &Path) -> io::Result<()> {
    std::fs::remove_file(link)
}

/// Removes a link and leaves what it points to.
#[cfg(windows)]
pub fn remove(link: &Path) -> io::Result<()> {
    use std::os::windows::fs::FileTypeExt;

    if std::fs::symlink_metadata(link)?
        .file_type()
        .is_symlink_dir()
    {
        std::fs::remove_dir(link)
    } else {
        std::fs::remove_file(link)
    }
}
