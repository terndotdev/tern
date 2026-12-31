//! The worktree steps against real repositories: what a launch is refused for, the branch and
//! base a worktree gets, and its removal.

use std::path::Path;
use std::time::Duration;

use serde_json::json;
use tern_server_files::git::{Run, run};

use super::{Base, Project, Worktrees, is_temporary_branch};

/// How long a program a test starts may take, so one that stalls fails the test instead of
/// hanging it.
const TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let output = run(Run {
        args,
        cwd: dir.to_str().unwrap(),
        stdin: None,
        timeout: TIMEOUT,
        max_output_bytes: 1_000_000,
        allow_non_zero_exit: true,
        env: &[
            ("GIT_AUTHOR_NAME", "Test"),
            ("GIT_AUTHOR_EMAIL", "test@example.com"),
            ("GIT_COMMITTER_NAME", "Test"),
            ("GIT_COMMITTER_EMAIL", "test@example.com"),
        ],
    })
    .unwrap_or_else(|| panic!("git {args:?} did not run or took over 30 seconds"));
    assert_eq!(output.exit_code, 0, "git {args:?}: {}", output.stderr);
    output.stdout.trim().to_owned()
}

/// A repository with one commit on `main`, in a real folder (macOS's temp folder is a link).
pub(super) fn repository(root: &Path, name: &str) -> String {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "tern\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "first"]);
    tern_server_files::canonicalize(dir)
        .unwrap()
        .display()
        .to_string()
}

pub(super) fn project(root: &str) -> Project<'_> {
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
    git(Path::new(&root), &["branch", "tern"]);
    for ok in [
        base("main", Some("tern/0a1b2c3d"), false),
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
    let settings = json!({ "branchNamingMode": "static", "branchNamePrefix": "tern", "worktreesDirectory": "" });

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
    let key = format!("branch.{}.tern-merge-base", created.branch);
    assert_eq!(git(Path::new(&root), &["config", "--get", &key]), "main");

    worktrees
        .remove(&root, &created.path, Some(&created.branch))
        .await
        .unwrap();
    assert!(!Path::new(&created.path).exists());
    assert!(git(Path::new(&root), &["branch", "--list", &created.branch]).is_empty());

    // A `tern` branch blocks `tern/...`, so the next temporary name is its sibling.
    git(Path::new(&root), &["branch", "tern"]);
    let flat = worktrees
        .create(&project(&root), &base("main", None, false), &settings)
        .await
        .unwrap();
    assert!(flat.branch.starts_with("tern-"), "{}", flat.branch);

    // A worktree already gone is pruned, not refused.
    std::fs::remove_dir_all(&flat.path).unwrap();
    worktrees.remove(&root, &flat.path, None).await.unwrap();
}

/// The other worktree's `commondir` is there and still empty as Git first reads it: a pipe stands
/// in for it, which ends without a word, and what belongs there is in its place by then.
// Not on Windows: it keeps no pipe among files.
#[cfg(unix)]
#[tokio::test]
async fn a_worktree_is_made_while_another_git_is_half_way_through_one() {
    let scratch = tempfile::tempdir().unwrap();
    let root = repository(scratch.path(), "main");
    let other = scratch.path().join("other").display().to_string();
    git(
        Path::new(&root),
        &["worktree", "add", "-q", "-b", "other", &other],
    );
    let commondir = Path::new(&root).join(".git/worktrees/other/commondir");
    let written = commondir.with_extension("written");
    std::fs::rename(&commondir, &written).unwrap();
    let mut mkfifo = tokio::process::Command::new("mkfifo");
    mkfifo.arg(&commondir).kill_on_drop(true);
    let piped = tokio::time::timeout(TIMEOUT, mkfifo.status()).await;
    assert!(piped.expect("mkfifo stalled").unwrap().success());
    let pipe = commondir.clone();
    std::thread::spawn(move || {
        // Opens once Git reads it.
        let empty = std::fs::File::options().write(true).open(&pipe).unwrap();
        std::fs::rename(&written, &pipe).unwrap();
        drop(empty);
    });

    let created = worktrees(scratch.path())
        .create(
            &project(&root),
            &base("main", Some("fix"), false),
            &json!({ "worktreesDirectory": "" }),
        )
        .await
        .unwrap();
    assert!(Path::new(&created.path).join("README.md").exists());
    assert!(commondir.is_file(), "Git never read the pipe");
}

