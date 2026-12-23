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
    identity, identity_at, is_owned, is_private, is_users_own, keep_private, make_private, names,
    open,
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
    fn a_link_is_not_opened_in_place_of_what_it_leads_to() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        let link = scratch.path().join("link");
        crate::links::make(&folder, &link).unwrap();
        assert!(open(&link).is_err());
        assert_ne!(identity_at(&link).unwrap(), identity_at(&folder).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_mode_that_lets_others_in_is_seen_and_taken_back() {
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path();
        let mode = |mode| {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
            let opened = open(folder).unwrap();
            (is_private(&opened).unwrap(), is_users_own(&opened).unwrap())
        };
        assert_eq!(mode(0o755), (false, true));
        assert_eq!(mode(0o777), (false, false));
        keep_private(folder).unwrap();
        assert!(is_private(&open(folder).unwrap()).unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn an_access_list_that_lets_others_in_is_seen_and_taken_back() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("folder");
        make_private(&folder).unwrap();
        let file = folder.join("file");
        std::fs::write(&file, "secret").unwrap();
        let grant = |rights: &str| {
            let status = std::process::Command::new("icacls")
                .arg(&folder)
                .arg("/grant")
                // Everyone, by the number every language of Windows knows.
                .arg(format!("*S-1-1-0:(OI)(CI){rights}"))
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
        };
        let seen = || {
            [&folder, &file].map(|path| {
                let opened = open(path).unwrap();
                (is_private(&opened).unwrap(), is_users_own(&opened).unwrap())
            })
        };
        assert_eq!(seen(), [(true, true); 2]);
        grant("R");
        assert_eq!(seen(), [(false, true); 2]);
        grant("M");
        assert_eq!(seen(), [(false, false); 2]);
        keep_private(&folder).unwrap();
        assert_eq!(seen(), [(true, true); 2]);
    }
}
