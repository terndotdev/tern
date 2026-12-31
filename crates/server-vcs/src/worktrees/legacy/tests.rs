//! Copies of worktrees in a scratch legacy folder: the copy is a working worktree of its
//! repository, and nothing the old one owns changes.

use std::path::{Path, PathBuf};
use std::process::Command;

use tern_server_paths::testing::{snapshot, under};

use super::{Copied, copy, forget_source};

fn git(dir: &Path, args: &[&str]) -> std::io::Result<String> {
    let mut command = Command::new("git");
    tern_server_files::git::clear_repository_selectors(&mut command);
    let output = command
        .arg("-C")
        .arg(dir)
        // Without the last two, `git commit` starts `git maintenance run --auto --detach`,
        // which holds `.git/objects/maintenance.lock` past the commit's return and removes it a
        // moment later. In a repository under the legacy folder that is a change no `copy`
        // made, seen by `snapshot` as a vanished entry or a new folder time. The server's own
        // Git calls turn it off the same way.
        .args([
            "-c",
            "protocol.file.allow=always",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .map_err(|error| std::io::Error::new(error.kind(), format!("git {args:?}: {error}")))?;
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)
        .map_err(std::io::Error::other)?
        .trim()
        .to_owned())
}

/// The whole path Git answers `rev-parse` with. It writes `/` on Windows too, which a path is
/// compared without.
fn git_path(dir: &Path, asked: &str) -> std::io::Result<PathBuf> {
    git(dir, &["rev-parse", "--path-format=absolute", asked]).map(PathBuf::from)
}

/// A scratch place: a repository with one commit on `main` at `repo`, the other base's
/// worktrees folder at `legacy`, and this base's at `trees`.
struct Place {
    _dir: tempfile::TempDir,
    repo: PathBuf,
    legacy: PathBuf,
    trees: PathBuf,
}

fn place() -> std::io::Result<Place> {
    let dir = tempfile::tempdir()?;
    // macOS's temp folder is a link; Git answers real paths.
    let root = tern_server_files::canonicalize(dir.path())?;
    let repo = under(&root, "code/app");
    std::fs::create_dir_all(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    std::fs::write(repo.join("README.md"), "app\n")?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-qm", "first"])?;
    let legacy = under(&root, "t3/worktrees");
    let trees = under(&root, "tern/worktrees");
    std::fs::create_dir_all(&legacy)?;
    Ok(Place {
        _dir: dir,
        repo,
        legacy,
        trees,
    })
}

impl Place {
    /// A worktree the other base made on a new branch.
    fn legacy_worktree(&self, name: &str, branch: &str) -> std::io::Result<PathBuf> {
        let path = self.legacy.join("app").join(name);
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                &path.to_string_lossy(),
            ],
        )?;
        Ok(path)
    }

    fn admin(&self, name: &str) -> PathBuf {
        self.repo.join(".git/worktrees").join(name)
    }
}

