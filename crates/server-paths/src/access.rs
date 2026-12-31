//! Whom a file or folder lets in, and which file it is wherever it is named.
//!
//! tern keeps sign-ins, and the programs it installs, where only the user
//! may reach or change them. Unix says who that is by an owner and a mode,
//! Windows by an owner and an access list. SYSTEM and administrators, who
//! may take any file, count as the user on Windows as root does on Unix.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

use std::io;
use std::path::Path;

#[cfg(windows)]
pub use platform::{PipeAccess, is_users_pipe};
pub use platform::{
    identity, identity_at, is_owned, is_private, is_users_own, keep_file_private, keep_private,
    make_private, may_change, names, open, touch,
};

/// Which file one is, on this computer and while it is not deleted: the
/// volume it is on and its number there. Links to it have the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Identity {
    pub volume: u64,
    pub number: u128,
}

/// Makes a folder only the user may reach, and so any above it that is not
/// there. One that is there stays as it is.
pub fn make_private_all(folder: &Path) -> io::Result<()> {
    let made = match make_private(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            make_private_all(folder.parent().ok_or(error)?)?;
            make_private(folder)
        }
        made => made,
    };
    match made {
        Err(_) if folder.is_dir() => Ok(()),
        made => made,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_folder_is_the_users_alone() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("a/private");
        make_private_all(&folder).unwrap();
        make_private_all(&folder).unwrap();
        assert!(make_private(&folder).is_err());
        let opened = open(&folder).unwrap();
        assert!(is_private(&opened).unwrap());
        assert!(is_users_own(&opened).unwrap());
    }

    #[test]
    fn a_file_is_known_by_every_name_it_has() {
        let scratch = tempfile::tempdir().unwrap();
        let [one, two, other] = ["one", "two", "other"].map(|name| scratch.path().join(name));
        std::fs::write(&one, "one").unwrap();
        std::fs::write(&other, "one").unwrap();
        assert_eq!(names(&open(&one).unwrap()).unwrap(), 1);
        std::fs::hard_link(&one, &two).unwrap();
        assert_eq!(names(&open(&one).unwrap()).unwrap(), 2);
        assert_eq!(identity_at(&one).unwrap(), identity_at(&two).unwrap());
        assert_ne!(identity_at(&one).unwrap(), identity_at(&other).unwrap());
    }

    #[test]
    fn a_folder_that_is_there_may_be_changed_and_one_that_is_not_may_not() {
        let scratch = tempfile::tempdir().unwrap();
        assert!(may_change(scratch.path()));
        assert!(!may_change(&scratch.path().join("gone")));
        assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 0);
    }

    /// Root may change any folder, so there the mode says nothing.
    // Not on Windows: a program of an administrator, as on CI, may open a folder that refuses it.
    #[cfg(unix)]
    #[test]
    fn a_folder_without_the_users_write_permission_may_not_be_changed() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("locked");
        std::fs::create_dir(&folder).unwrap();
        let mode = |mode| {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o555);
        assert_eq!(may_change(&folder), nix::unistd::geteuid().is_root());
        mode(0o755);
        assert!(may_change(&folder));
    }

    #[test]
    fn a_touched_folder_changed_just_now() {
        let folder = tempfile::tempdir().unwrap();
        let changed = || folder.path().metadata().unwrap().modified().unwrap();
        let before = changed();
        std::thread::sleep(std::time::Duration::from_millis(50));
        touch(folder.path()).unwrap();
        assert!(changed() > before);
    }

    #[test]
    fn a_link_is_not_opened_in_place_of_what_it_leads_to() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        let link = scratch.path().join("link");
        crate::links::make(&folder, &link).unwrap();
        assert!(open(&link).is_err());
        assert_ne!(identity_at(&link).unwrap(), identity_at(&folder).unwrap());
    }

    #[test]
    fn letting_others_in_is_seen_and_taken_back() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("folder");
        make_private(&folder).unwrap();
        let seen = |change: Option<bool>| {
            if let Some(change) = change {
                crate::testing::let_others_in(&folder, change).unwrap();
            }
            let opened = open(&folder).unwrap();
            (is_private(&opened).unwrap(), is_users_own(&opened).unwrap())
        };
        assert_eq!(seen(None), (true, true));
        assert_eq!(seen(Some(false)), (false, true));
        assert_eq!(seen(Some(true)), (false, false));
        keep_private(&folder).unwrap();
        assert_eq!(seen(None), (true, true));
    }

    #[test]
    fn a_file_is_kept_private_where_others_reach_its_folder() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        crate::testing::let_others_in(&folder, false).unwrap();
        let file = folder.join("file");
        std::fs::write(&file, "secret").unwrap();
        #[cfg(unix)]
        crate::testing::let_others_in(&file, false).unwrap();
        let private = || is_private(&open(&file).unwrap()).unwrap();
        assert!(!private());
        // Also while it is open to write, as a new file is.
        let mut writing = std::fs::File::options().append(true).open(&file).unwrap();
        keep_file_private(&file).unwrap();
        assert!(private());
        std::io::Write::write_all(&mut writing, b"s").unwrap();
        keep_file_private(&file).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "secrets");
        assert!(!is_private(&open(&folder).unwrap()).unwrap());
    }

    // Not on macOS, Linux: the mode of a file says it there for that file alone.
    #[cfg(windows)]
    #[test]
    fn a_file_lets_in_whom_its_folder_does() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("folder");
        make_private(&folder).unwrap();
        let file = folder.join("file");
        std::fs::write(&file, "secret").unwrap();
        let private = || is_private(&open(&file).unwrap()).unwrap();
        assert!(private());
        crate::testing::let_others_in(&folder, false).unwrap();
        assert!(!private());
        keep_private(&folder).unwrap();
        assert!(private());
    }
}
