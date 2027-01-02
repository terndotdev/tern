//! `tern_thread_launch` with `scratch: true`: a thread without a project, in a folder of its own.

use std::path::{Path, PathBuf};

use super::batch_creation::Fixture;
use super::*;

const TOOL: &str = "tern_thread_launch";

/// The server's live projects other than the calling thread's: their ids and folders.
fn no_projects(own: &Own) -> rusqlite::Result<Vec<(String, String)>> {
    own.db.read(|tx| {
        tx.prepare(
            "SELECT project_id, workspace_root FROM projection_projects \
             WHERE deleted_at IS NULL AND project_id <> 'batch-project'",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
    })
}

/// The folder a launched thread works in, which must be there.
fn folder(own: &Own, reply: &Value) -> TestResult<PathBuf> {
    let id = reply["threadId"].as_str().ok_or("a reply without an id")?;
    let shell = own
        .shell
        .thread_shell(id)
        .map_err(|error| format!("read thread {id}: {error}"))?;
    assert_eq!(shell["projectId"], reply["projectId"]);
    let folder = shell["worktreePath"]
        .as_str()
        .ok_or_else(|| format!("the thread has no folder: {shell}"))?;
    assert!(Path::new(folder).is_dir(), "{folder}");
    assert_eq!(shell["branch"], Value::Null);
    Ok(folder.into())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_starts_threads_without_a_project() -> TestResult {
    let mut fixture = Fixture::open().await?;
    fixture.start().await?;
    // New threads of a project get a worktree, which the No project has no repository for.
    fixture
        .own
        .settings
        .update(&json!({"patch": {"defaultThreadEnvMode": "worktree"}}))
        .await
        .map_err(|error| format!("save the setting: {error:?}"))?;

    for extra in [
        json!({"projectId": "batch-project"}),
        json!({"workspaceStrategy": {"type": "worktree", "baseRef": "main"}}),
    ] {
        let mut input = json!({"title": "Sketch", "scratch": true});
        for (key, value) in extra.as_object().into_iter().flatten() {
            input[key] = value.clone();
        }
        let refused = fixture.invoke(TOOL, input).await;
        let message = refusal(&refused)?["message"].to_string();
        assert!(message.contains("omit projectId"), "{message}");
    }
    assert!(no_projects(&fixture.own)?.is_empty());

    // Two at once make one No project and a folder each.
    let sketch = |key: &str| {
        json!({
            "title": "Parser", "message": "Sketch a parser", "scratch": true,
            "clientRequestId": key,
        })
    };
    let (left, right) = tokio::join!(
        fixture.invoke(TOOL, sketch("left")),
        fixture.invoke(TOOL, sketch("right")),
    );
    let (left, right) = (success(&left), success(&right));
    let [(project, root)] = no_projects(&fixture.own)?
        .try_into()
        .map_err(|projects| format!("one No project, not {projects:?}"))?;
    assert_eq!(left["projectId"], project.as_str());
    assert_eq!(right["projectId"], project.as_str());
    assert!(left["runId"].is_string(), "{left}");
    let (first, second) = (folder(&fixture.own, left)?, folder(&fixture.own, right)?);
    assert_ne!(first, second);
    for folder in [&first, &second] {
        assert_eq!(folder.parent(), Some(Path::new(&root)));
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        assert!(name.contains("-sketch-a-parser-"), "{name}");
    }

    // A retry answers with the thread the first try made.
    let retried = fixture.invoke(TOOL, sketch("left")).await;
    assert_eq!(success(&retried)["threadId"], left["threadId"]);
    assert_eq!(std::fs::read_dir(&root)?.count(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_outside_client_needs_no_project_but_may_not_only_read() -> TestResult {
    let base = tempfile::tempdir()?;
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    fake_provider::attach(&own);
    let port = port(&address)?;
    let input = json!({
        "title": "Quick question", "scratch": true, "modelSelection": fake_provider::selection(),
    });

    let mut reader = read_only_client(&own, port)?;
    reader.open().await?;
    let denied = refusal(&reader.invoke(TOOL, input.clone(), &[]).await?)?;
    assert_eq!(denied["message"], "This MCP client has read-only access.");
    assert!(no_projects(&own)?.is_empty());
    assert!(!base.path().join(".tern").join("scratch").exists());

    let mut writer = client_with_scope(&own, port, "orchestration:operate")?;
    writer.open().await?;
    // With neither a project nor `scratch`, it is told of both.
    let mut unplaced = input.clone();
    unplaced["scratch"] = json!(false);
    let refused = refusal(&writer.invoke(TOOL, unplaced, &[]).await?)?;
    let message = refused["message"].to_string();
    assert!(message.contains("scratch:true"), "{message}");

    let reply = writer.invoke(TOOL, input, &[]).await?;
    let launched = folder(&own, success(&reply))?;
    assert_eq!(
        launched.parent(),
        Some(&*base.path().join(".tern").join("scratch"))
    );
    Ok(())
}