/// New worktrees go to the server's folder (`~/.tern/worktrees` in own mode) while
/// `worktreesDirectory` is empty, and to the folder the setting names otherwise, `~` there
/// naming the home.
#[tokio::test]
async fn the_setting_moves_new_worktrees_out_of_the_default_folder() {
    let scratch = tempfile::tempdir().unwrap();
    let scratch = tern_server_files::canonicalize(scratch.path()).unwrap();
    let root = repository(&scratch, "main");
    let home = scratch.join("home");
    let worktrees = Worktrees::new(
        home.join(".tern/worktrees").display().to_string(),
        home.display().to_string(),
    );
    let parent_of = |setting: &str| {
        let worktrees = &worktrees;
        let root = &root;
        let settings = json!({ "worktreesDirectory": setting });
        async move {
            let created = worktrees
                .create(&project(root), &base("main", None, false), &settings)
                .await
                .unwrap();
            Path::new(&created.path).parent().unwrap().to_path_buf()
        }
    };

    assert_eq!(parent_of("").await, home.join(".tern/worktrees/main"));
    assert_eq!(parent_of("~/trees").await, home.join("trees/main"));
    let chosen = scratch.join("chosen");
    assert_eq!(
        parent_of(&chosen.display().to_string()).await,
        chosen.join("main")
    );
}

/// A worktree a thread made under the base folder's `worktrees`, where new ones went before
/// `~/.tern/worktrees`, is removed with its branch as any other.
#[tokio::test]
async fn a_worktree_in_the_former_folder_is_removed_with_its_branch() {
    let scratch = tempfile::tempdir().unwrap();
    let scratch = tern_server_files::canonicalize(scratch.path()).unwrap();
    let root = repository(&scratch, "main");
    let former = scratch.join("base/worktrees/main/feature-0a1b2c3d");
    let former_path = former.display().to_string();
    git(
        Path::new(&root),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "tern/feature",
            &former_path,
            "main",
        ],
    );
    let home = scratch.join("home");
    let worktrees = Worktrees::new(
        home.join(".tern/worktrees").display().to_string(),
        home.display().to_string(),
    );

    worktrees
        .remove(&root, &former_path, Some("tern/feature"))
        .await
        .unwrap();
    assert!(!former.exists());
    assert!(git(Path::new(&root), &["branch", "--list", "tern/feature"]).is_empty());
    assert!(!git(Path::new(&root), &["worktree", "list"]).contains(&former_path));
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
    let root = tern_server_files::canonicalize(root)
        .unwrap()
        .display()
        .to_string();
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
    let key = "branch.feature.tern-merge-base-ref";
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

#[tokio::test]
async fn concurrent_tasks_keep_independent_branches_and_remove_only_their_own_checkouts() {
    let scratch = tempfile::tempdir().unwrap();
    let first_repo = repository(scratch.path(), "project/groups/first");
    let second_repo = repository(scratch.path(), "external");
    let project_root = tern_server_files::canonicalize(scratch.path().join("project")).unwrap();
    let second = Path::new(&second_repo);
    std::fs::write(project_root.join("notes"), "source notes").unwrap();
    // The non-project directory is reachable only through explicit project configuration.
    let tracked = [crate::checkpoints::folders::ProjectTrackedFolder {
        name: "external".into(),
        path: second_repo.clone(),
        discovered: false,
    }];
    let manager = worktrees(scratch.path());
    let project = project(project_root.to_str().unwrap());
    let untracked = repository(scratch.path(), "untracked");
    let request = [untracked];
    assert!(
        manager
            .plan_task_folder(&project, &tracked, Some(&request))
            .await
            .is_err()
    );
    let plan = manager
        .plan_task_folder(&project, &tracked, None)
        .await
        .unwrap()
        .unwrap();
    let base = base("branch-not-in-either-repository", Some("task"), false);
    let settings = json!({});
    let (left, right) = tokio::join!(
        manager.create_task_folder(&project, &plan, &base, &settings),
        manager.create_task_folder(&project, &plan, &base, &settings),
    );
    let left = left.unwrap();
    let right = right.unwrap();
    assert_eq!(left.branch, "task");
    assert_eq!(right.branch, "task-2");
    assert_ne!(left.record.root, right.record.root);
    assert_eq!(left.record.repositories.len(), 2);
    assert!(!left.record.project_is_worktree);
    let notes = Path::new(&left.record.project_path).join("notes");
    assert!(tern_server_files::links::leads_to(&notes, &project_root.join("notes")).unwrap());
    for repo in &left.record.repositories {
        assert_eq!(
            git(
                Path::new(&repo.worktree_path),
                &["branch", "--show-current"]
            ),
            "task"
        );
    }

    // A rename collision in the second repository undoes the first rename.
    let last_repo = Path::new(&left.record.repositories[1].repository_path);
    git(last_repo, &["branch", "occupied"]);
    assert!(
        manager
            .rename_task_branch(&left, "occupied", true)
            .await
            .is_err()
    );
    for repo in &left.record.repositories {
        assert_eq!(
            git(
                Path::new(&repo.worktree_path),
                &["branch", "--show-current"]
            ),
            "task"
        );
    }

    manager.abandon_task_folder(&left).await.unwrap();
    assert!(!Path::new(&left.record.root).exists());
    assert!(Path::new(&right.record.project_path).exists());
    assert_eq!(
        std::fs::read_to_string(project_root.join("notes")).unwrap(),
        "source notes"
    );
    for repo in [Path::new(&first_repo), second] {
        assert_eq!(git(repo, &["branch", "--list", "task"]), "");
        assert_eq!(git(repo, &["branch", "--list", "task-2"]), "+ task-2");
    }
    assert_eq!(
        git(last_repo, &["branch", "--list", "occupied"]),
        "occupied"
    );
    manager.abandon_task_folder(&right).await.unwrap();
}

