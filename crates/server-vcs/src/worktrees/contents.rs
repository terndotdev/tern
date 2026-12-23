//! What a worktree holds at one moment, by names that tell whether anything in it changed since:
//! the commit it is at, and a tree of every file in it.
//!
//! - The tree has what is staged, what is not and new files alike, whatever `git update-index`
//!   was told to overlook. Files Git ignores are not in it.
//! - Reading it goes through an index of its own, so the worktree and its index stay as they are.
//!   The files' contents are added to the repository, where a diff of the tree finds them until
//!   Git clears out what nothing refers to.

use std::path::Path;
use std::time::Duration;

use super::Worktrees;
use super::run::{Call, Error, Result};
use crate::checkpoints::driver::INDEX_CONFIG;
use crate::git::trim;

const OPERATION: &str = "WorktreeContents";
/// Reading every file of a large worktree takes a while.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Room for the name of every file of a large repository.
const NAMES: usize = 64 * 1024 * 1024;

/// Two worktrees, or one at two moments, hold the same when both ids are the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents {
    pub commit: String,
    pub tree: String,
}

/// How a tree differs from a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub files: u64,
    pub added: u64,
    pub deleted: u64,
    /// The patch, or its start when it is longer than was asked for.
    pub patch: String,
}

impl Worktrees {
    /// What the worktree whose top folder is `path` holds now. Refused when Git cannot record all
    /// of it, so no change goes unseen.
    pub async fn contents(&self, path: &str) -> Result<Contents> {
        let unread = |error: std::io::Error| failed(path, &format!("tern cannot read it: {error}"));
        let scratch = tempfile::Builder::new()
            .prefix("tern-contents-")
            .tempdir()
            .map_err(unread)?;
        let copy = scratch.path().join("index");
        let index = self
            .stdout(Call::new(
                OPERATION,
                path,
                &["rev-parse", "--git-path", "index"],
            ))
            .await?;
        copy_index(&Path::new(path).join(trim(&index)), &copy).map_err(unread)?;
        let copy = copy.display().to_string();
        let env = [("GIT_INDEX_FILE", copy.as_str())];
        let call = |args: &[&str]| {
            Call::new(OPERATION, path, &[INDEX_CONFIG, args].concat())
                .env(&env)
                .timeout(TIMEOUT)
                .max_output(NAMES)
        };

        let entries = self.stdout(call(&["ls-files", "-v", "-z"])).await?;
        for (flag, files) in overlooked(Path::new(path), &entries) {
            if !files.is_empty() {
                let args = ["update-index", flag, "-z", "--stdin"];
                self.git(call(&args).stdin(&files)).await?;
            }
        }
        let sparse = ["config", "--type=bool", "--get", "core.sparseCheckout"];
        let sparse = self.git(call(&sparse).lenient()).await?;
        let mut add = vec!["-c", "core.safecrlf=false", "add", "-A"];
        if trim(&sparse.stdout) == "true" {
            add.push("--sparse");
        }
        add.extend(["--", "."]);
        self.git(call(&add)).await?;
        let tree = self.stdout(call(&["write-tree"])).await?;
        // What still differs is in no tree.
        let args = [
            "diff-files",
            "--name-only",
            "-z",
            "--ignore-submodules=none",
        ];
        let left = self.stdout(call(&args)).await?;
        if let Some(file) = left.split('\0').find(|file| !file.is_empty()) {
            return Err(failed(
                path,
                &format!(
                    "{file} has changes tern cannot record: it is a submodule with changes of its \
                     own, which have to be committed there first, or it changed just now"
                ),
            ));
        }
        let args = ["rev-parse", "--verify", "HEAD^{commit}"];
        let commit = self.stdout(Call::new(OPERATION, path, &args)).await?;
        Ok(Contents {
            commit: trim(&commit).to_owned(),
            tree: trim(&tree).to_owned(),
        })
    }

