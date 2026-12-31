//! Copies a folder for the server's repairs of a database copied from another base dir: the
//! source is only read, and the copy is a new folder of this base's.

use std::io::{self, Write};
use std::path::Path;

/// Copies `from`'s tree to a new folder `to`, reading `from` only. Links are copied as links,
/// modes are kept, and sockets and pipes are left out. `skip` names entries directly in `from`
/// that stay behind.
pub fn copy(from: &Path, to: &Path, skip: &[&str]) -> io::Result<()> {
    std::fs::create_dir(to)?;
    copy_into(from, to, skip)
}

/// [`copy`] into the folder `to` that is there already, which takes `from`'s mode.
pub fn copy_into(from: &Path, to: &Path, skip: &[&str]) -> io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        if skip.iter().any(|name| entry.file_name() == **name) {
            continue;
        }
        let kind = entry.file_type()?;
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        if kind.is_dir() {
            copy(&source, &target, &[])?;
        } else if kind.is_symlink() {
            copy_link(&source, &target)?;
        } else if kind.is_file() {
            // A clone on APFS, so a large folder costs little.
            std::fs::copy(&source, &target)?;
        }
    }
    std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())
}

#[cfg(unix)]
fn copy_link(source: &Path, target: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(source)?, target)
}

#[cfg(windows)]
fn copy_link(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::fs::{FileTypeExt, symlink_dir, symlink_file};

    let folder = std::fs::symlink_metadata(source)?
        .file_type()
        .is_symlink_dir();
    let link = tern_server_paths::plain(std::fs::read_link(source)?);
    match (folder, link.is_absolute()) {
        // pnpm fills a project with these, and they need no right to be made.
        (true, true) => tern_server_paths::links::make_folder(&link, target),
        (true, false) => symlink_dir(link, target),
        (false, _) => symlink_file(link, target),
    }
}

#[cfg(not(any(unix, windows)))]
fn copy_link(source: &Path, _target: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "{} is a link, and this platform has no way to copy one",
            source.display()
        ),
    ))
}

/// Writes `contents` to `path` through a file beside it that is renamed into place, so a crash
/// leaves the old contents or the new ones, never part of either.
pub fn write_whole(path: &Path, contents: &str) -> io::Result<()> {
    replace(path, |file| file.write_all(contents.as_bytes()))
}

fn replace(
    path: &Path,
    write: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};

    // A writer must never truncate another writer's partial file or follow a
    // pre-existing link. Only remove the file after we created it ourselves.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let partial = path.with_file_name(format!(
        ".{name}.tern-write-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::File::create_new(&partial)?;
    let result = (|| {
        write(&mut file)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&partial, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(partial);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_keeps_a_link_to_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = tern_server_paths::canonicalize(dir.path()).unwrap();
        let (from, store) = (root.join("from"), root.join("store"));
        std::fs::create_dir(&from).unwrap();
        std::fs::create_dir(&store).unwrap();
        tern_server_paths::links::make(&store, &from.join("package")).unwrap();
        std::fs::write(store.join("index.js"), "1").unwrap();

        copy(&from, &root.join("to"), &[]).unwrap();
        let copied = root.join("to/package");
        assert!(tern_server_paths::links::leads_to(&copied, &store).unwrap());
        // One that leads nowhere is copied as well.
        std::fs::remove_dir_all(&store).unwrap();
        copy(&from, &root.join("again"), &[]).unwrap();
        assert!(root.join("again/package").symlink_metadata().is_ok());
    }

    #[test]
    fn a_copy_leaves_skipped_entries_behind() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        std::fs::create_dir_all(from.join("src")).unwrap();
        std::fs::write(from.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(from.join(".git"), "gitdir: /elsewhere\n").unwrap();
        // Only an entry directly in `from` is skipped.
        std::fs::write(from.join("src/.git"), "gitdir: /nested\n").unwrap();

        copy(&from, &to, &[".git"]).unwrap();
        assert_eq!(
            std::fs::read_to_string(to.join("src/main.rs")).unwrap(),
            "fn main() {}\n"
        );
        assert!(!to.join(".git").exists());
        assert!(to.join("src/.git").exists());
        // The destination must be new.
        assert!(copy(&from, &to, &[]).is_err());
    }

    #[test]
    fn a_copy_keeps_a_relative_link_as_it_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        std::fs::create_dir_all(from.join("src")).unwrap();
        std::fs::write(from.join("src/main.rs"), "fn main() {}\n").unwrap();
        for target in ["src", "src/main.rs"] {
            let target = std::path::PathBuf::from_iter(target.split('/'));
            tern_server_paths::testing::link(&target, &from.join("link")).unwrap();
            copy(&from, &to, &[]).unwrap();
            assert_eq!(std::fs::read_link(to.join("link")).unwrap(), target);
            tern_server_paths::links::remove(&from.join("link")).unwrap();
            std::fs::remove_dir_all(&to).unwrap();
        }
    }

    // Not on Windows: a file has no mode there.
    #[cfg(unix)]
    #[test]
    fn a_copy_keeps_modes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        std::fs::create_dir(&from).unwrap();
        std::fs::write(from.join("run.sh"), "#!/bin/sh\n").unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        for (path, mode) in [(from.join("run.sh"), 0o755), (from.clone(), 0o750)] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        copy(&from, &to, &[]).unwrap();
        assert_eq!((mode(&to), mode(&to.join("run.sh"))), (0o750, 0o755));
    }

    #[test]
    fn a_failed_partial_write_preserves_the_last_complete_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note");
        write_whole(&path, "saved").unwrap();
        let result = replace(&path, |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("simulated write failure"))
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "saved");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        write_whole(&path, "retry").unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "retry");
    }

    #[test]
    fn overlapping_writes_do_not_publish_each_others_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note");
        replace(&path, |file| {
            file.write_all(b"first")?;
            write_whole(&path, "second")?;
            file.write_all(b" complete")?;
            assert_eq!(std::fs::read_to_string(&path)?, "second");
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "first complete");
    }
}
