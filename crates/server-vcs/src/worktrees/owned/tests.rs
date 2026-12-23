//! Owned worktrees against real repositories, in folders with spaces and Korean names: what a
//! creation leaves alone and goes on from, what is still the owner's, and what a removal refuses.

use std::path::Path;

use serde_json::json;

use super::super::tests::{git, project, repository};
use super::super::{Project, Worktrees};
use super::{Kept, Made, Owned, Removal, Revision, Unclear};

struct Setup {
    /// Deleted when it goes.
    scratch: tempfile::TempDir,
    root: String,
    worktrees: Worktrees,
}

/// A worktree as its owner has it on record.
struct Record {
    owner: String,
    base: Revision,
    branch: String,
    path: String,
}

impl Record {
    fn owned(&self) -> Owned<'_> {
        Owned {
            owner: &self.owner,
            repository: &self.base.repository,
            path: &self.path,
            branch: &self.branch,
            base_ref: &self.base.reference,
            base_commit: &self.base.commit,
        }
    }

    fn folder(&self) -> &Path {
        Path::new(&self.path)
    }

    fn write(&self, file: &str, text: &str) {
        std::fs::write(self.folder().join(file), text).unwrap();
    }

    fn commit(&self, message: &str) {
        self.write("새 파일.txt", message);
        git(self.folder(), &["add", "."]);
        git(self.folder(), &["commit", "-qm", message]);
    }
}

impl Setup {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let root = repository(scratch.path(), "작업 공간/내 앱");
        let folder = scratch.path().join("워크 트리").display().to_string();
        Self {
            worktrees: Worktrees::new(folder, "/home"),
            root,
            scratch,
        }
    }

    fn root(&self) -> &Path {
        Path::new(&self.root)
    }

    fn project(&self) -> Project<'_> {
        project(&self.root)
    }

    /// Records a worktree without making it.
    async fn planned(&self, name: &str) -> Record {
        let project = self.project();
        let base = self.worktrees.revision(&project, None).await.unwrap();
        let (branch, path) = self
            .worktrees
            .free_place(&project, name, &json!({}))
            .await
            .unwrap();
        Record {
            owner: format!("workflow:run-1:{branch}"),
            base,
            branch,
            path,
        }
    }

    async fn make(&self, record: &Record) -> Made {
        self.worktrees
            .make_owned(&self.project(), &record.owned(), &json!({}))
            .await
            .unwrap()
    }

    async fn made(&self, name: &str) -> Record {
        let mut record = self.planned(name).await;
        let Made::Whole(path) = self.make(&record).await else {
            panic!("{name} was not made");
        };
        record.path = path;
        record
    }

    async fn check(&self, record: &Record) -> Result<String, Unclear> {
        self.worktrees
            .check_owned(&self.project(), &record.owned())
            .await
            .unwrap()
    }

    async fn remove(&self, record: &Record) -> Removal {
        self.worktrees
            .remove_owned(&self.project(), &record.owned())
            .await
            .unwrap()
    }

    /// The removal is refused for `why`, and nothing of the repository changed.
    async fn keeps(&self, record: &Record, why: Kept) {
        let before = self.state();
        assert_eq!(self.remove(record).await, Removal::Kept(why));
        assert_eq!(self.state(), before);
    }

    /// Every branch, its commit and every worktree of the repository.
    fn state(&self) -> (String, String) {
        (
            git(self.root(), &["for-each-ref"]),
            git(self.root(), &["worktree", "list", "--porcelain"]),
        )
    }

    fn branches(&self) -> String {
        let args = ["branch", "--list", "--format=%(refname:short)"];
        git(self.root(), &args)
    }

    /// Gives the repository a remote that has `main`.
    fn with_remote(&self) {
        let remote = self.scratch.path().join("원격.git");
        git(
            self.root(),
            &["init", "-q", "--bare", remote.to_str().unwrap()],
        );
        git(
            self.root(),
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(self.root(), &["push", "-q", "origin", "main"]);
    }
}

