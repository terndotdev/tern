//! WebKit takes paths, so check both names again after preparing both stores.
//! Never use those names to change permissions.

use std::fs::DirBuilder;
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use rustix::fs::{Mode, OFlags, Stat, chmod, fstat, fstatfs, lstat, mkdirat, open, openat};
use rustix::io::Errno;
use rustix::process::geteuid;

const DIRECTORY: OFlags = OFlags::PATH
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) struct Folder<'a> {
    path: &'a Path,
    parent: OwnedFd,
    profile: OwnedFd,
}

impl<'a> Folder<'a> {
    pub(super) fn prepare(path: &'a Path) -> io::Result<Self> {
        let parent = path.parent().ok_or(ErrorKind::InvalidInput)?;
        let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        let parent = open(parent, DIRECTORY, Mode::empty())?;
        owned(&parent)?;
        // mkdirat applies the mode at creation, even under a permissive umask.
        match mkdirat(&parent, name, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        let profile = openat(&parent, name, DIRECTORY, Mode::empty())?;
        let folder = Self {
            path,
            parent,
            profile,
        };
        folder.keep_private()?;
        Ok(folder)
    }

    fn keep_private(&self) -> io::Result<()> {
        let mode = owned(&self.profile)?;
        if mode == Mode::RWXU {
            return Ok(());
        }
        // O_PATH also pins an old store the owner cannot currently read.
        // fchmod does not take O_PATH descriptors, but procfs names precisely
        // that open directory even if someone exchanges the path for a link.
        let pinned = format!("/proc/self/fd/{}", self.profile.as_raw_fd());
        let changed = chmod(pinned, Mode::RWXU);
        if !mode_applied(&self.profile, mode, changed)? {
            eprintln!(
                "tern: This drive cannot make the browser profile private. Other users may be able to read its cookies and site data."
            );
        }
        Ok(())
    }

    /// WebKit opens these by name. Refuse a replacement even if the new
    /// parent is a symlink to the same profile.
    pub(super) fn check(&self) -> io::Result<()> {
        let parent = self.path.parent().ok_or(ErrorKind::InvalidInput)?;
        if !same(fstat(&self.parent)?, lstat(parent)?)
            || !same(fstat(&self.profile)?, lstat(self.path)?)
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        Ok(())
    }
}

fn same(opened: Stat, current: Stat) -> bool {
    opened.st_dev == current.st_dev
        && opened.st_ino == current.st_ino
        && current.st_uid == geteuid().as_raw()
}

fn owned(directory: &OwnedFd) -> io::Result<Mode> {
    let stat = fstat(directory)?;
    if stat.st_uid != geteuid().as_raw() {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(Mode::from_raw_mode(stat.st_mode))
}

/// Some drives accept chmod but keep their mount-wide mode. Only tolerate
/// that or an unsupported operation. In particular, EPERM on a normal Unix
/// file system is a real failure.
fn mode_applied(
    directory: &OwnedFd,
    before: Mode,
    changed: rustix::io::Result<()>,
) -> io::Result<bool> {
    match changed {
        Ok(()) => match owned(directory)? {
            Mode::RWXU => Ok(true),
            after if after == before => Ok(false),
            _ => Err(ErrorKind::PermissionDenied.into()),
        },
        Err(Errno::NOTSUP) => Ok(false),
        // MSDOS_SUPER_MAGIC and EXFAT_SUPER_MAGIC, from linux/magic.h.
        Err(Errno::PERM) if matches!(fstatfs(directory)?.f_type, 0x4d44 | 0x2011_bab0) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};

    #[test]
    fn new_and_old_stores_are_private_without_changing_their_parents_or_contents() {
        let root = tempfile::tempdir().unwrap();
        let mode = |path: &Path| path.metadata().unwrap().mode() & 0o7777;
        for base in ["data", "cache"] {
            let xdg = root.path().join(base);
            let parent = xdg.join("tern");
            fs::create_dir_all(&parent).unwrap();
            for dir in [&xdg, &parent] {
                fs::set_permissions(dir, Permissions::from_mode(0o755)).unwrap();
            }
            for name in ["preview", "preview-0123456789abcdef0123456789abcdef"] {
                let path = parent.join(name);
                Folder::prepare(&path).unwrap().check().unwrap();
                assert_eq!(mode(&path), 0o700);
                let cookie = path.join("cookies.sqlite");
                fs::write(&cookie, b"test marker").unwrap();
                fs::set_permissions(&cookie, Permissions::from_mode(0o644)).unwrap();
                fs::set_permissions(&path, Permissions::from_mode(0o755)).unwrap();
                Folder::prepare(&path).unwrap().check().unwrap();
                assert_eq!(mode(&path), 0o700);
                assert_eq!(mode(&cookie), 0o644);
                assert_eq!(fs::read(cookie).unwrap(), b"test marker");
            }
            assert_eq!(mode(&xdg), 0o755);
            assert_eq!(mode(&parent), 0o755);
        }
    }

    #[test]
    fn replacing_either_directory_cannot_redirect_chmod_or_open_the_session() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("tern");
        let path = parent.join("preview");
        let outside = root.path().join("elsewhere");
        fs::create_dir(&outside).unwrap();
        fs::set_permissions(&outside, Permissions::from_mode(0o755)).unwrap();
        let folder = Folder::prepare(&path).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o755)).unwrap();
        fs::rename(&path, parent.join("old")).unwrap();
        symlink(&outside, &path).unwrap();
        folder.keep_private().unwrap();
        assert!(folder.check().is_err());
        assert!(Folder::prepare(&path).is_err());
        assert_eq!(outside.metadata().unwrap().mode() & 0o777, 0o755);

        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(folder.check().is_err());
        fs::remove_dir(&path).unwrap();
        fs::rename(parent.join("old"), &path).unwrap();
        fs::rename(&parent, root.path().join("moved")).unwrap();
        symlink(root.path().join("moved"), &parent).unwrap();
        assert!(folder.check().is_err());
        assert!(Folder::prepare(&path).is_err());
    }

    #[test]
    fn only_a_drive_without_modes_can_leave_the_profile_readable() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("preview");
        fs::write(&path, b"wrong kind").unwrap();
        assert!(Folder::prepare(&path).is_err());
        fs::set_permissions(root.path(), Permissions::from_mode(0o755)).unwrap();
        let folder = open(root.path(), DIRECTORY, Mode::empty()).unwrap();
        let before = owned(&folder).unwrap();
        assert!(!mode_applied(&folder, before, Ok(())).unwrap());
        assert!(!mode_applied(&folder, before, Err(Errno::NOTSUP)).unwrap());
        for error in [Errno::PERM, Errno::ACCESS, Errno::IO, Errno::ROFS] {
            assert_eq!(
                mode_applied(&folder, before, Err(error))
                    .unwrap_err()
                    .raw_os_error(),
                Some(error.raw_os_error())
            );
        }
    }
}
