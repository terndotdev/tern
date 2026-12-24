//! Links on disk. Windows keeps a link to a folder, which may also be a
//! junction, apart from one to a file, and makes and removes each its own
//! way.

#[cfg(windows)]
mod junction;

use std::io;
use std::path::Path;

/// Makes `link` lead to `target`, an absolute path of a file or folder that
/// is there.
#[cfg(unix)]
pub fn make(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// [`make`], but on Windows never a second name for a file, for files that
/// programs replace. [`needs_developer_mode`] says when that is why it
/// failed.
#[cfg(unix)]
pub fn make_lasting(target: &Path, link: &Path) -> io::Result<()> {
    make(target, link)
}

/// Whether Windows made no link to a file since it is not in Developer Mode.
#[cfg(unix)]
pub fn needs_developer_mode(_error: &io::Error) -> bool {
    false
}

/// Makes `link` lead to `target`, an absolute path of a file or folder that
/// is there.
///
/// Windows makes a symlink only in Developer Mode or for an administrator. A
/// junction does the same for a folder and needs neither. A file without
/// that right gets a second name, a hard link: both are one file until a
/// program replaces one of them instead of writing into it.
#[cfg(windows)]
pub fn make(target: &Path, link: &Path) -> io::Result<()> {
    match make_lasting(target, link) {
        Err(error) if needs_developer_mode(&error) => {
            std::fs::hard_link(target, link).map_err(|error| {
                if error.kind() == io::ErrorKind::CrossesDevices {
                    io::Error::new(
                        error.kind(),
                        format!(
                            "Windows links a file from another drive only in Developer Mode. Turn it on in Windows Settings, or keep {} on the same drive.",
                            target.display()
                        ),
                    )
                } else {
                    error
                }
            })
        }
        made => made,
    }
}

/// [`make`], but never a second name for a file, for files that programs
/// replace. [`needs_developer_mode`] says when that is why it failed.
#[cfg(windows)]
pub fn make_lasting(target: &Path, link: &Path) -> io::Result<()> {
    use std::os::windows::fs::{FileTypeExt, symlink_file};

    let is_folder = match std::fs::metadata(target) {
        Ok(metadata) => metadata.is_dir(),
        // A link that leads nowhere still says what it was made for.
        Err(_) => std::fs::symlink_metadata(target)?
            .file_type()
            .is_symlink_dir(),
    };
    if is_folder {
        make_folder(target, link)
    } else {
        symlink_file(target, link)
    }
}

/// Whether Windows made no link to a file since it is not in Developer Mode.
#[cfg(windows)]
pub fn needs_developer_mode(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD;

    error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD.cast_signed())
}

/// Makes `link` lead to the folder at `target`, an absolute path, there or
/// not.
#[cfg(windows)]
pub fn make_folder(target: &Path, link: &Path) -> io::Result<()> {
    // A junction leads only to a drive of this computer.
    if crate::win32::on_share(&target.to_string_lossy()) {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        junction::make(target, link)
    }
}

/// Whether `link` is a link [`make`] made to `target`.
#[cfg(unix)]
pub fn leads_to(link: &Path, target: &Path) -> io::Result<bool> {
    match std::fs::read_link(link) {
        Ok(to) => Ok(to == target),
        // What is no link, or is gone.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::NotFound
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Whether `link` is a link [`make`] made to `target`.
#[cfg(windows)]
pub fn leads_to(link: &Path, target: &Path) -> io::Result<bool> {
    let missing = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => Ok(false),
        _ => Err(error),
    };
    let kind = match std::fs::symlink_metadata(link) {
        Ok(metadata) => metadata.file_type(),
        Err(error) => return missing(error),
    };
    if kind.is_symlink() {
        // Windows keeps a link's path without `..`.
        let target = crate::plain(std::path::absolute(target)?);
        return Ok(crate::plain(std::fs::read_link(link)?) == target);
    }
    if !kind.is_file() {
        return Ok(false);
    }
    same_file::is_same_file(link, target).or_else(missing)
}

/// Removes a link and leaves what it points to.
#[cfg(unix)]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_leads_to_its_file_or_folder_and_goes_without_it() {
        let scratch = tempfile::tempdir().unwrap();
        let root = crate::canonicalize(scratch.path()).unwrap();
        let (folder, file) = (root.join("a folder & 100%"), root.join("notes.txt"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("inside.txt"), "inside").unwrap();
        std::fs::write(&file, "notes").unwrap();
        let (to_folder, to_file) = (root.join("to folder"), root.join("to file"));

        make(&folder, &to_folder).unwrap();
        make(&file, &to_file).unwrap();
        let inside = std::fs::read_to_string(to_folder.join("inside.txt")).unwrap();
        assert_eq!(inside, "inside");
        assert!(leads_to(&to_folder, &folder).unwrap());
        assert!(leads_to(&to_file, &file).unwrap());
        assert!(!leads_to(&to_folder, &root).unwrap());
        assert!(!leads_to(&folder, &folder).unwrap());
        assert!(!leads_to(&root.join("missing"), &file).unwrap());
        // It takes no name that is taken.
        assert!(make(&folder, &to_file).is_err());
        assert!(make(&file, &to_folder).is_err());
        // Writing through a link writes the file it leads to.
        std::fs::write(&to_file, "changed").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed");

        remove(&to_folder).unwrap();
        remove(&to_file).unwrap();
        assert!(folder.join("inside.txt").exists());
        assert!(file.exists());
        assert!(to_folder.symlink_metadata().is_err());
        assert!(to_file.symlink_metadata().is_err());
    }

    /// On Windows a path may hold `/` too, which a junction's own may not.
    #[test]
    fn a_link_leads_to_a_folder_however_its_path_is_written() {
        let scratch = tempfile::tempdir().unwrap();
        let root = crate::canonicalize(scratch.path()).unwrap();
        let (folder, link) = (root.join("config/skills"), root.join("to folder"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("inside.txt"), "inside").unwrap();

        make(&folder, &link).unwrap();
        let inside = std::fs::read_to_string(link.join("inside.txt")).unwrap();
        assert_eq!(inside, "inside");
        assert!(leads_to(&link, &folder).unwrap());
        assert!(leads_to(&link, &root.join("config").join("skills")).unwrap());
        remove(&link).unwrap();
        assert!(folder.join("inside.txt").exists());
    }
}
