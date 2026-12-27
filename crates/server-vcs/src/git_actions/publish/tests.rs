//! What reaches the remote of a confirmed pull request, in a repository whose remote is on this
//! computer. What GitHub is asked is tested with the runs that publish, in `crates/server`.

use std::path::{Path, PathBuf};

use super::super::tests::{git, repo};
use super::*;

/// A clone whose branch `work` has a file a person confirmed before it was committed.
struct Clone {
    actions: GitActions,
    cwd: String,
    remote: PathBuf,
    draft: Draft,
    _dir: tempfile::TempDir,
}

impl Clone {
    async fn new() -> Self {
        let actions = GitActions::default();
        let dir = tempfile::tempdir().unwrap();
        let [remote, clone] = ["remote", "clone"].map(|name| dir.path().join(name));
        for folder in [&remote, &clone] {
            std::fs::create_dir(folder).unwrap();
        }
        let (bare, cwd) = (remote.to_str().unwrap(), clone.to_str().unwrap().to_owned());
        git(&actions, bare, &["init", "--quiet", "--bare"]).await;
        repo(&actions, &cwd).await;
        git(&actions, &cwd, &["remote", "add", "origin", bare]).await;
        git(&actions, &cwd, &["checkout", "--quiet", "-b", "work"]).await;
        std::fs::write(clone.join("made"), "as confirmed\n").unwrap();
        git(&actions, &cwd, &["add", "made"]).await;
        let tree = git(&actions, &cwd, &["write-tree"]).await;
        let commit = git(&actions, &cwd, &["rev-parse", "HEAD"]).await;
        git(&actions, &cwd, &["reset", "--quiet"]).await;
        let route = Route {
            repository: "github.com/acme/demo".to_owned(),
            head: "github.com/acme/demo".to_owned(),
            branch: "work".to_owned(),
            base: "main".to_owned(),
            number: None,
            draft: false,
        };
        let revision = ["build", commit.trim(), tree.trim()];
        Self {
            draft: Draft::new(revision, route, "Fix it", "").unwrap(),
            actions,
            cwd,
            remote,
            _dir: dir,
        }
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(Path::new(&self.cwd).join(name), text).unwrap();
    }

    async fn git(&self, args: &[&str]) -> String {
        git(&self.actions, &self.cwd, args).await.trim().to_owned()
    }

    /// Commits and pushes the draft, as a run does before it asks GitHub for the pull request.
    async fn push(&self) -> Result<String, String> {
        let (branch, to) = self.actions.place(&self.cwd).await?;
        let commit = self
            .actions
            .commit_confirmed(&self.cwd, &branch, &self.draft);
        let commit = commit.await?;
        let pushed = self.actions.push_commit(&self.cwd, &commit, &branch, &to);
        pushed.await.map(|()| commit)
    }

    /// What Git says of the remote.
    async fn remote(&self, args: &[&str]) -> String {
        let remote = self.remote.to_str().unwrap();
        let args = [&["--git-dir", remote], args].concat();
        self.git(&args).await
    }
}

#[tokio::test]
async fn only_what_was_confirmed_is_pushed_and_once() {
    let clone = Clone::new().await;
    // The run's agent left a hook, and someone went on in the worktree after the answer.
    let hooks = Path::new(&clone.cwd).join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for hook in ["pre-push", "reference-transaction", "post-index-change"] {
        let path = hooks.join(hook);
        std::fs::write(
            &path,
            "#!/bin/sh\ntouch \"$(git rev-parse --git-dir)/ran\"\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }
    clone.write("made", "as confirmed\nand more\n");
    clone.write("late", "not confirmed\n");

    let commit = clone.push().await.unwrap();
    assert_eq!(clone.remote(&["rev-parse", "work"]).await, commit);
    let names = clone.remote(&["ls-tree", "--name-only", "work"]).await;
    assert_eq!(names, "made\ntracked");
    let made = clone.remote(&["show", "work:made"]).await;
    assert_eq!(made, "as confirmed");
    assert!(!hooks.with_file_name("ran").exists());
    // What came later is still there, and not committed.
    std::fs::remove_dir_all(&hooks).unwrap();
    let left = clone.git(&["status", "--porcelain"]).await;
    assert_eq!(left, "M made\n?? late");

    // A try that is made again, as after the server stopped in the middle, commits nothing more.
    assert_eq!(clone.push().await, Ok(commit.clone()));
    let count = clone.git(&["rev-list", "--count", "main..work"]).await;
    assert_eq!(count, "1");

    // The agent commits something after that, which nobody confirmed.
    clone.git(&["commit", "--quiet", "-am", "More"]).await;
    let refused = clone.push().await.unwrap_err();
    assert!(refused.contains("moved on"), "{refused}");
    assert_eq!(clone.remote(&["rev-parse", "work"]).await, commit);
}

#[tokio::test]
async fn a_branch_that_moved_on_elsewhere_is_not_overwritten() {
    let clone = Clone::new().await;
    let theirs = clone.git(&["commit-tree", "HEAD^{tree}", "-m", "Theirs"]);
    let theirs = theirs.await;
    let refs = format!("{theirs}:refs/heads/work");
    clone.git(&["push", "--quiet", "origin", &refs]).await;
    let refused = clone.push().await.unwrap_err();
    assert!(refused.contains("could not be pushed"), "{refused}");
    assert_eq!(clone.remote(&["rev-parse", "work"]).await, theirs);
}