#[tokio::test]
async fn a_failed_task_checkout_rolls_back_the_project_and_earlier_repositories() {
    let scratch = tempfile::tempdir().unwrap();
    let project_root = repository(scratch.path(), "project");
    let first_repo = repository(scratch.path(), "project/a");
    let failing_repo = repository(scratch.path(), "project/z");
    let repo = Path::new(&failing_repo);
    std::fs::write(
        repo.join("tern.json"),
        r#"{"worktreeSparsePatternsPath":"missing-patterns"}"#,
    )
    .unwrap();
    git(repo, &["add", "tern.json"]);
    git(repo, &["commit", "-qm", "Missing patterns"]);
    let manager = worktrees(scratch.path());
    let project = project(&project_root);
    let plan = manager
        .plan_task_folder(&project, &[], None)
        .await
        .unwrap()
        .unwrap();
    assert!(plan.project_is_repository());
    let denied = manager
        .create_task_folder(
            &project,
            &plan,
            &base("main", Some("attempt"), false),
            &json!({}),
        )
        .await
        .unwrap_err();
    assert!(
        denied.message.to_lowercase().contains("sparse"),
        "{denied:?}"
    );
    for path in [&project_root, &first_repo, &failing_repo] {
        let repo = Path::new(path);
        assert_eq!(git(repo, &["branch", "--list", "attempt"]), "");
        assert_eq!(
            git(repo, &["worktree", "list", "--porcelain"])
                .lines()
                .filter(|line| line.starts_with("worktree "))
                .count(),
            1
        );
    }
    assert_eq!(
        std::fs::read_dir(scratch.path().join("worktrees/project"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn poisoned_config_table_stops_before_branch_deletion() {
    let scratch = tempfile::tempdir().unwrap();
    let root = repository(scratch.path(), "repo");
    let trees = worktrees(scratch.path());
    git(Path::new(&root), &["branch", "keep"]);
    let _ = std::panic::catch_unwind(|| {
        let _guard = trees.config_locks.lock().unwrap();
        panic!("stopped writer");
    });
    let error = trees.delete_branch(&root, "keep", true).await.unwrap_err();
    assert!(error.message.contains("Restart the server"));
    assert_eq!(
        git(Path::new(&root), &["rev-parse", "keep"]),
        git(Path::new(&root), &["rev-parse", "HEAD"])
    );
}

#[tokio::test]
async fn broken_remote_ref_is_not_a_missing_base() {
    let scratch = tempfile::tempdir().unwrap();
    let root = repository(scratch.path(), "repo");
    let trees = worktrees(scratch.path());
    let remote = Path::new(&root).join(".git/refs/remotes/origin");
    std::fs::create_dir_all(&remote).unwrap();
    let reference = remote.join("topic");
    std::fs::write(&reference, format!("{}\n", "a".repeat(40))).unwrap();
    let error = trees
        .remote_branch_exists(&root, "origin", "topic")
        .await
        .unwrap_err();
    assert_eq!(error.tagged()["exitCode"], 128);
    std::fs::remove_file(reference).unwrap();
    assert!(
        !trees
            .remote_branch_exists(&root, "origin", "topic")
            .await
            .unwrap()
    );
}
