//! Project defaults across the mutation RPC, live shell stream and snapshots.

use std::path::Path;
use std::time::Duration;

use crate::common::{Socket, Streamed, TestResult, call, collect, open, start_own, start_stream};
use serde_json::{Value, json};

const MUTATE: &str = "projects.mutate";
const SHELL: &str = "orchestration.subscribeShell";

async fn create(socket: &mut Socket, id: &str, folder: &Path) -> TestResult {
    std::fs::create_dir(folder)?;
    let reply = call(
        socket,
        1,
        MUTATE,
        &json!({
            "type": "project.create", "commandId": format!("create-{id}"), "projectId": id,
            "title": "Studio", "workspaceRoot": folder,
        }),
    )
    .await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    Ok(())
}

async fn patch(socket: &mut Socket, command: &str, defaults: Value) -> TestResult<Value> {
    call(socket, 2, MUTATE, &json!({
        "type": "project.updateThreadDefaults", "commandId": command, "projectId": "studio", "defaults": defaults,
    })).await
}

async fn snapshot(address: &str) -> TestResult<Vec<Value>> {
    let mut socket = open(address).await?;
    let mut stream = Streamed::default();
    start_stream(&mut socket, 1, SHELL, &json!({})).await?;
    collect(
        &mut socket,
        1,
        &mut stream,
        |items| !items.is_empty(),
        Duration::from_secs(10),
    )
    .await?;
    let snapshot = stream
        .items
        .first()
        .ok_or("project defaults test received no shell snapshot")?;
    Ok(snapshot["snapshot"]["projects"]
        .as_array()
        .ok_or("project defaults shell snapshot has no projects")?
        .clone())
}

#[tokio::test]
async fn project_defaults_are_atomic_scoped_and_published() -> TestResult {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let (first_server, first_url) = start_own(first.path()).await?;
    let (_, second_url) = start_own(second.path()).await?;
    let mut writer = open(&first_url).await?;
    let mut other = open(&second_url).await?;
    create(&mut writer, "studio", &first.path().join("studio")).await?;
    create(&mut writer, "other", &first.path().join("other")).await?;
    create(&mut other, "studio", &second.path().join("studio")).await?;
    let settings = first_server.settings.current();

    let mut listener = open(&first_url).await?;
    let mut stream = Streamed::default();
    start_stream(&mut listener, 1, SHELL, &json!({})).await?;
    collect(
        &mut listener,
        1,
        &mut stream,
        |items| !items.is_empty(),
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(stream.items[0]["kind"], "snapshot");

    let primary = json!({"instanceId":"codex","model":"example","options":[{"id":"reasoningEffort","value":"high"}]});
    let fallback = json!({"instanceId":"claude","model":"example-backup"});
    let saved = patch(
        &mut writer,
        "save",
        json!({
            "defaultModelSelection": primary,
            "fallbackModelSelection": fallback,
            "defaultThreadEnvMode": "worktree",
            "defaultRuntimeMode": "approval-required",
        }),
    )
    .await?;
    assert_eq!(saved["_tag"], "Success", "{saved}");
    collect(
        &mut listener,
        1,
        &mut stream,
        |items| {
            items
                .iter()
                .any(|item| item["kind"] == "project.updated" && item["project"]["id"] == "studio")
        },
        Duration::from_secs(10),
    )
    .await?;
    let live = &stream
        .items
        .iter()
        .find(|item| item["kind"] == "project.updated")
        .unwrap()["project"];
    for (key, expected) in [
        ("defaultModelSelection", primary.clone()),
        ("fallbackModelSelection", fallback.clone()),
        ("defaultThreadEnvMode", json!("worktree")),
        ("defaultRuntimeMode", json!("approval-required")),
    ] {
        assert_eq!(saved["value"][key], expected);
        assert_eq!(live[key], expected);
    }

    let invalid = patch(
        &mut writer,
        "bad",
        json!({
            "defaultRuntimeMode": "full-access",
            "defaultModelSelection": {"instanceId":"not a slug","model":"example"},
        }),
    )
    .await?;
    assert_eq!(invalid["_tag"], "Failure", "{invalid}");
    let reset = patch(
        &mut writer,
        "reset",
        json!({"defaultModelSelection": null, "defaultThreadEnvMode": null}),
    )
    .await?;
    assert_eq!(reset["_tag"], "Success", "{reset}");
    assert!(reset["value"]["defaultModelSelection"].is_null());
    assert!(reset["value"]["defaultThreadEnvMode"].is_null());
    assert_eq!(reset["value"]["fallbackModelSelection"], fallback);
    assert_eq!(reset["value"]["defaultRuntimeMode"], "approval-required");

    let local = snapshot(&first_url).await?;
    let remote = snapshot(&second_url).await?;
    let studio = local.iter().find(|row| row["id"] == "studio").unwrap();
    assert_eq!(studio["fallbackModelSelection"], fallback);
    assert_eq!(studio["defaultRuntimeMode"], "approval-required");
    assert!(studio["defaultModelSelection"].is_null());
    for project in [
        local.iter().find(|row| row["id"] == "other").unwrap(),
        &remote[0],
    ] {
        assert_eq!(project["title"], studio["title"]);
        assert!(project["defaultModelSelection"].is_null());
        assert!(project["defaultThreadEnvMode"].is_null());
        assert!(project.get("fallbackModelSelection").is_none());
        assert!(project.get("defaultRuntimeMode").is_none());
    }

    let cleared = patch(
        &mut writer,
        "clear",
        json!({"fallbackModelSelection": null, "defaultRuntimeMode": null}),
    )
    .await?;
    assert_eq!(cleared["_tag"], "Success", "{cleared}");
    let replay = patch(
        &mut writer,
        "save",
        json!({
            "defaultModelSelection": primary, "fallbackModelSelection": fallback,
            "defaultThreadEnvMode": "worktree", "defaultRuntimeMode": "approval-required",
        }),
    )
    .await?;
    assert_eq!(replay["_tag"], "Success", "{replay}");
    assert!(replay["value"]["defaultModelSelection"].is_null());
    assert!(replay["value"].get("fallbackModelSelection").is_none());
    assert!(replay["value"].get("defaultRuntimeMode").is_none());
    assert_eq!(first_server.settings.current(), settings);
    Ok(())
}
