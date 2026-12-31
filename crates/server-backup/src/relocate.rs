//! Moving what an import replaces out of the way, what it brings in place, and both back again,
//! to another disk too: one mounted in tern's folders, or another drive a link there leads to.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tern_server_paths::{access, links, when_free};

/// How long an import waits for another program to let go of a file: the server that ran before
/// may still be ending, and a virus scanner reads what was just written.
pub const WAIT: Duration = Duration::from_secs(10);

/// A folder beside a place, for what is on its way there from another disk, or from there to one:
/// it holds what has not all arrived, or is not all removed.
const MOVING: &str = ".tern-moving";

pub fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Removes a file or folder, if there is one.
pub fn remove(path: &Path) -> io::Result<()> {
    let removed = when_free(WAIT, || match path.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    });
    match removed {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Moves a file or folder to where nothing is, making the folders above it. At every moment it is
/// whole at `from`, at `to` or at both, so after a stop in the middle one of them can be trusted.
pub fn relocate(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(above(to))?;
    match when_free(WAIT, || rename(from, to)) {
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => carry(from, to),
        moved => moved,
    }
}

/// Clears what a move to or from `path` left beside it when tern stopped in the middle.
pub fn clear(path: &Path) {
    let moving = above(path).join(MOVING);
    if let Err(error) = remove(&moving) {
        tracing::warn!(%error, folder = %moving.display(), "cannot clear a move that broke off");
    }
}

fn above(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

/// [`relocate`] to another disk, where nothing moves at once. So a copy is made beside `to` and
/// takes its place whole, and what is at `from` steps aside whole before it is removed.
fn carry(from: &Path, to: &Path) -> io::Result<()> {
    let arriving = Aside::beside(to)?;
    copy(from, &arriving.place)?;
    when_free(WAIT, || rename(&arriving.place, to))?;
    drop(arriving);
    let left = Aside::beside(from).and_then(|leaving| {
        // Removed with its folder.
        when_free(WAIT, || rename(from, &leaving.place))
    });
    if left.is_err()
        && let Err(error) = remove(to)
    {
        tracing::warn!(%error, "cannot remove the copy of what could not be moved");
    }
    left
}

/// A [`MOVING`] folder, gone with all that is in it when this is dropped.
struct Aside {
    folder: PathBuf,
    /// Where the one thing in it goes.
    place: PathBuf,
}

impl Aside {
    fn beside(path: &Path) -> io::Result<Self> {
        let folder = above(path).join(MOVING);
        // One from a move that broke off.
        remove(&folder)?;
        access::make_private(&folder)?;
        let place = folder.join("whole");
        Ok(Self { folder, place })
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        clear(&self.folder);
    }
}

/// Copies a file, a link, or a folder with all that is in it, and has the disk write it down.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let mut folders = Vec::new();
    let mut waiting = vec![(from.to_owned(), to.to_owned())];
    while let Some((from, to)) = waiting.pop() {
        let metadata = from.symlink_metadata()?;
        if metadata.is_symlink() {
            copy_link(&from, &to)?;
        } else if metadata.is_dir() {
            access::make_private(&to)?;
            for entry in fs::read_dir(&from)? {
                let name = entry?.file_name();
                waiting.push((from.join(&name), to.join(&name)));
            }
            folders.push((to, metadata.permissions()));
        } else if metadata.is_file() {
            copy_file(&from, &to)?;
        } else {
            let message = format!("{} is neither a file nor a folder.", from.display());
            return Err(io::Error::new(io::ErrorKind::Unsupported, message));
        }
    }
    // Last, since one may let nothing be put into the folder.
    for (folder, permissions) in folders.into_iter().rev() {
        fs::set_permissions(folder, permissions)?;
    }
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = File::open(from)?;
    let mut copy = File::create_new(to)?;
    io::copy(&mut source, &mut copy)?;
    copy.set_permissions(source.metadata()?.permissions())?;
    copy.sync_all()
}

/// Makes the link at `from` again at `to`. Where Windows does not let the user make one to a
/// file, what is in the file goes along instead.
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    match links::make_lasting(&fs::read_link(from)?, to) {
        Err(_) if from.is_file() => copy_file(from, to),
        made => made,
    }
}

/// [`fs::rename`], which in tests knows of another disk.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    testing::refuse_between_disks(from, to)?;
    fs::rename(from, to)
}

#[cfg(test)]
pub mod testing {
    use std::cell::RefCell;

    use super::*;

