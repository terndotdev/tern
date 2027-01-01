//! Claude Code's memory of a project, brought along to the folder the project was moved to.
//!
//! Claude Code keeps it in `projects/<name>/memory` of its config folder, and names the folder
//! after the path of the project: of the repository's own checkout, which all its worktrees
//! share, or of the project's folder outside Git. So a moved project starts without one.
//!
//! The memory is copied and the old one stays. It is copied only where the new path has none, and
//! appears there whole or not at all.
//!
//! Claude Code does not document the name ([`folder_name`]). When it changes, no folder is found
//! by it and nothing is copied.

use std::io;
use std::path::{Path, PathBuf};

use tern_protocol::project::MemoryLeft;

use super::moves::former_real_path;
use super::repository::Checkout;

/// The longest name Claude Code writes in full. A longer one ends in a hash of its own.
const NAME_MAX: usize = 200;

/// The name of the folder in `projects` for the project at `path`, a real path: each UTF-16 unit
/// that is no ASCII letter or digit is a `-`. `None` for one whose name tern does not know.
///
/// Read from the Claude Agent SDK 0.3.321, which looks sessions up by it.
fn folder_name(path: &Path) -> Option<String> {
    let path = composed(path.to_str()?);
    let kept = |unit: u16| {
        char::from_u32(unit.into())
            .filter(char::is_ascii_alphanumeric)
            .unwrap_or('-')
    };
    let name: String = path.encode_utf16().map(kept).collect();
    (name.len() <= NAME_MAX).then_some(name)
}

/// `text` with its letters composed, as Claude Code has a path on macOS, whose file systems take a
/// name either way. Elsewhere the two are different names.
#[cfg(target_os = "macos")]
fn composed(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization as _;

    text.nfc().collect()
}

#[cfg(not(target_os = "macos"))]
fn composed(text: &str) -> String {
    text.to_owned()
}

/// The folders a project's memory may have been named after, before it moved from `old` to `new`,
/// with the one it is named after now. `None` when the memory is not the moved folder's: that of
/// a worktree made beside a repository's own checkout is the checkout's.
pub fn roots(
    old: &Path,
    new: &Path,
    checkout: Option<&Checkout>,
) -> Option<(Vec<PathBuf>, PathBuf)> {
    let real = tern_server_files::canonicalize(new).ok()?;
    let (top, below) = match checkout {
        Some(checkout) if checkout.is_linked => return None,
        Some(checkout) => (
            checkout.top.clone(),
            real.strip_prefix(&checkout.top).ok()?.to_owned(),
        ),
        None => (real, PathBuf::new()),
    };
    // A project below the top of its repository was as far below the old one's.
    let above = below.components().count();
    if !old.ends_with(&below) {
        return None;
    }
    let old = old.ancestors().nth(above)?;
    // What is still there without a repository was never the top of one.
    if above > 0 && old.exists() && !old.join(".git").exists() {
        return None;
    }
    let mut roots = Vec::new();
    // The folder may have been a link itself, to where the project was.
    if let Ok(target) = std::fs::read_link(old) {
        let target = old.parent().unwrap_or(old).join(target);
        roots.push(
            tern_server_files::canonicalize(&target).unwrap_or_else(|_| former_real_path(&target)),
        );
    }
    roots.push(former_real_path(old));
    roots.retain(|root| *root != top);
    Some((roots, top))
}

/// Copies the memory of the first of `old` that has one to `new`'s, in each of the config folders
/// `homes`, once where several share one `projects` folder. Gives those that were left: where the
/// new folder has a memory of its own, or the copy failed.
pub fn bring(homes: &[PathBuf], old: &[PathBuf], new: &Path) -> Vec<MemoryLeft> {
    let Some(to) = folder_name(new) else {
        return Vec::new();
    };
    let mut seen = Vec::new();
    let mut left = Vec::new();
    for home in homes {
        let Ok(projects) = tern_server_files::canonicalize(home.join("projects")) else {
            continue;
        };
        if seen.contains(&projects) {
            continue;
        }
        let memory = |name: &str| projects.join(name).join("memory");
        let to = memory(&to);
        let from = old
            .iter()
            .filter_map(|old| Some(memory(&folder_name(old)?)))
            .find(|from| *from != to && !matches!(is_empty(from), Ok(true)));
        if let Some(from) = from {
            let outcome = match is_empty(&to) {
                Ok(true) => copy(&from, &to).err().map(|error| Some(error.to_string())),
                Ok(false) => Some(None),
                Err(error) => Some(Some(error.to_string())),
            };
            left.extend(outcome.map(|error| MemoryLeft {
                from: from.display().to_string(),
                to: to.display().to_string(),
                error,
            }));
        }
        seen.push(projects);
    }
    left
}