    /// How `tree` differs from the commit `base` in the repository of `path`, with about
    /// `patch_bytes` of the patch at most.
    pub async fn difference(
        &self,
        path: &str,
        base: &str,
        tree: &str,
        patch_bytes: usize,
    ) -> Result<Difference> {
        let diff = |format: &[&str], max: usize| {
            let args = ["diff-tree", "-r", "--no-renames", "--no-ext-diff"];
            let args = [&args[..], &["--no-textconv", "--no-color"], format].concat();
            Call::new(OPERATION, path, &[&args[..], &[base, tree]].concat())
                .timeout(TIMEOUT)
                .max_output(max)
        };
        let counts = self.stdout(diff(&["--numstat", "-z"], NAMES)).await?;
        let mut difference = Difference {
            files: 0,
            added: 0,
            deleted: 0,
            patch: self.stdout(diff(&["-p"], patch_bytes)).await?,
        };
        for file in counts.split('\0').filter(|file| !file.is_empty()) {
            // A binary file has no lines, and says `-` for both.
            let mut lines = file.split('\t').map(|count| count.parse().unwrap_or(0));
            difference.files += 1;
            difference.added += lines.next().unwrap_or(0);
            difference.deleted += lines.next().unwrap_or(0);
        }
        Ok(difference)
    }
}

fn failed(path: &str, why: &str) -> Error {
    Error::git(OPERATION, "git add", path, why, &[])
}

/// Copies an index with its time, by which Git tells which of its entries to read again.
fn copy_index(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to)?;
    let modified = std::fs::metadata(from)?.modified()?;
    std::fs::File::options()
        .write(true)
        .open(to)?
        .set_modified(modified)
}