    thread_local! {
        static DISK: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    /// Another disk, there for this test's moves until this is dropped.
    pub struct Disk;

    impl Disk {
        /// Has `folder` be on a disk of its own.
        pub fn at(folder: &Path) -> Self {
            DISK.set(Some(folder.to_owned()));
            Self
        }
    }

    impl Drop for Disk {
        fn drop(&mut self) {
            DISK.set(None);
        }
    }

    pub(super) fn refuse_between_disks(from: &Path, to: &Path) -> io::Result<()> {
        let is_apart = |disk: &PathBuf| from.starts_with(disk) != to.starts_with(disk);
        if DISK.with_borrow(|disk| disk.as_ref().is_some_and(is_apart)) {
            return Err(io::ErrorKind::CrossesDevices.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tern_server_paths::testing::{Right, keep_from_user, link};

    use super::testing::Disk;
    use super::*;

    /// Two folders on disks of their own.
    fn disks() -> (tempfile::TempDir, [PathBuf; 2], Disk) {
        let scratch = tempfile::tempdir().unwrap();
        let folders = ["here", "there"].map(|name| scratch.path().join(name));
        for folder in &folders {
            fs::create_dir(folder).unwrap();
        }
        let disk = Disk::at(&folders[1]);
        (scratch, folders, disk)
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(above(path)).unwrap();
        fs::write(path, text).unwrap();
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        let mut names: Vec<String> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_folder_goes_to_another_disk_with_all_that_is_in_it_and_back() {
        let (_scratch, [here, there], _disk) = disks();
        let (from, to) = (here.join("attachments"), there.join("kept/attachments"));
        write(&from.join("t1/shot.png"), "a picture");
        write(&from.join("t1/deep/er/notes.md"), "notes");
        fs::create_dir(from.join("empty")).unwrap();
        for (from, to) in [(&from, &to), (&to, &from)] {
            relocate(from, to).unwrap();
            assert!(!exists(from));
            assert_eq!(names(to), ["empty", "t1"]);
            assert_eq!(names(&to.join("empty")), [""; 0]);
            let read = |path: &str| fs::read_to_string(to.join(path)).unwrap();
            assert_eq!(read("t1/shot.png"), "a picture");
            assert_eq!(read("t1/deep/er/notes.md"), "notes");
        }
        // Nothing of the moves is left beside either place.
        assert_eq!(names(&here), ["attachments"]);
        assert_eq!(names(&there.join("kept")), [""; 0]);
    }

    #[test]
    fn a_file_goes_to_another_disk_over_what_a_move_that_broke_off_left() {
        let (_scratch, [here, there], _disk) = disks();
        let (from, to) = (here.join("a.json"), there.join("a.json"));
        write(&from, "whole");
        write(&there.join(MOVING).join("whole"), "ha");
        relocate(&from, &to).unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "whole");
        assert_eq!(
            (names(&here), names(&there)),
            (vec![], vec!["a.json".into()])
        );
    }

    #[test]
    fn a_move_that_fails_leaves_everything_where_it_was() {
        let (_scratch, [here, there], _disk) = disks();
        let from = here.join("workflows");
        write(&from.join("ship.json"), "{}");
        // No disk takes the name, which shows once the copy is made.
        relocate(&from, &there.join("work\0flows")).unwrap_err();
        relocate(&here.join("gone"), &there.join("gone")).unwrap_err();
        assert_eq!(names(&from), ["ship.json"]);
        assert_eq!((names(&here), names(&there)), {
            (vec!["workflows".to_owned()], vec![])
        });
    }

    #[test]
    fn what_cannot_leave_its_disk_is_not_left_on_both() {
        let (_scratch, [here, there], _disk) = disks();
        let folder = here.join("locked");
        write(&folder.join("a/b"), "mine");
        let kept = keep_from_user(&folder, Right::Add).unwrap();
        // Root may change any folder.
        let is_root = fs::create_dir(folder.join("made")).is_ok();
        let moved = relocate(&folder.join("a"), &there.join("a"));
        drop(kept);
        assert_eq!(moved.is_ok(), is_root);
        assert_eq!(exists(&folder.join("a/b")), !is_root);
        assert_eq!(exists(&there.join("a/b")), is_root);
        assert!(!exists(&there.join(MOVING)));
    }

    #[test]
    fn a_link_goes_along_to_another_disk_without_what_it_leads_to() {
        let (_scratch, [here, there], _disk) = disks();
        let (from, to) = (here.join("a"), there.join("a"));
        write(&from.join("notes.md"), "notes");
        write(&here.join("outside/b"), "mine");
        link(&here.join("outside"), &from.join("link")).unwrap();
        relocate(&from, &to).unwrap();
        assert!(links::leads_to(&to.join("link"), &here.join("outside")).unwrap());
        assert_eq!(fs::read_to_string(here.join("outside/b")).unwrap(), "mine");
    }

    #[test]
    fn a_link_to_a_file_goes_along_as_a_link() {
        let (_scratch, [here, there], _disk) = disks();
        let (from, to) = (here.join("a"), there.join("a"));
        write(&from.join("notes.md"), "notes");
        write(&here.join("outside"), "mine");
        link(&here.join("outside"), &from.join("link")).unwrap();
        relocate(&from, &to).unwrap();
        assert_eq!(
            fs::read_link(to.join("link")).unwrap(),
            here.join("outside")
        );
        assert_eq!(fs::read_to_string(here.join("outside")).unwrap(), "mine");
    }

    // Not on Windows: a file has no mode there.
    #[cfg(unix)]
    #[test]
    fn modes_go_along_to_another_disk() {
        use std::os::unix::fs::PermissionsExt;

        let (_scratch, [here, there], _disk) = disks();
        let (from, to) = (here.join("a"), there.join("a"));
        write(&from.join("run.sh"), "#!/bin/sh\n");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        fs::set_permissions(from.join("run.sh"), fs::Permissions::from_mode(0o750)).unwrap();
        fs::set_permissions(&from, fs::Permissions::from_mode(0o710)).unwrap();
        relocate(&from, &to).unwrap();
        assert_eq!((mode(&to), mode(&to.join("run.sh"))), (0o710, 0o750));
    }
}