/// Whether a memory's folder is missing or has nothing in it, as Claude Code makes one when a
/// session starts.
fn is_empty(memory: &Path) -> io::Result<bool> {
    match std::fs::read_dir(memory) {
        Ok(mut entries) => entries.next().transpose().map(|entry| entry.is_none()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

/// Puts a copy of `from` at `to`, where there is nothing or an empty folder. It is copied beside
/// `to` first, so a copy that fails leaves nothing there.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let project = to.parent().unwrap_or(to);
    let is_new = !project.exists();
    std::fs::create_dir_all(project)?;
    let partial = project.join(".memory.tern-copy");
    let copied = (|| {
        // One an earlier copy that was killed left.
        if partial.symlink_metadata().is_ok() {
            std::fs::remove_dir_all(&partial)?;
        }
        tern_server_files::tree::copy(from, &partial, &[])?;
        match std::fs::remove_dir(to) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        tern_server_paths::move_folder(&partial, to)
    })();
    if copied.is_err() {
        // Best effort: what is left is beside the memory, not in its place.
        let _ = std::fs::remove_dir_all(&partial);
        if is_new {
            let _ = std::fs::remove_dir(project);
        }
    }
    copied
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A config folder with a memory of `/w/old`, and the `projects` folder in it.
    fn config() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let projects = home.path().join("projects");
        write(projects.join("-w-old/memory/MEMORY.md"), "- [a](a.md)");
        write(projects.join("-w-old/memory/notes/a.md"), "a");
        write(projects.join("-w-old/session.jsonl"), "{}");
        let homes = home.path().to_owned();
        (home, homes, projects)
    }

    fn bring_one(home: &Path) -> Vec<MemoryLeft> {
        bring(&[home.to_owned()], &["/w/old".into()], Path::new("/w/new"))
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(folder).unwrap();
        let name = |entry: std::fs::DirEntry| entry.file_name().into_string().unwrap();
        let mut names: Vec<String> = entries.map(|entry| name(entry.unwrap())).collect();
        names.sort();
        names
    }

    #[test]
    fn a_project_has_the_folder_claude_code_names_after_its_path() {
        for (path, name) in [
            ("/Users/me/code/tern", "-Users-me-code-tern"),
            ("/Users/me/Tern.Dev/my_app 2", "-Users-me-Tern-Dev-my-app-2"),
            // One for each letter, and two for a character of two units.
            ("/w/한글", "-w---"),
            ("/w/🚀", "-w---"),
            #[cfg(target_os = "macos")]
            ("/w/\u{1112}\u{1161}\u{11ab}글", "-w---"),
        ] {
            assert_eq!(
                folder_name(Path::new(path)).as_deref(),
                Some(name),
                "{path}"
            );
        }
        assert_eq!(
            folder_name(Path::new(&format!("/{}", "a".repeat(200)))),
            None
        );
    }

    #[test]
    fn the_memory_is_copied_and_the_old_one_stays() {
        let (_home, home, projects) = config();
        // Claude Code makes an empty one as a session starts.
        std::fs::create_dir_all(projects.join("-w-new/memory")).unwrap();
        assert_eq!(bring_one(&home), []);
        for project in ["-w-old", "-w-new"] {
            let memory = projects.join(project).join("memory");
            let note = std::fs::read_to_string(memory.join("notes/a.md")).unwrap();
            assert_eq!(note, "a");
            assert_eq!(names(&memory), ["MEMORY.md", "notes"]);
        }
        // Only the memory goes along, with nothing beside it.
        assert_eq!(names(&projects.join("-w-new")), ["memory"]);
    }

    #[test]
    fn a_memory_that_is_there_is_left_alone() {
        let (_home, home, projects) = config();
        write(projects.join("-w-new/memory/MEMORY.md"), "mine");
        let left = bring_one(&home);
        let path = |project: &str| {
            let projects = tern_server_files::canonicalize(&projects).unwrap();
            projects.join(project).join("memory").display().to_string()
        };
        let kept = MemoryLeft {
            from: path("-w-old"),
            to: path("-w-new"),
            error: None,
        };
        assert_eq!(left, [kept]);
        let memory = projects.join("-w-new/memory");
        assert_eq!(names(&memory), ["MEMORY.md"]);
        assert_eq!(
            std::fs::read_to_string(memory.join("MEMORY.md")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn a_copy_that_fails_leaves_nothing_behind() {
        let (_home, home, projects) = config();
        // Something that is no folder is in the way of the new project's.
        std::fs::write(projects.join("-w-new"), "").unwrap();
        let left = bring_one(&home);
        assert!(left[0].error.is_some(), "{left:?}");
        assert_eq!(names(&projects), ["-w-new", "-w-old"]);
        assert!(projects.join("-w-old/memory/notes/a.md").exists());
    }

    #[test]
    fn a_copy_that_fails_halfway_leaves_nothing_behind() {
        use tern_server_paths::testing::{Right, keep_from_user};

        let (_home, home, projects) = config();
        let unreadable = projects.join("-w-old/memory/notes/a.md");
        let _kept = keep_from_user(&unreadable, Right::Read).unwrap();
        if cfg!(unix) && std::fs::read(&unreadable).is_ok() {
            // Root reads every file. Windows refuses this one to an administrator too.
            return;
        }
        let left = bring_one(&home);
        assert!(left[0].error.is_some(), "{left:?}");
        assert_eq!(names(&projects), ["-w-old"]);
    }

    #[test]
    fn accounts_that_share_their_projects_get_one_copy() {
        let (_home, home, projects) = config();
        let other = tempfile::tempdir().unwrap();
        tern_server_paths::links::make(&projects, &other.path().join("projects")).unwrap();
        let homes = [home, other.path().to_owned(), other.path().join("gone")];
        // A second copy would find the first in its way.
        let left = bring(&homes, &["/w/old".into()], Path::new("/w/new"));
        assert_eq!(left, []);
        assert!(projects.join("-w-new/memory/notes/a.md").exists());
    }

    #[test]
    fn a_project_without_a_memory_brings_none() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("projects/-w-old/memory")).unwrap();
        assert_eq!(bring_one(home.path()), []);
        assert_eq!(names(&home.path().join("projects")), ["-w-old"]);
    }
}
