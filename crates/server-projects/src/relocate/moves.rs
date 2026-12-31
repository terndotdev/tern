//! Where a path in a project's old folder is now.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The path with the links on the way to it followed, but not one it is itself, and what does not
/// exist kept as named. So a folder that was moved away still gets the path it had, also when a
/// link to its new place stands there.
pub fn former_real_path(path: &Path) -> PathBuf {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return path.to_owned();
    };
    let above =
        tern_server_files::canonicalize(parent).unwrap_or_else(|_| former_real_path(parent));
    above.join(name)
}

fn same_folder(a: &Path, b: &Path) -> bool {
    let real = |path| tern_server_files::canonicalize(path).ok();
    real(a).is_some_and(|a| Some(a) == real(b))
}

/// The folders that moved, each with where it is now. Without any, nothing moved.
#[derive(Debug, Default)]
pub struct Moves {
    pairs: Vec<(PathBuf, PathBuf)>,
    known: RefCell<HashMap<String, Option<String>>>,
}

impl Moves {
    /// Takes in that `old`, however its parent folder is linked, is at `new`.
    pub fn add(&mut self, old: &Path, new: &Path) {
        for old in [old.to_owned(), former_real_path(old)] {
            let pair = (old, new.to_owned());
            if pair.0 != pair.1 && !self.pairs.contains(&pair) {
                self.pairs.push(pair);
            }
        }
    }

    /// Where `path` is now, or `None` when it did not move: it is in none of the folders, it is
    /// still there, as after the user picked a copy, or it did not come along.
    pub fn to(&self, path: &Path) -> Option<PathBuf> {
        self.pairs.iter().find_map(|(old, new)| {
            let rest = path.strip_prefix(old).ok()?;
            // Joining nothing would end the path in a separator.
            let to = if rest.as_os_str().is_empty() {
                new.clone()
            } else {
                new.join(rest)
            };
            (to.exists() && (!path.exists() || same_folder(path, &to))).then_some(to)
        })
    }

    /// [`Self::to`] of a path in a record, which many records may name.
    pub fn text(&self, path: &str) -> Option<String> {
        if self.pairs.is_empty() {
            return None;
        }
        let find = || {
            let to = self.to(Path::new(path))?;
            to.into_os_string().into_string().ok()
        };
        let mut known = self.known.borrow_mut();
        known.entry(path.to_owned()).or_insert_with(find).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_in_a_moved_folder_is_found_in_the_new_one() {
        let scratch = tempfile::tempdir().unwrap();
        let at = |path: &str| scratch.path().join(path);
        std::fs::create_dir_all(at("new/sub")).unwrap();
        let mut moves = Moves::default();
        moves.add(&at("old"), &at("new"));
        assert_eq!(moves.to(&at("old")), Some(at("new")));
        assert_eq!(moves.to(&at("old/sub")), Some(at("new/sub")));
        // It did not come along, or was never in the folder.
        assert_eq!(moves.to(&at("old/left")), None);
        assert_eq!(moves.to(&at("older")), None);
        // A copy: what is at the old place is still what the records mean.
        std::fs::create_dir_all(at("old/sub")).unwrap();
        assert_eq!(moves.to(&at("old/sub")), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_left_at_the_old_place_leads_to_the_new_one() {
        let scratch = tempfile::tempdir().unwrap();
        let at = |path: &str| scratch.path().join(path);
        std::fs::create_dir_all(at("new/sub")).unwrap();
        std::os::unix::fs::symlink(at("new"), at("old")).unwrap();
        let mut moves = Moves::default();
        moves.add(&at("old"), &at("new"));
        assert_eq!(moves.to(&at("old/sub")), Some(at("new/sub")));
        let real = tern_server_files::canonicalize(scratch.path()).unwrap();
        assert_eq!(former_real_path(&at("old")), real.join("old"));
    }
}
