//! Files that are one with the default home's by a second name, a hard link.
//! A program that replaces a file instead of writing into it, as Claude Code
//! does with `settings.json`, leaves the other name with the old text, so
//! tern joins them again before a switch: the one written last stays.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The list of them in an account folder. A file that is not in it is the
/// folder's own.
const LIST: &str = ".tern-links.json";

pub struct SecondNames {
    list: PathBuf,
    names: BTreeSet<String>,
}

impl SecondNames {
    pub fn read(folder: &Path) -> io::Result<Self> {
        let list = folder.join(LIST);
        let names = match fs::read(&list) {
            Ok(text) => serde_json::from_slice(&text)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeSet::new(),
            Err(error) => return Err(error),
        };
        Ok(Self { list, names })
    }

    pub fn holds(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    /// Lists `name`, on disk before the file has it.
    pub fn add(&mut self, name: &str) -> io::Result<()> {
        if self.names.insert(name.to_owned()) {
            fs::write(&self.list, serde_json::to_vec(&self.names)?)?;
        }
        Ok(())
    }
}

/// Gives the file at `file` the second name `name`. A file the user keeps
/// elsewhere, behind a link, is named itself.
pub fn one_file(file: &Path, name: &Path) -> io::Result<()> {
    fs::hard_link(fs::canonicalize(file)?, name)
}

/// Makes `own` and `shared` one file again: the one written last takes the
/// other's place. A file gone from one side stays gone there, and on the
/// other, which may hold the only copy, it stays.
pub fn rejoin(own: &Path, shared: &Path) -> io::Result<()> {
    let (Some(own_at), Some(shared_at)) = (written(own)?, written(shared)?) else {
        return Ok(());
    };
    if same_file::is_same_file(own, shared)? {
        return Ok(());
    }
    let shared = fs::canonicalize(shared)?;
    let (kept, replaced) = if own_at > shared_at {
        (own, &*shared)
    } else {
        (&*shared, own)
    };
    // Named beside it first, so its place is never empty.
    let mut beside = OsString::from(".tern-link-");
    beside.push(replaced.file_name().unwrap_or_default());
    let beside = replaced.with_file_name(beside);
    match fs::remove_file(&beside) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::hard_link(kept, &beside)?;
    fs::rename(&beside, replaced).inspect_err(|_| {
        let _ = fs::remove_file(&beside);
    })
}

/// When the file at `path` was last written, or `None` when it is gone.
fn written(path: &Path) -> io::Result<Option<SystemTime>> {
    match fs::metadata(path) {
        Ok(metadata) => metadata.modified().map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Writes `path` as Claude Code does, through a file renamed over it,
    /// `seconds` from now.
    fn replace(path: &Path, text: &str, seconds: u64) {
        let new = path.with_extension("new");
        fs::write(&new, text).unwrap();
        fs::File::options()
            .write(true)
            .open(&new)
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(seconds))
            .unwrap();
        fs::rename(new, path).unwrap();
    }

    #[test]
    fn what_was_written_last_on_either_side_becomes_the_one_file() {
        let scratch = tempfile::tempdir().unwrap();
        let shared = scratch.path().join("shared.json");
        let own = scratch.path().join("own.json");
        let read = |path: &Path| fs::read_to_string(path).unwrap();
        fs::write(&shared, "first").unwrap();
        one_file(&shared, &own).unwrap();
        // Written into, both change by themselves.
        fs::write(&own, "both").unwrap();
        rejoin(&own, &shared).unwrap();
        assert_eq!(read(&shared), "both");

        replace(&shared, "the default account's", 1_000);
        replace(&own, "this account's", 2_000);
        rejoin(&own, &shared).unwrap();
        assert_eq!(read(&shared), "this account's");
        assert!(same_file::is_same_file(&own, &shared).unwrap());

        replace(&shared, "the default account's again", 3_000);
        rejoin(&own, &shared).unwrap();
        assert_eq!(read(&own), "the default account's again");
        assert!(same_file::is_same_file(&own, &shared).unwrap());

        // The last copy is never taken away.
        fs::remove_file(&shared).unwrap();
        rejoin(&own, &shared).unwrap();
        assert_eq!(read(&own), "the default account's again");
        assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_folder_remembers_which_files_have_a_second_name() {
        let folder = tempfile::tempdir().unwrap();
        let mut names = SecondNames::read(folder.path()).unwrap();
        assert!(!names.holds("settings.json"));
        names.add("settings.json").unwrap();
        let names = SecondNames::read(folder.path()).unwrap();
        assert!(names.holds("settings.json"));
        assert!(!names.holds("CLAUDE.md"));
    }
}