#[tokio::test]
async fn worktrees_made_at_once_start_from_one_commit_and_leave_a_dirty_checkout_alone() {
    let setup = Setup::new();
    let root = setup.root();
    std::fs::write(root.join("README.md"), "mine, unstaged\n").unwrap();
    std::fs::write(root.join("준비.txt"), "mine, staged\n").unwrap();
    git(root, &["add", "준비.txt"]);
    std::fs::write(root.join("새 메모.txt"), "mine, untracked\n").unwrap();
    let mine = || {
        (
            git(root, &["status", "--porcelain", "-z", "--branch"]),
            git(root, &["diff", "HEAD"]),
            std::fs::read_to_string(root.join("새 메모.txt")).unwrap(),
        )
    };
    let before = mine();

    let (one, two, three) = tokio::join!(setup.made("api"), setup.made("ui"), setup.made("docs"));

    assert_eq!(mine(), before);
    assert_eq!(
        [&one, &two, &three].map(|record| record.branch.as_str()),
        ["tern/api", "tern/ui", "tern/docs"]
    );
    let main = git(root, &["rev-parse", "main"]);
    for record in [&one, &two, &three] {
        assert_eq!(record.base.reference, "main");
        assert_eq!(git(record.folder(), &["rev-parse", "HEAD"]), main);
        assert_eq!(git(record.folder(), &["status", "--porcelain"]), "");
        let readme = std::fs::read_to_string(record.folder().join("README.md")).unwrap();
        assert_eq!(readme.trim(), "tern");
        assert_eq!(setup.check(record).await, Ok(record.branch.clone()));
    }

    // What one does shows in no other.
    one.commit("api");
    two.write("README.md", "ui\n");
    assert_eq!(git(three.folder(), &["status", "--porcelain"]), "");
    assert_eq!(git(three.folder(), &["rev-parse", "HEAD"]), main);
    assert_eq!(mine(), before);
}

#[tokio::test]
async fn a_base_is_a_commit_of_the_projects_repository() {
    let setup = Setup::new();
    let (root, project) = (setup.root(), setup.project());
    let first = git(root, &["rev-parse", "HEAD"]);
    git(root, &["tag", "v1"]);
    git(root, &["commit", "-q", "--allow-empty", "-m", "second"]);
    let named = |reference| setup.worktrees.revision(&project, reference);

    assert_eq!(named(Some("v1")).await.unwrap().commit, first);
    assert_eq!(named(Some(&first[..12])).await.unwrap().commit, first);
    let head = named(None).await.unwrap();
    assert_eq!(
        (head.reference.as_str(), head.commit == first),
        ("main", false)
    );
    git(root, &["checkout", "-q", "--detach", "v1"]);
    let detached = named(None).await.unwrap();
    assert_eq!(detached.reference, "HEAD");
    assert_eq!(detached.commit, first);

    for missing in ["nope", "--all", "v1:README.md", ""] {
        let refused = named(Some(missing)).await.unwrap_err();
        assert_eq!(refused.tag, "ThreadLaunchBaseRefError", "{missing}");
    }
    let plain = setup.scratch.path().join("그냥 폴더");
    std::fs::create_dir(&plain).unwrap();
    let plain = plain.display().to_string();
    let refused = setup
        .worktrees
        .revision(&crate::worktrees::tests::project(&plain), None)
        .await
        .unwrap_err();
    assert_eq!(refused.tag, "ThreadLaunchNotRepositoryError");
}

#[tokio::test]
async fn a_taken_name_gets_a_number() {
    let setup = Setup::new();
    let project = setup.project();
    let place = |name| {
        setup
            .worktrees
            .free_place(&project, name, &serde_json::Value::Null)
    };
    git(setup.root(), &["branch", "tern/build"]);
    assert_eq!(place("build").await.unwrap().0, "tern/build-2");

    git(setup.root(), &["branch", "-D", "tern/build"]);
    // A branch named `tern` leaves no room for `tern/...`.
    git(setup.root(), &["branch", "tern"]);
    assert_eq!(place("build").await.unwrap().0, "tern-build");
}

#[tokio::test]
async fn an_interrupted_creation_goes_on_from_what_it_left() {
    let setup = Setup::new();
    let root = setup.root();
    let key = |record: &Record| format!("branch.{}.tern-owner", record.branch);

    // Stopped once the branch was marked, once it was made, and once its worktree was whole.
    let marked = setup.planned("marked").await;
    git(root, &["config", &key(&marked), &marked.owner]);
    let branched = setup.planned("branched").await;
    git(root, &["config", &key(&branched), &branched.owner]);
    git(root, &["branch", &branched.branch]);
    let whole = setup.planned("whole").await;
    git(root, &["config", &key(&whole), &whole.owner]);
    git(
        root,
        &["worktree", "add", "-q", "-b", &whole.branch, &whole.path],
    );

    for mut record in [marked, branched, whole] {
        let Made::Whole(path) = setup.make(&record).await else {
            panic!("{} was not made", record.branch);
        };
        record.path = path;
        assert_eq!(setup.check(&record).await, Ok(record.branch.clone()));
        assert_eq!(git(record.folder(), &["status", "--porcelain"]), "");
    }
}