/// The files in `git ls-files -v -z`'s `entries` that Git would not look at, by the flag that has
/// it look: those assumed unchanged, and those left out of the worktree that are there after all.
fn overlooked(root: &Path, entries: &str) -> [(&'static str, String); 2] {
    let mut assumed = String::new();
    let mut skipped = String::new();
    for (tag, file) in entries
        .split('\0')
        .filter_map(|entry| entry.split_once(' '))
    {
        let note = |files: &mut String| {
            files.push_str(file);
            files.push('\0');
        };
        if tag.starts_with(|tag: char| tag.is_ascii_lowercase()) {
            note(&mut assumed);
        }
        if tag.eq_ignore_ascii_case("s") && root.join(file).symlink_metadata().is_ok() {
            note(&mut skipped);
        }
    }
    [
        ("--no-assume-unchanged", assumed),
        ("--no-skip-worktree", skipped),
    ]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{git, repository};
    use super::*;

    struct Setup {
        _scratch: tempfile::TempDir,
        root: String,
        worktrees: Worktrees,
    }

    impl Setup {
        fn new() -> Self {
            let scratch = tempfile::tempdir().unwrap();
            let root = repository(scratch.path(), "작업 공간/내 앱");
            let setup = Self {
                worktrees: Worktrees::new(scratch.path().display().to_string(), "/home"),
                root,
                _scratch: scratch,
            };
            setup.write("새 파일.txt", "one\n");
            git(setup.path(), &["add", "."]);
            git(setup.path(), &["commit", "-qm", "one"]);
            setup
        }

        fn path(&self) -> &Path {
            Path::new(&self.root)
        }

        fn write(&self, file: &str, text: &str) {
            std::fs::write(self.path().join(file), text).unwrap();
        }

        async fn contents(&self) -> Contents {
            self.worktrees.contents(&self.root).await.unwrap()
        }
    }

    #[tokio::test]
    async fn any_change_gives_other_contents_and_undoing_it_the_same_again() {
        let setup = Setup::new();
        let before = setup.contents().await;
        assert_eq!(before.commit, git(setup.path(), &["rev-parse", "HEAD"]));
        assert_eq!(
            before.tree,
            git(setup.path(), &["rev-parse", "HEAD^{tree}"])
        );

        setup.write("새 파일.txt", "two\n");
        let changed = setup.contents().await;
        assert_ne!(changed.tree, before.tree);
        let status = ["-c", "core.quotePath=false", "status", "--porcelain"];
        assert_eq!(git(setup.path(), &status), "M \"새 파일.txt\"");
        // Staging it, or committing it, changes none of the files.
        git(setup.path(), &["add", "."]);
        assert_eq!(setup.contents().await, changed);
        git(setup.path(), &["commit", "-qm", "two"]);
        let committed = setup.contents().await;
        assert_eq!(committed.tree, changed.tree);
        assert_ne!(committed.commit, changed.commit);

        setup.write("untracked.txt", "new\n");
        assert_ne!(setup.contents().await, committed);
        setup.write(".git/info/exclude", "untracked.txt\n");
        assert_eq!(setup.contents().await, committed);
    }

    #[tokio::test]
    async fn a_change_git_was_told_to_overlook_is_seen() {
        for flag in ["--assume-unchanged", "--skip-worktree"] {
            let setup = Setup::new();
            let before = setup.contents().await;
            git(setup.path(), &["update-index", flag, "새 파일.txt"]);
            setup.write("새 파일.txt", "overlooked\n");
            assert_eq!(git(setup.path(), &["status", "--porcelain"]), "", "{flag}");
            assert_ne!(setup.contents().await, before, "{flag}");
        }
    }

    #[tokio::test]
    async fn files_left_out_of_a_sparse_worktree_are_not_deletions() {
        let setup = Setup::new();
        std::fs::create_dir(setup.path().join("web")).unwrap();
        setup.write("web/page.html", "page\n");
        git(setup.path(), &["add", "."]);
        git(setup.path(), &["commit", "-qm", "web"]);
        let whole = setup.contents().await;
        git(setup.path(), &["sparse-checkout", "set", "docs"]);
        assert!(!setup.path().join("web").exists());
        assert_eq!(setup.contents().await, whole);
        std::fs::create_dir(setup.path().join("web")).unwrap();
        setup.write("web/new.html", "outside the checkout\n");
        assert_ne!(setup.contents().await, whole);
    }

    #[tokio::test]
    async fn a_submodule_with_changes_of_its_own_is_refused() {
        let setup = Setup::new();
        let other = repository(setup._scratch.path(), "library");
        let allowed = ["-c", "protocol.file.allow=always"];
        let add = ["submodule", "add", "-q", &other, "library"];
        git(setup.path(), &[&allowed[..], &add].concat());
        git(setup.path(), &["commit", "-qm", "library"]);
        setup.contents().await;
        setup.write("library/README.md", "changed inside\n");
        let refused = setup.worktrees.contents(&setup.root).await.unwrap_err();
        assert!(
            refused.message.contains("library has changes"),
            "{}",
            refused.message
        );
    }

    #[tokio::test]
    async fn a_difference_counts_what_was_committed_and_what_was_not() {
        let setup = Setup::new();
        let base = setup.contents().await.commit;
        setup.write("새 파일.txt", "one\ntwo\n");
        git(setup.path(), &["commit", "-qam", "two"]);
        std::fs::write(setup.path().join("binary"), [0, 159, 146, 150]).unwrap();
        std::fs::remove_file(setup.path().join("README.md")).unwrap();
        // How a person has Git show a diff does not change what is read.
        git(setup.path(), &["config", "color.ui", "always"]);
        git(setup.path(), &["config", "diff.external", "false"]);
        let tree = setup.contents().await.tree;
        let difference = |bytes| setup.worktrees.difference(&setup.root, &base, &tree, bytes);
        let whole = difference(100_000).await.unwrap();
        assert_eq!(
            json!([whole.files, whole.added, whole.deleted]),
            json!([3, 1, 1])
        );
        assert!(whole.patch.contains("\n+two\n"), "{}", whole.patch);
        let start = difference(20).await.unwrap();
        assert_eq!(start.files, 3);
        assert!(whole.patch.starts_with(&start.patch), "{}", start.patch);
        assert_eq!(start.patch.len(), 20);
    }
}
