//! Own mode's source control reads without a provider to ask.

use std::path::Path;

use serde_json::{Value, json};

use crate::common::*;

const STATUS: &str = "vcs.refreshStatus";
const RESOLVE: &str = "git.resolvePullRequest";
const CHECKS: &str = "pullRequests.checks";

/// A repository whose `origin` is `url`, with `branches` published there (tracking refs written
/// by hand, since nothing can fetch from the fake host), each checked out in its own worktree
/// `<name>-<branch>`.
fn repository_on(root: &Path, name: &str, url: &str, branches: &[&str]) -> TestResult {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir)?;
    recorded_git(&dir, &["init", "-q"])?;
    recorded_git(&dir, &["commit", "-q", "--allow-empty", "-m", "first"])?;
    recorded_git(&dir, &["remote", "add", "origin", url])?;
    recorded_git(&dir, &["update-ref", "refs/remotes/origin/main", "main"])?;
    recorded_git(
        &dir,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    )?;
    for branch in branches {
        let worktree = root.join(format!("{name}-{branch}"));
        recorded_git(
            &dir,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                &worktree.to_string_lossy(),
            ],
        )?;
        recorded_git(&worktree, &["commit", "-q", "--allow-empty", "-m", branch])?;
        recorded_git(
            &dir,
            &[
                "update-ref",
                &format!("refs/remotes/origin/{branch}"),
                branch,
            ],
        )?;
        recorded_git(
            &dir,
            &["config", &format!("branch.{branch}.remote"), "origin"],
        )?;
        recorded_git(
            &dir,
            &[
                "config",
                &format!("branch.{branch}.merge"),
                &format!("refs/heads/{branch}"),
            ],
        )?;
    }
    Ok(())
}

fn build(root: &Path) -> TestResult {
    // Pull requests on the fake API: an open one with a fork's on the same head, a draft, a
    // merged one, and heads with none.
    repository_on(
        root,
        "github",
        "https://127.0.0.1/acme/demo.git",
        &["feature", "drafty", "shipped", "nothing"],
    )?;
    // A branch never published.
    recorded_git(
        &root.join("github"),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "local",
            &root.join("github-local").to_string_lossy(),
        ],
    )?;
    // A host `gh` claims whose API the fake does not serve.
    repository_on(
        root,
        "corp",
        "https://git.corp.test/acme/tools.git",
        &["topic"],
    )?;
    // A host no CLI claims.
    repository_on(
        root,
        "unclaimed",
        "https://unclaimed.example/acme/x.git",
        &["topic"],
    )?;
    std::fs::create_dir_all(root.join("outside"))?;
    Ok(())
}

/// Own mode started without a bridge has no source control provider to ask: a status carries no
/// pull request, as upstream's does when no CLI answers, and the pull request reads say why they
/// cannot answer.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_bridge_no_pull_request_is_read() -> TestResult {
    let dir = tempfile::tempdir().unwrap();
    let dir = tern_server_files::canonicalize(dir.path()).unwrap();
    let root = dir.join("workspace");
    build(&root).unwrap();
    let (_own, address) = start_own(&dir.join("own")).await?;
    let mut socket = open(&address).await?;
    let feature = root.join("github-feature").to_string_lossy().into_owned();
    let status = call(
        &mut socket,
        1,
        STATUS,
        &json!({ "cwd": feature, "localOnly": true }),
    )
    .await?;
    assert_eq!(status["value"]["pr"], Value::Null);
    assert_eq!(status["value"]["sourceControlProvider"]["kind"], "unknown");
    let resolved = call(
        &mut socket,
        2,
        RESOLVE,
        &json!({ "cwd": feature, "reference": "12" }),
    )
    .await?;
    assert_eq!(resolved["_tag"], "Failure");
    assert_eq!(resolved["cause"][0]["error"]["_tag"], "GitCommandError");
    let checks = call(
        &mut socket,
        3,
        CHECKS,
        &json!({ "projectId": "p", "repository": "acme/demo", "number": 12 }),
    )
    .await?;
    assert_eq!(
        checks["cause"][0]["error"]["_tag"],
        "PullRequestOperationError"
    );
    Ok(())
}
