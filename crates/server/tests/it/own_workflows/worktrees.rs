//! A run's worktrees over the connection: what a client sees of them during the run and after it,
//! and what it may have removed.

use tern_protocol::workflow::{WorkflowWorktree, WorkflowWorktreeState};
use tern_server_scheduled::workflows::agent::StepWorktree;

use super::*;
use crate::common::git;

/// An agent builds in a worktree of the run's own.
fn build(_: &Value) -> Result<Plan, String> {
    let build = AgentStep {
        project_id: Source::Value(json!("p")),
        model_selection: Source::Value(fake_provider::selection()),
        runtime_mode: Source::Value(json!("full-access")),
        interaction_mode: Source::Value(json!("default")),
        prompt: Source::Value(json!("Build it.")),
        timeout_minutes: None,
        worktree: Some(StepWorktree {
            name: "build".to_owned(),
            base: None,
        }),
    };
    Ok(Plan::new(Target::step("build"), vec![build.plan("build")]))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runs_worktree_is_followed_and_removed_once_nothing_in_it_can_be_lost() -> TestResult {
    let root = tempfile::tempdir()?;
    let project = root.path().join("p");
    std::fs::create_dir(&project)?;
    git(&project, &["init", "-q"])?;
    git(&project, &["commit", "-q", "--allow-empty", "-m", "first"])?;
    let templates = Templates::new(vec![Template {
        workflow: "build",
        version: 1,
        parameters: &[],
        plan: build,
    }]);
    let mut server = Server::start(root.path(), templates, true).await?;
    let (mut desk, _) = server.client("Desk", &[READ, OPERATE, WRITE]).await?;
    let (mut phone, _) = server.client("Phone", &[READ]).await?;

    let input = start("build", "k", json!({}));
    let made: WorkflowStartResult = success(&call(&mut desk, 1, "workflows.start", &input).await?)?;
    let _turn = server.turn().await?;
    let run = json!({ "runId": made.run_id });
    let mut seen = Streamed::default();
    start_stream(&mut phone, 1, "workflows.subscribeRun", &run).await?;
    let detail: WorkflowRunDetail = follow(&mut phone, 1, &mut seen, |_| true).await?;
    let [worktree] = detail.worktrees.as_slice() else {
        return Err(format!("the run shows the worktrees {:?}", detail.worktrees).into());
    };
    assert_eq!(worktree.state, WorkflowWorktreeState::Kept);
    assert_eq!(worktree.project_id.0, "p");
    assert_eq!(worktree.steps, ["build"]);
    assert_eq!(worktree.base_ref, "main");
    let branch = format!("tern/build-{}", &made.run_id.as_str()[..8]);
    assert_eq!(worktree.branch, branch);
    let folder = Path::new(&worktree.path);
    assert!(folder.join(".git").exists());

    // The agent is still at work in it.
    let removal = json!({ "runId": made.run_id, "key": worktree.key });
    let method = "workflows.removeWorktree";
    let error = failure(&call(&mut desk, 2, method, &removal).await?)?;
    assert_eq!(error.reason, WorkflowErrorReason::Kept);
    assert!(error.message.contains("has not ended"), "{}", error.message);

    // The run ends, and what it left is still followed.
    std::fs::write(folder.join("half.txt"), "half done")?;
    success::<Value>(&call(&mut desk, 3, "workflows.cancel", &run).await?)?;
    let ended: WorkflowRunDetail =
        follow(&mut phone, 1, &mut seen, |detail: &WorkflowRunDetail| {
            detail.run.status.has_ended()
        })
        .await?;
    assert_eq!(ended.worktrees, detail.worktrees);
    let error = failure(&call(&mut desk, 4, method, &removal).await?)?;
    assert_eq!(error.reason, WorkflowErrorReason::Kept);
    assert!(error.message.contains("not committed"), "{}", error.message);
    assert!(folder.join("half.txt").exists() && seen.exit.is_none());

    // A worktree is named by its run, and a path names none.
    let unknown = json!({ "runId": made.run_id, "key": worktree.path });
    let error = failure(&call(&mut desk, 5, method, &unknown).await?)?;
    assert_eq!(error.reason, WorkflowErrorReason::NotFound);

    std::fs::remove_file(folder.join("half.txt"))?;
    let removed: WorkflowWorktree = success(&call(&mut desk, 6, method, &removal).await?)?;
    assert_eq!(removed.state, WorkflowWorktreeState::Removed);
    assert!(!folder.exists());
    // Nothing of the run is left to change, so its stream ends with that.
    collect(&mut phone, 1, &mut seen, |_| false, PATIENCE).await?;
    let last: WorkflowRunDetail =
        serde_json::from_value(seen.items.last().cloned().unwrap_or_default())?;
    assert_eq!(last.worktrees, [removed]);
    assert!(supersedes(last.revision, Some(ended.revision)));
    let exit = seen.exit.as_ref().map(|exit| &exit["_tag"]);
    assert_eq!(exit, Some(&json!("Success")));
    Ok(())
}