#[tokio::test]
async fn a_creation_leaves_what_it_cannot_go_on_from() {
    let setup = Setup::new();
    let root = setup.root();
    let mark = |record: &Record| {
        let key = format!("branch.{}.tern-owner", record.branch);
        git(root, &["config", &key, &record.owner]);
    };

    // Git keeps a worktree locked while it checks its files out.
    let unfinished = setup.planned("unfinished").await;
    mark(&unfinished);
    let (branch, path) = (&unfinished.branch, &unfinished.path);
    git(root, &["worktree", "add", "-q", "-b", branch, path]);
    git(
        root,
        &["worktree", "lock", "--reason", "initializing", path],
    );
    // Its files are not all there.
    let half = setup.planned("half").await;
    mark(&half);
    let (branch, path) = (&half.branch, &half.path);
    git(
        root,
        &["worktree", "add", "-q", "--no-checkout", "-b", branch, path],
    );
    // Someone else's branch.
    let others = setup.planned("others").await;
    git(root, &["branch", &others.branch]);
    // Someone else's folder.
    let folder = setup.planned("folder").await;
    std::fs::create_dir_all(folder.folder()).unwrap();
    folder.write("메모.txt", "mine");

    let before = setup.state();
    for record in [&unfinished, &half, &others, &folder] {
        assert_eq!(setup.make(record).await, Made::Partial, "{}", record.branch);
    }
    assert_eq!(setup.state(), before);
    assert!(folder.folder().join("메모.txt").exists());

    let beside = setup.made("half").await;
    assert_eq!(beside.branch, "tern/half-2");
    assert_ne!(beside.path, half.path);
}

#[tokio::test]
async fn a_renamed_branch_is_followed_and_another_one_is_not() {
    let setup = Setup::new();
    let record = setup.made("build").await;
    let folder = record.folder();

    git(folder, &["branch", "-m", "기능/빌드"]);
    assert_eq!(setup.check(&record).await, Ok("기능/빌드".to_owned()));
    git(folder, &["branch", "-m", &record.branch]);
    assert_eq!(setup.check(&record).await, Ok(record.branch.clone()));

    // A copy says what the branch says, but the branch is still there.
    git(folder, &["branch", "-c", "copy"]);
    git(folder, &["checkout", "-q", "copy"]);
    let other = |branch: Option<&str>| Unclear::OtherBranch(branch.map(str::to_owned));
    assert_eq!(setup.check(&record).await, Err(other(Some("copy"))));
    setup
        .keeps(&record, Kept::Unclear(other(Some("copy"))))
        .await;
    git(folder, &["checkout", "-q", "--detach"]);
    assert_eq!(setup.check(&record).await, Err(other(None)));
    setup.keeps(&record, Kept::Unclear(other(None))).await;

    // Deleted and made again, it is someone else's.
    git(folder, &["branch", "-D", &record.branch]);
    git(folder, &["checkout", "-q", "-b", &record.branch]);
    assert_eq!(setup.check(&record).await, Err(Unclear::Unmarked));
    setup.keeps(&record, Kept::Unclear(Unclear::Unmarked)).await;
}

