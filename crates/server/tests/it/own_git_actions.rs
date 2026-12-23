//! Own mode's Git actions (`git.runStackedAction` and `git.preparePullRequestThread`) where
//! there is nothing to act on.

use serde_json::json;

use crate::common::*;

const RUN: &str = "git.runStackedAction";
const PREPARE: &str = "git.preparePullRequestThread";

/// The native handlers reject requests outside Git even when no bridge is running.
#[tokio::test(flavor = "multi_thread")]
async fn git_actions_reject_folders_outside_git_without_a_bridge() -> TestResult {
    let dir = tempfile::tempdir().unwrap();
    let dir = tern_server_files::canonicalize(dir.path()).unwrap();
    let (_own, address) = start_own(&dir.join("own")).await?;
    let mut socket = open(&address).await?;
    let cwd = dir.to_string_lossy().into_owned();
    let (items, exit) = call_stream(
        &mut socket,
        1,
        RUN,
        &json!({ "actionId": "a", "cwd": cwd, "action": "commit" }),
    )
    .await?;
    assert!(items.is_empty());
    assert_eq!(exit["cause"][0]["error"]["_tag"], "GitManagerError");
    let prepared = call(
        &mut socket,
        2,
        PREPARE,
        &json!({ "cwd": cwd, "reference": "1", "mode": "worktree" }),
    )
    .await?;
    assert_eq!(prepared["cause"][0]["error"]["_tag"], "GitManagerError");
    Ok(())
}
