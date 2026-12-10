use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use serde_json::json;
use tern_server_acp::antigravity::profile::BrowserHelper;

use super::*;
use crate::driver::UsageAccess;

/// A stand-in for the user's `agy`: its version, its usage, and an ACP agent with two models.
const FAKE_AGY: &str = r#"#!/usr/bin/env python3
import json, sys
if sys.argv[1:] == ["--version"]:
    print("1.5.12 (fake)")
    sys.exit(0)
if sys.argv[1:] == ["usage", "--json"]:
    print(json.dumps({"groups": [{"name": "Gemini Models", "buckets": [
        {"id": "gemini_5h", "window": "5 hours", "remaining_fraction": 0.5}]}]}))
    sys.exit(0)
if sys.argv[1:] != ["acp"]:
    sys.exit(2)
model = "flash"
def config():
    return [{"id": "model", "name": "Model", "category": "model", "type": "select",
             "currentValue": model,
             "options": [{"value": "flash", "name": "Gemini Flash"},
                         {"value": "pro", "name": "Gemini Pro"}]}]
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message or "method" not in message:
        continue
    method = message["method"]
    result = {}
    if method == "initialize":
        result = {"protocolVersion": 1, "agentInfo": {"name": "agy", "version": "1.5.12"},
                  "agentCapabilities": {"loadSession": True}}
    elif method == "session/new":
        result = {"sessionId": "6f1c2a52-8a1e-4d7a-9c2b-1d2e3f4a5b6c", "configOptions": config(),
                  "modes": {"currentModeId": "default",
                            "availableModes": [{"id": "default", "name": "Default"}]}}
    elif method == "session/set_config_option":
        model = message["params"]["value"]
        result = {"configOptions": config()}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}) + "\n")
    sys.stdout.flush()
"#;

fn write_executable(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn driver(host: &Host) -> Arc<AntigravityDriver> {
    AntigravityDriver::new(
        host,
        Options {
            browser_helper: BrowserHelper {
                program: "/bin/true".into(),
                args: Vec::new(),
            },
            keychain: None,
            client_version: "0.1.13".into(),
        },
    )
}

async fn until(snapshot: &ManagedSnapshot, ready: impl Fn(&Value) -> bool) -> Value {
    let mut changes = snapshot.subscribe();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let current = changes.borrow_and_update().clone();
            if ready(&current) {
                return current;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the snapshot never got there: {}", snapshot.get()))
}

#[tokio::test]
async fn an_instance_without_settings_runs_the_users_agy_and_lists_its_models_and_limits() {
    let dir = tempfile::tempdir().unwrap();
    let host = crate::testing::host(dir.path(), &json!({}));
    let bin = dir.path().join("bin");
    write_executable(&bin.join("agy"), FAKE_AGY);
    let home = dir.path().join("home");
    let token = home.join(".gemini/antigravity-cli/antigravity-oauth-token");
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(
        &token,
        r#"{"token":{"refresh_token":"r"},"id_token_email":"me@example.com"}"#,
    )
    .unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let variable = |name: &str, value: &str| json!({ "name": name, "value": value });
    let instance = driver(&host)
        .create(CreateInput {
            instance_id: "antigravity".into(),
            display_name: None,
            accent_color: None,
            environment: json!([
                variable("PATH", &path),
                variable("HOME", &home.display().to_string()),
                variable("TERN_KEYCHAIN", "off"),
            ]),
            enabled: true,
            usage_access: UsageAccess::new(true),
            config: json!({ "setupMode": "existing" }),
            host: host.clone(),
        })
        .await
        .unwrap();
    let snapshot = instance.snapshot().clone();
    snapshot.start();
    let loaded = until(&snapshot, |current| {
        current["models"]
            .as_array()
            .is_some_and(|models| !models.is_empty())
            && current["usageLimits"]["windows"].is_array()
    })
    .await;
    assert_eq!(loaded["status"], "ready");
    assert_eq!(loaded["version"], "1.5.12");
    assert_eq!(loaded["auth"]["status"], "authenticated");
    assert_eq!(loaded["auth"]["email"], "me@example.com");
    assert_eq!(loaded["setup"]["canAuthenticate"], false);
    let slugs: Vec<_> = loaded["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["slug"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert!(slugs.contains(&"flash".to_owned()) && slugs.contains(&"pro".to_owned()));
    assert_eq!(loaded["usageLimits"]["windows"][0]["usedPercent"], 50);
    // Signing out in a terminal shows at the next check.
    std::fs::remove_file(&token).unwrap();
    let signed_out = snapshot.refresh().await;
    assert_eq!(signed_out["auth"]["status"], "unauthenticated");
    assert_eq!(
        signed_out["message"],
        "Run `agy acp --login` in a terminal, then refresh."
    );
    // The models go with the next refresh, which finds no sign-in.
    instance.refresh_models().unwrap().await.unwrap();
    assert_eq!(snapshot.get()["models"], json!([]));
    instance.close();
    snapshot.close();
}

/// Whether process `pid` still runs.
fn running(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[tokio::test]
async fn a_throwaway_agent_whose_work_is_dropped_is_still_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let host = crate::testing::host(dir.path(), &json!({}));
    let bin = dir.path().join("bin");
    write_executable(&bin.join("agy-acp"), FAKE_AGY);
    // The agent writes its process id, then becomes the fake agy.
    write_executable(
        &bin.join("agy"),
        "#!/bin/sh\necho $$ > \"$HOME/agy.pid\"\nexec \"$(dirname \"$0\")/agy-acp\" \"$@\"\n",
    );
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let variable = |name: &str, value: &str| json!({ "name": name, "value": value });
    let driver = driver(&host);
    let instance = driver
        .create(CreateInput {
            instance_id: "antigravity".into(),
            display_name: None,
            accent_color: None,
            environment: json!([
                variable("PATH", &path),
                variable("HOME", &home.display().to_string()),
                variable("TERN_KEYCHAIN", "off"),
            ]),
            enabled: true,
            usage_access: UsageAccess::new(true),
            config: json!({ "setupMode": "existing" }),
            host: host.clone(),
        })
        .await
        .unwrap();
    let core = driver.shared.core("antigravity").unwrap();
    let mut disposable = catalog::disposable(&core).await.unwrap();
    disposable.start().await.unwrap();
    let pid = std::fs::read_to_string(home.join("agy.pid")).unwrap();
    let pid = pid.trim();
    assert!(running(pid));
    // Work that timed out or was stopped drops its runtime without closing it.
    drop(disposable);
    tokio::time::timeout(Duration::from_secs(10), async {
        while running(pid) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the dropped agent kept running");
    instance.close();
}