#[tokio::test]
async fn an_unrelated_folder_is_not_the_owners() {
    let setup = Setup::new();
    let root = setup.root();
    let replaced = Kept::Unclear(Unclear::Replaced);

    // The user's own checkout, whatever the record says.
    let mut record = setup.made("build").await;
    let path = std::mem::replace(&mut record.path, setup.root.clone());
    setup.keeps(&record, replaced.clone()).await;
    record.path = path;

    // Another worktree of the repository in its place.
    git(root, &["worktree", "remove", &record.path]);
    git(root, &["worktree", "add", "-q", "-b", "mine", &record.path]);
    let other = Unclear::OtherBranch(Some("mine".to_owned()));
    setup.keeps(&record, Kept::Unclear(other)).await;

    // A folder of the user's, and another repository.
    git(root, &["worktree", "remove", &record.path]);
    std::fs::create_dir(record.folder()).unwrap();
    record.write("메모.txt", "mine");
    setup.keeps(&record, replaced.clone()).await;
    git(record.folder(), &["init", "-q"]);
    setup.keeps(&record, replaced).await;
    assert!(record.folder().join("메모.txt").exists());

    // The project moved to another repository.
    let elsewhere = repository(setup.scratch.path(), "다른 앱");
    let moved = setup
        .worktrees
        .remove_owned(&project(&elsewhere), &record.owned())
        .await
        .unwrap();
    assert_eq!(moved, Removal::Kept(Kept::Unclear(Unclear::Repository)));
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_in_its_place_is_not_followed() {
    let setup = Setup::new();
    let record = setup.made("build").await;
    let moved = setup.scratch.path().join("옮긴 곳");
    std::fs::rename(record.folder(), &moved).unwrap();
    std::os::unix::fs::symlink(&moved, record.folder()).unwrap();
    setup.keeps(&record, Kept::Unclear(Unclear::Replaced)).await;
    assert!(moved.join("README.md").exists());
}

#[tokio::test]
async fn a_removal_keeps_work_that_is_nowhere_else() {
    let setup = Setup::new();
    setup.with_remote();
    let record = setup.made("build").await;
    let folder = record.folder();

    // Untracked files count even where the user's Git does not show them.
    git(setup.root(), &["config", "status.showUntrackedFiles", "no"]);
    record.write("새 파일.txt", "new");
    setup.keeps(&record, Kept::Changes(1)).await;
    record.write("README.md", "changed\n");
    setup.keeps(&record, Kept::Changes(2)).await;

    git(folder, &["add", "."]);
    setup.keeps(&record, Kept::Changes(2)).await;
    git(folder, &["commit", "-qm", "one"]);
    setup.keeps(&record, Kept::Unpublished(1)).await;
    // Merged on this computer only, it is still not published.
    git(setup.root(), &["merge", "-q", &record.branch]);
    setup.keeps(&record, Kept::Unpublished(1)).await;

    git(folder, &["push", "-q", "origin", "HEAD"]);
    git(setup.root(), &["worktree", "lock", &record.path]);
    let Removal::Kept(Kept::Refused(why)) = setup.remove(&record).await else {
        panic!("a locked worktree was removed");
    };
    assert!(why.contains("locked"), "{why}");
    assert!(folder.exists());

    git(setup.root(), &["worktree", "unlock", &record.path]);
    let removed = Removal::Removed { branch: None };
    assert_eq!(setup.remove(&record).await, removed);
    assert!(!folder.exists());
    assert_eq!(setup.branches(), "main");
}

#[tokio::test]
async fn a_removal_keeps_a_worktree_that_another_one_is_in() {
    let setup = Setup::new();
    let ignored = setup.root().join(".git/info/exclude");
    std::fs::write(ignored, ".worktrees/\n").unwrap();
    let record = setup.made("build").await;
    let inside = record.folder().join(".worktrees").join("안쪽");
    let path = inside.to_str().unwrap();
    git(
        record.folder(),
        &["worktree", "add", "-q", "-b", "agent", path],
    );
    std::fs::write(inside.join("README.md"), "not committed\n").unwrap();
    setup
        .keeps(&record, Kept::Holds(inside.display().to_string()))
        .await;
    git(setup.root(), &["worktree", "remove", "--force", path]);
    let removed = Removal::Removed { branch: None };
    assert_eq!(setup.remove(&record).await, removed);
}

#[tokio::test]
async fn a_removal_keeps_a_base_that_only_its_branch_holds() {
    let setup = Setup::new();
    setup.with_remote();
    git(
        setup.root(),
        &["commit", "-q", "--allow-empty", "-m", "local"],
    );
    let record = setup.made("build").await;
    // Nothing was made in it, and `main` has its base.
    git(setup.root(), &["reset", "-q", "--hard", "HEAD~1"]);
    setup.keeps(&record, Kept::Unpublished(1)).await;
    git(setup.root(), &["merge", "-q", &record.branch]);
    let removed = Removal::Removed { branch: None };
    assert_eq!(setup.remove(&record).await, removed);
}

#[tokio::test]
async fn a_removal_leaves_a_branch_git_does_not_see_merged() {
    let setup = Setup::new();
    setup.with_remote();
    let record = setup.made("build").await;
    record.commit("one");
    git(record.folder(), &["push", "-q", "origin", "HEAD"]);
    let removed = Removal::Removed {
        branch: Some(record.branch.clone()),
    };
    assert_eq!(setup.remove(&record).await, removed);
    assert!(!record.folder().exists());
    assert_eq!(setup.branches(), "main\ntern/build");
}

#[tokio::test]
async fn a_missing_worktree_keeps_its_unpublished_branch() {
    let setup = Setup::new();
    setup.with_remote();
    let record = setup.made("build").await;
    let other = setup.made("other").await;
    record.commit("one");
    std::fs::remove_dir_all(record.folder()).unwrap();
    std::fs::remove_dir_all(other.folder()).unwrap();

    assert_eq!(setup.check(&record).await, Err(Unclear::Gone));
    setup.keeps(&record, Kept::Unpublished(1)).await;

    // Published, it leaves nothing, and another missing worktree is not its to tidy.
    git(setup.root(), &["push", "-q", "origin", &record.branch]);
    git(setup.root(), &["merge", "-q", &record.branch]);
    let removed = Removal::Removed { branch: None };
    assert_eq!(setup.remove(&record).await, removed);
    assert_eq!(setup.branches(), "main\ntern/other");
    let (_, listed) = setup.state();
    assert!(!listed.contains(&record.branch) && listed.contains(&other.branch));

    // Asked again, there is nothing left to remove.
    assert_eq!(setup.remove(&record).await, removed);
}