#[test]
fn a_worktree_is_copied_as_a_worktree_of_its_repository_and_the_old_one_is_untouched()
-> std::io::Result<()> {
    let place = place()?;
    let old = place.legacy_worktree("feature-1234", "feature")?;
    std::fs::create_dir_all(old.join("src")).unwrap();
    std::fs::write(old.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    git(&old, &["add", "src/lib.rs"])?;
    git(&old, &["commit", "-qm", "lib"])?;
    std::fs::write(old.join("staged.txt"), "staged\n").unwrap();
    git(&old, &["add", "staged.txt"])?;
    std::fs::write(old.join("README.md"), "app, changed\n").unwrap();
    std::fs::write(old.join("notes.txt"), "untracked\n").unwrap();
    let old_status = git(&old, &["status", "--porcelain"])?;
    let legacy_before = snapshot(&place.legacy)?;
    let admin_before = snapshot(&place.admin("feature-1234"))?;

    let wanted = under(&place.trees, "app/feature-1234");
    let (destination, copied) = copy(&old, &wanted, &place.legacy).unwrap();

    assert_eq!(
        (destination.as_path(), &copied),
        (wanted.as_path(), &Copied::Registered)
    );
    assert_eq!(
        snapshot(&place.legacy)?,
        legacy_before,
        "the old worktree is only read"
    );
    assert_eq!(
        snapshot(&place.admin("feature-1234"))?,
        admin_before,
        "the old worktree's record is only read"
    );
    // The copy is a worktree of the same repository, on the same branch, with the same changes.
    assert_eq!(
        git(&wanted, &["rev-parse", "--abbrev-ref", "HEAD"])?,
        "feature"
    );
    assert_eq!(
        git_path(&wanted, "--git-common-dir")?,
        place.repo.join(".git")
    );
    assert_eq!(git_path(&wanted, "--show-toplevel")?, wanted);
    assert_eq!(git(&wanted, &["status", "--porcelain"])?, old_status);
    // Its record links back to it, and Git lists both worktrees.
    let new_admin = git_path(&wanted, "--git-dir")?;
    assert_ne!(new_admin, place.admin("feature-1234"));
    let back = std::fs::read_to_string(new_admin.join("gitdir")).unwrap();
    assert_eq!(Path::new(back.trim_end()), wanted.join(".git"));
    // On Windows the record held `\.git` once, and Git listed that as the copy.
    let listed = git(&place.repo, &["worktree", "list", "--porcelain"])?
        .replace('/', std::path::MAIN_SEPARATOR_STR);
    assert!(
        listed.contains(&format!("worktree {}\n", old.display())),
        "{listed}"
    );
    assert!(
        listed.contains(&format!("worktree {}\n", wanted.display())),
        "{listed}"
    );
    assert!(!listed.contains("prunable"), "{listed}");
    // Nothing of the copy is left beside it but the note, which goes once a thread works there.
    let beside: Vec<_> = std::fs::read_dir(place.trees.join("app"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(beside.len(), 2, "{beside:?}");
    // Work in the copy stays in the copy.
    git(&wanted, &["commit", "-qm", "staged"])?;
    assert_eq!(snapshot(&place.legacy)?, legacy_before);
    assert_eq!(snapshot(&place.admin("feature-1234"))?, admin_before);

    // A start a crash cut short finds the finished copy again.
    assert_eq!(
        copy(&old, &wanted, &place.legacy).unwrap(),
        (wanted.clone(), Copied::Kept)
    );
    forget_source(&wanted);
    let beside = std::fs::read_dir(place.trees.join("app")).unwrap().count();
    assert_eq!(beside, 1);
    Ok(())
}

#[test]
fn a_folder_in_the_way_gives_the_copy_a_numbered_name() -> std::io::Result<()> {
    let place = place()?;
    let old = place.legacy_worktree("feature-1234", "feature")?;
    let wanted = under(&place.trees, "app/feature-1234");
    std::fs::create_dir_all(&wanted).unwrap();
    std::fs::write(wanted.join("mine.txt"), "someone else's\n").unwrap();

    let (destination, copied) = copy(&old, &wanted, &place.legacy).unwrap();

    assert_eq!(destination, under(&place.trees, "app/feature-1234-2"));
    assert_eq!(copied, Copied::Registered);
    assert_eq!(
        std::fs::read_to_string(wanted.join("mine.txt")).unwrap(),
        "someone else's\n"
    );
    Ok(())
}

#[test]
fn a_detached_worktree_is_copied_at_its_commit() -> std::io::Result<()> {
    let place = place()?;
    let old = under(&place.legacy, "app/detached");
    git(
        &place.repo,
        &["worktree", "add", "-q", "--detach", &old.to_string_lossy()],
    )?;
    let commit = git(&old, &["rev-parse", "HEAD"])?;

    let wanted = under(&place.trees, "app/detached");
    let (_, copied) = copy(&old, &wanted, &place.legacy).unwrap();

    assert_eq!(copied, Copied::Registered);
    assert_eq!(git(&wanted, &["rev-parse", "HEAD"])?, commit);
    assert_eq!(
        git(&wanted, &["rev-parse", "--abbrev-ref", "HEAD"])?,
        "HEAD"
    );
    Ok(())
}

#[test]
fn a_worktree_whose_record_is_gone_is_copied_without_its_link() -> std::io::Result<()> {
    let place = place()?;
    let old = place.legacy_worktree("feature-1234", "feature")?;
    std::fs::write(old.join("work.txt"), "work\n").unwrap();
    std::fs::remove_dir_all(place.admin("feature-1234")).unwrap();
    let before = snapshot(&place.legacy)?;

    let wanted = under(&place.trees, "app/feature-1234");
    let (_, copied) = copy(&old, &wanted, &place.legacy).unwrap();

    assert!(matches!(copied, Copied::Unlinked(_)), "{copied:?}");
    assert_eq!(snapshot(&place.legacy)?, before);
    assert_eq!(
        std::fs::read_to_string(wanted.join("work.txt")).unwrap(),
        "work\n"
    );
    assert!(!wanted.join(".git").exists());
    Ok(())
}

#[test]
fn a_worktree_of_a_repository_under_the_legacy_folder_is_copied_without_its_link()
-> std::io::Result<()> {
    let place = place()?;
    // The repository itself is under the other base, so its records are only read too.
    let inner = under(&place.legacy, "app/clone");
    std::fs::create_dir_all(&inner).unwrap();
    git(&inner, &["init", "-q", "-b", "main"])?;
    git(&inner, &["commit", "-q", "--allow-empty", "-m", "first"])?;
    let old = under(&place.legacy, "app/clone-feature");
    git(
        &inner,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            &old.to_string_lossy(),
        ],
    )?;
    let before = snapshot(&place.legacy)?;

    let (_, copied) = copy(
        &old,
        &under(&place.trees, "app/clone-feature"),
        &place.legacy,
    )
    .unwrap();

    assert!(matches!(copied, Copied::Unlinked(_)), "{copied:?}");
    assert_eq!(snapshot(&place.legacy)?, before);
    assert!(!under(&place.trees, "app/clone-feature/.git").exists());
    Ok(())
}

#[test]
fn a_folder_without_a_worktree_link_is_copied_as_it_is() -> std::io::Result<()> {
    let place = place()?;
    let plain = under(&place.legacy, "app/plain");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("a.txt"), "a\n").unwrap();
    let clone = under(&place.legacy, "app/own-repository");
    std::fs::create_dir_all(&clone).unwrap();
    git(&clone, &["init", "-q", "-b", "main"])?;
    git(&clone, &["commit", "-q", "--allow-empty", "-m", "first"])?;
    let before = snapshot(&place.legacy)?;

    let (_, plain_copied) = copy(&plain, &under(&place.trees, "app/plain"), &place.legacy).unwrap();
    let to = under(&place.trees, "app/own-repository");
    let (_, clone_copied) = copy(&clone, &to, &place.legacy).unwrap();

    assert_eq!((plain_copied, clone_copied), (Copied::AsIs, Copied::AsIs));
    assert_eq!(snapshot(&place.legacy)?, before);
    assert_eq!(
        std::fs::read_to_string(under(&place.trees, "app/plain/a.txt")).unwrap(),
        "a\n"
    );
    assert_eq!(git_path(&to, "--show-toplevel")?, to);
    Ok(())
}

#[test]
fn a_missing_folder_makes_nothing() -> std::io::Result<()> {
    let place = place()?;
    let wanted = under(&place.trees, "app/gone");
    let (destination, copied) =
        copy(&under(&place.legacy, "app/gone"), &wanted, &place.legacy).unwrap();
    assert_eq!((destination, copied), (wanted.clone(), Copied::Missing));
    assert!(!place.trees.exists());
    Ok(())
}

#[test]
fn a_destination_under_the_legacy_folder_is_refused() -> std::io::Result<()> {
    let place = place()?;
    let old = place.legacy_worktree("feature-1234", "feature")?;
    let error = copy(&old, &under(&place.legacy, "app/copy"), &place.legacy).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    Ok(())
}

#[test]
fn a_submodule_in_the_copy_works_in_the_copy() -> std::io::Result<()> {
    let place = place()?;
    let library = place.repo.parent().unwrap().join("library");
    std::fs::create_dir_all(&library).unwrap();
    git(&library, &["init", "-q", "-b", "main"])?;
    std::fs::write(library.join("lib.txt"), "library\n").unwrap();
    git(&library, &["add", "."])?;
    git(&library, &["commit", "-qm", "first"])?;
    git(
        &place.repo,
        &[
            "submodule",
            "add",
            "-q",
            &library.to_string_lossy(),
            "vendor/library",
        ],
    )?;
    git(&place.repo, &["commit", "-qm", "library"])?;
    let old = place.legacy_worktree("feature-1234", "feature")?;
    git(&old, &["submodule", "update", "-q", "--init"])?;
    std::fs::write(old.join("vendor/library/lib.txt"), "changed\n").unwrap();
    let legacy_before = snapshot(&place.legacy)?;
    let admin_before = snapshot(&place.admin("feature-1234"))?;

    let wanted = under(&place.trees, "app/feature-1234");
    let (_, copied) = copy(&old, &wanted, &place.legacy).unwrap();

    assert_eq!(copied, Copied::Registered);
    assert_eq!(snapshot(&place.legacy)?, legacy_before);
    let submodule = under(&wanted, "vendor/library");
    assert_eq!(git_path(&submodule, "--show-toplevel")?, submodule);
    let module = git_path(&submodule, "--git-dir")?;
    assert!(
        module.starts_with(place.repo.join(".git/worktrees")),
        "{module:?}"
    );
    assert!(
        !module.starts_with(place.admin("feature-1234")),
        "{module:?}"
    );
    assert_eq!(git(&submodule, &["status", "--porcelain"])?, "M lib.txt");
    assert_eq!(snapshot(&place.admin("feature-1234"))?, admin_before);
    Ok(())
}
