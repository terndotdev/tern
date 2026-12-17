//! Threads an agent launches start as Settings / New Thread says, and the user can hold agents
//! to its model even when they name another.

use super::batch_creation::Fixture;
use super::*;

const DEFAULT: &str = "fixture-secondary";
const NAMED: &str = "gpt-5.4";

fn model(slug: &str) -> Value {
    json!({"instanceId": fake_provider::INSTANCE, "model": slug})
}

async fn save(fixture: &Fixture, patch: Value) -> TestResult {
    fixture
        .own
        .settings
        .update(&json!({ "patch": patch }))
        .await
        .map_err(|error| format!("update new-thread settings: {error:?}"))?;
    Ok(())
}

/// The shell of the thread `tern_thread_launch` makes from `input`.
async fn launched(fixture: &Fixture, input: Value) -> TestResult<Value> {
    let reply = fixture.invoke("tern_thread_launch", input).await;
    let id = success(&reply)["threadId"]
        .as_str()
        .ok_or_else(|| format!("launch reply has no thread id: {reply}"))?
        .to_owned();
    fixture
        .own
        .shell
        .thread_shell(&id)
        .map_err(|error| format!("read thread {id}: {error}").into())
}

fn named(slug: &str) -> Value {
    json!({"title": "Launched", "modelSelection": model(slug)})
}

fn omitted() -> Value {
    json!({"title": "Launched"})
}

#[tokio::test(flavor = "multi_thread")]
async fn launches_prefer_new_thread_settings_over_the_caller() -> TestResult {
    let mut fixture = Fixture::open().await?;
    fixture.start().await?;

    // Nothing saved: the caller's model.
    let shell = launched(&fixture, omitted()).await?;
    assert_eq!(shell["modelSelection"]["model"], NAMED);

    save(&fixture, json!({"defaultModelSelection": model(DEFAULT)})).await?;
    let shell = launched(&fixture, omitted()).await?;
    assert_eq!(shell["modelSelection"]["model"], DEFAULT);
    // With the switch off, a model the agent names stays.
    let shell = launched(&fixture, named(NAMED)).await?;
    assert_eq!(shell["modelSelection"]["model"], NAMED);

    // The project's own default comes before the server's.
    fixture
        .project_defaults(json!({"defaultModelSelection": model(NAMED)}))
        .await?;
    let shell = launched(&fixture, omitted()).await?;
    assert_eq!(shell["modelSelection"]["model"], NAMED);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_switch_replaces_a_named_model_for_launches_and_batches() -> TestResult {
    let mut fixture = Fixture::open().await?;
    fixture.start().await?;
    save(&fixture, json!({"enforceNewThreadDefaultsForAgents": true})).await?;
    // On without a saved model, the agent's choice stays.
    let shell = launched(&fixture, named(DEFAULT)).await?;
    assert_eq!(shell["modelSelection"]["model"], DEFAULT);

    save(&fixture, json!({"defaultModelSelection": model(DEFAULT)})).await?;
    let shell = launched(&fixture, named(NAMED)).await?;
    assert_eq!(shell["modelSelection"]["model"], DEFAULT);
    // The parent's ceiling still holds.
    let mut broader = named(NAMED);
    broader["runtimeMode"] = json!("full-access");
    let refused = fixture.invoke("tern_thread_launch", broader).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");

    let target = json!({"providerInstanceId": fake_provider::INSTANCE, "model": NAMED});
    let created = fixture
        .invoke("create_threads", json!({"threads": [{"target": target}]}))
        .await;
    let id = success(&created)["threads"][0]["threadId"]
        .as_str()
        .ok_or_else(|| format!("create_threads reply has no thread id: {created}"))?
        .to_owned();
    let shell = fixture
        .own
        .shell
        .thread_shell(&id)
        .map_err(|error| format!("read thread {id}: {error}"))?;
    assert_eq!(shell["modelSelection"]["model"], DEFAULT);
    assert_eq!(shell["runtimeMode"], "approval-required");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_permission_mode_applies_within_the_callers_ceiling() -> TestResult {
    let mut narrow = Fixture::open().await?;
    narrow.start().await?;
    save(&narrow, json!({"defaultRuntimeMode": "full-access"})).await?;
    let shell = launched(&narrow, omitted()).await?;
    assert_eq!(shell["runtimeMode"], "approval-required");

    let mut broad = Fixture::open_with_runtime("full-access").await?;
    broad.start().await?;
    let shell = launched(&broad, omitted()).await?;
    assert_eq!(shell["runtimeMode"], "full-access");
    save(&broad, json!({"defaultRuntimeMode": "approval-required"})).await?;
    let shell = launched(&broad, omitted()).await?;
    assert_eq!(shell["runtimeMode"], "approval-required");
    // A mode the agent names still wins over the saved one.
    let mut requested = omitted();
    requested["runtimeMode"] = json!("full-access");
    let shell = launched(&broad, requested).await?;
    assert_eq!(shell["runtimeMode"], "full-access");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_worktree_workspace_applies_inside_a_thread() -> TestResult {
    let mut fixture = Fixture::open().await?;
    fixture.start().await?;
    let root = fixture.project_root();
    // Bounded, and off the runtime so a stalled Git cannot hold a worker.
    let repository = root.clone();
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        git(&repository, &["init", "--quiet"])?;
        git(
            &repository,
            &["commit", "--quiet", "--allow-empty", "-m", "Fixture"],
        )
    })
    .await??;

    let shell = launched(&fixture, omitted()).await?;
    assert!(shell["worktreePath"].is_null(), "{shell}");

    save(&fixture, json!({"defaultThreadEnvMode": "worktree"})).await?;
    let changes = fixture.own.db.changes();
    let shell = launched(&fixture, omitted()).await?;
    let id = shell["id"]
        .as_str()
        .ok_or("the launched thread has no id")?;
    // The launch makes the worktree after it answers.
    let shell = wait_for_shell(&fixture.own, changes, id, |shell| {
        shell["worktreePath"].is_string()
    })
    .await?;
    let worktree = shell["worktreePath"]
        .as_str()
        .ok_or_else(|| format!("the launched thread has no worktree: {shell}"))?;
    assert_ne!(std::path::Path::new(worktree), root);
    // A strategy the agent passes still wins.
    let mut root_strategy = omitted();
    root_strategy["workspaceStrategy"] = json!({"type": "root"});
    let shell = launched(&fixture, root_strategy).await?;
    assert!(shell["worktreePath"].is_null(), "{shell}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_mode_option_cannot_reach_past_the_callers_ceiling() -> TestResult {
    let mut fixture = Fixture::open().await?;
    fixture.start().await?;
    fixture.providers[0]["models"][1]["capabilities"] = json!({"optionDescriptors": [
        {"id": "mode", "role": "mode", "type": "select", "options": [{"id": "unrestricted"}]},
    ]});
    let mut saved = model(DEFAULT);
    saved["options"] = json!([{"id": "mode", "value": "unrestricted"}]);
    save(&fixture, json!({"defaultModelSelection": saved})).await?;
    let refused = fixture.invoke("tern_thread_launch", omitted()).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        refused.to_string().contains("Settings / New Thread"),
        "{refused}"
    );
    Ok(())
}
