//! The worktree steps against real repositories: what a launch is refused for, the branch and
//! base a worktree gets, and its removal.

use std::path::Path;
use std::process::Command;

use serde_json::json;

use super::{Base, Project, Worktrees, is_temporary_branch};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// A repository with one commit on `main`, in a real folder (macOS's temp folder is a link).
fn repository(root: &Path, name: &str) -> String {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "tern\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "first"]);
    dir.canonicalize().unwrap().display().to_string()
}

fn project(root: &str) -> Project<'_> {
    Project {
        id: "p",
        title: "Main",
        workspace_root: root,
    }
}

fn base<'a>(base_ref: &'a str, branch: Option<&'a str>, start_from_origin: bool) -> Base<'a> {
    Base {
        base_ref,
        branch,
        start_from_origin,
    }
}

fn worktrees(root: &Path) -> Worktrees {
    Worktrees::new(root.join("worktrees").display().to_string(), "/home")
}

#[tokio::test]
async fn a_launch_is_refused_before_it_writes_anything() {
    let scratch = tempfile::tempdir().unwrap();
    let root = repository(scratch.path(), "main");
    git(Path::new(&root), &["branch", "fix"]);
    let worktrees = worktrees(scratch.path());
    let project = project(&root);
    let (worktrees, project) = (&worktrees, &project);
    let refused = |base| async move { worktrees.check_base(project, &base).await.unwrap_err() };

    let missing = refused(base("nope", None, false)).await;
    assert_eq!(missing.tag, "ThreadLaunchBaseRefError");
    assert_eq!(
        missing.message,
        format!("Base ref \"nope\" does not resolve to a commit in project \"Main\" ({root}).")
    );
    let taken = refused(base("main", Some("main"), false)).await;
    assert_eq!(
        taken.message,
        "Branch \"main\" already exists in project \"Main\"."
    );
    let conflict = refused(base("main", Some("fix/build"), false)).await;
    assert_eq!(
        conflict.tagged(),
        json!({
            "_tag": "ThreadLaunchBranchConflictError",
            "projectId": "p",
            "projectTitle": "Main",
            "branch": "fix/build",
            "conflictingBranch": "fix",
            "message": "Branch \"fix/build\" cannot be created in project \"Main\": branch \"fix\" exists.",
        })
    );
    // A temporary name never conflicts, and a ref known by its short name resolves.
    git(Path::new(&root), &["tag", "v1"]);
    git(Path::new(&root), &["branch", "t3"]);
    for ok in [
        base("main", Some("t3/0a1b2c3d"), false),
        base("main", None, false),
        base("v1", None, false),
    ] {
        worktrees.check_base(project, &ok).await.unwrap();
    }

    let plain = scratch.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let plain = plain.display().to_string();
    let error = worktrees
        .check_base(&self::project(&plain), &base("main", None, false))
        .await
        .unwrap_err();
    assert_eq!(error.tag, "ThreadLaunchNotRepositoryError");
}

#[tokio::test]
async fn a_temporary_branch_gets_a_worktree_that_records_its_base() {
    let scratch = tempfile::tempdir().unwrap();
    let root = repository(scratch.path(), "main");
    let worktrees = worktrees(scratch.path());
    let settings =
        json!({ "branchNamingMode": "static", "branchNamePrefix": "t3", "worktreesDirectory": "" });

    let created = worktrees
        .create(&project(&root), &base("main", None, false), &settings)
        .await
        .unwrap();
    assert!(created.temporary);
    assert!(is_temporary_branch(&created.branch), "{}", created.branch);
    let parent = scratch.path().join("worktrees").join("main");
    assert_eq!(Path::new(&created.path).parent(), Some(parent.as_path()));
    assert!(Path::new(&created.path).join("README.md").exists());
    assert_eq!(
        git(Path::new(&created.path), &["branch", "--show-current"]),
        created.branch
    );
    let key = format!("branch.{}.t3-merge-base", created.branch);
    assert_eq!(git(Path::new(&root), &["config", "--get", &key]), "main");

    worktrees
        .remove(&root, &created.path, Some(&created.branch))
        .await
        .unwrap();
    assert!(!Path::new(&created.path).exists());
    assert!(git(Path::new(&root), &["branch", "--list", &created.branch]).is_empty());

    // A `t3` branch blocks `t3/...`, so the next temporary name is its sibling.
    git(Path::new(&root), &["branch", "t3"]);
    let flat = worktrees
        .create(&project(&root), &base("main", None, false), &settings)
        .await
        .unwrap();
    assert!(flat.branch.starts_with("t3-"), "{}", flat.branch);

    // A worktree already gone is pruned, not refused.
    std::fs::remove_dir_all(&flat.path).unwrap();
    worktrees.remove(&root, &flat.path, None).await.unwrap();
}

#[tokio::test]
async fn a_base_from_origin_is_fetched_and_a_gone_one_falls_back() {
    let scratch = tempfile::tempdir().unwrap();
    let upstream = repository(scratch.path(), "upstream");
    let root = scratch.path().join("clone");
    git(
        scratch.path(),
        &["clone", "-q", &upstream, &root.display().to_string()],
    );
    let root = root.canonicalize().unwrap().display().to_string();
    // The remote moves on after the clone.
    std::fs::write(Path::new(&upstream).join("NEW.md"), "new\n").unwrap();
    git(Path::new(&upstream), &["add", "."]);
    git(Path::new(&upstream), &["commit", "-qm", "second"]);
    let head = git(Path::new(&upstream), &["rev-parse", "HEAD"]);
    let worktrees = worktrees(scratch.path());
    let settings = json!({ "worktreesDirectory": "" });

    let fetched = worktrees
        .create(
            &project(&root),
            &base("main", Some("feature"), true),
            &settings,
        )
        .await
        .unwrap();
    assert_eq!(git(Path::new(&fetched.path), &["rev-parse", "HEAD"]), head);
    let key = "branch.feature.t3-merge-base-ref";
    assert_eq!(
        git(Path::new(&root), &["config", "--get", key]),
        "refs/remotes/origin/main"
    );

    // A base that no longer resolves starts from the remote's default branch instead.
    let gone = worktrees
        .create(
            &project(&root),
            &base("deleted", Some("other"), false),
            &settings,
        )
        .await
        .unwrap();
    assert_eq!(git(Path::new(&gone.path), &["rev-parse", "HEAD"]), head);
}

#[tokio::test]
async fn a_temporary_branch_is_renamed_to_a_free_name() {
    let scratch = tempfile::tempdir().unwrap();
    let root = repository(scratch.path(), "main");
    git(Path::new(&root), &["branch", "fix-login"]);
    let worktrees = worktrees(scratch.path());
    let created = worktrees
        .create(&project(&root), &base("main", None, false), &json!({}))
        .await
        .unwrap();
    assert_eq!(
        worktrees.current_branch(&created.path).await.as_deref(),
        Some(created.branch.as_str())
    );

    let renamed = worktrees
        .rename_branch(&created.path, &created.branch, "fix-login", false)
        .await
        .unwrap();
    assert_eq!(renamed, "fix-login-1");
    assert_eq!(
        git(Path::new(&created.path), &["branch", "--show-current"]),
        renamed
    );
    // The custom naming mode takes the name as it is, so a taken one fails.
    let taken = worktrees
        .rename_branch(&created.path, &renamed, "fix-login", true)
        .await
        .unwrap_err();
    assert_eq!(taken.reason(), Some("branch_already_exists"));
    assert_eq!(
        worktrees
            .current_branch(scratch.path().to_str().unwrap())
            .await,
        None
    );
}
