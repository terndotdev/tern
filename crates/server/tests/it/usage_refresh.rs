//! A completed Antigravity turn rereads its quota and publishes it on the config stream.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server::bridge;

use crate::common::{
    self, Socket, Streamed, TestResult, call, call_beside, collect, open, replay, scratch_tools,
};

async fn wait_for_quota(socket: &mut Socket, config: &mut Streamed, percent: f64) -> TestResult {
    let found = |items: &[Value]| {
        items.iter().any(|item| {
            let providers = match item["type"].as_str() {
                Some("snapshot") => &item["config"]["providers"],
                _ => &item["payload"]["providers"],
            };
            providers.as_array().is_some_and(|providers| {
                providers.iter().any(|provider| {
                    provider["instanceId"] == "antigravity"
                        && provider["usageLimits"]["windows"][0]["usedPercent"]
                            .as_f64()
                            .is_some_and(|used| (used - percent).abs() < 0.001)
                })
            })
        })
    };
    collect(socket, 1, config, found, Duration::from_secs(15)).await?;
    assert!(
        found(&config.items),
        "Antigravity did not report {percent}%"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn completed_antigravity_turn_refreshes_its_quota() -> TestResult {
    let scratch = tempfile::tempdir().unwrap();
    let root = tern_server_files::canonicalize(scratch.path()).unwrap();
    let home = root.join("home");
    let base = root.join("server");
    let cwd = root.join("project");
    let agy = root.join("agy");
    let token = home.join(".gemini/antigravity-cli/antigravity-oauth-token");
    fs::create_dir_all(token.parent().unwrap()).unwrap();
    fs::create_dir_all(base.join("userdata")).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    fs::write(&agy, include_str!("../fixtures/fake-agy-usage.py")).unwrap();
    fs::set_permissions(&agy, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        agy.with_extension("json"),
        json!({"groups": [{"name": "Gemini Models", "buckets": [
            {"id": "gemini_5h", "window": "5 hours", "remaining_fraction": 0.875}
        ]}]})
        .to_string(),
    )
    .unwrap();
    fs::write(
        &token,
        r#"{"token":{"refresh_token":"fake"},"id_token_email":"fixture@example.invalid"}"#,
    )
    .unwrap();
    fs::write(
        base.join("userdata/settings.json"),
        json!({"providerInstances": {
            "codex": {"driver": "codex", "enabled": false},
            "claudeAgent": {"driver": "claudeAgent", "enabled": false},
            "antigravity": {"driver": "antigravity", "enabled": true, "config": {
                "binaryPath": agy, "setupMode": "existing"
            }}
        }})
        .to_string(),
    )
    .unwrap();
    let (own, address) = common::start_own_with(&base, scratch_tools(&home)).await?;
    let mut bridge = bridge::Command::new("/usr/bin/false")
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .env("TERN_KEYCHAIN", "off");
    bridge.clear_env = true;
    own.attach_bridge(bridge);
    let mut socket = open(&address).await?;
    let reply = call(
        &mut socket,
        2,
        "projects.mutate",
        &json!({
            "type": "project.create", "commandId": "p", "projectId": "p-main",
            "title": "Quota fixture", "workspaceRoot": cwd,
        }),
    )
    .await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    let mut thread = replay::create_thread("t-usage", "default");
    thread["modelSelection"] = json!({"instanceId": "antigravity", "model": "gemini-flash"});
    let reply = call(&mut socket, 3, "orchestration.dispatchCommand", &thread).await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");

    let mut config = Streamed::default();
    common::start_stream(&mut socket, 1, "subscribeServerConfig", &json!({})).await?;
    wait_for_quota(&mut socket, &mut config, 12.5).await?;
    let reply = call_beside(
        &mut socket,
        4,
        "orchestration.dispatchCommand",
        &replay::message("t-usage", 0),
        1,
        &mut config,
    )
    .await?;
    assert_eq!(reply["_tag"], "Success", "{reply}");
    tokio::time::timeout(
        Duration::from_secs(15),
        replay::settle(&base.join("userdata/statev2.sqlite"), "t-usage", 1),
    )
    .await
    .expect("the fake turn settles");
    let status: String = own
        .db
        .read(|tx| {
            tx.query_row(
                "SELECT status FROM orchestration_v2_projection_runs WHERE thread_id = 't-usage'",
                [],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(status, "completed");
    wait_for_quota(&mut socket, &mut config, 35.).await?;
    Ok(())
}
