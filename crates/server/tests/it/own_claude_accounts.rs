//! `server.checkClaudeAccount`: the limits of Claude accounts not in use, read with Claude Code
//! in each account's folder, through the server, the Claude adapter in `bridge/` and a fake
//! Claude Code (`bridge/test/fixtures/fake-claude.mjs`), so nothing reaches Anthropic. It runs
//! as `claude_pipe.rs` does, with Node and the adapter's packages.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::common::{self, TestResult, call, node, open, scratch, scratch_tools, source_bridge};

const CHECK: &str = "server.checkClaudeAccount";
const FAKE_CLAUDE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../bridge/test/fixtures/fake-claude.mjs"
);

/// A Claude home signed in to `email`, `used` percent into its session window.
fn signed_in(home: &Path, email: &str, used: f64) -> std::io::Result<()> {
    fs::create_dir_all(home)?;
    let usage = json!({
        "email": email,
        "delayMs": 300,
        "rateLimits": { "five_hour": { "utilization": used, "resets_at": "2099-01-01T00:00:00Z" } },
    });
    fs::write(home.join("fake-usage.json"), usage.to_string())
}

fn log(home: &Path) -> std::io::Result<String> {
    fs::read_to_string(home.join("fake-log"))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Node and the Claude adapter's packages; see the file's comment"]
async fn each_accounts_limits_are_read_in_its_own_folder() -> TestResult {
    let node = node().unwrap();
    let (_scratch, root) = scratch().unwrap();
    let home = root.join("home");
    let base = root.join("tern/server");
    let profiles = root.join("tern/claude-profiles");
    let work: PathBuf = profiles.join("work");
    let personal: PathBuf = profiles.join("personal");
    signed_in(&home.join(".claude"), "default@example.invalid", 10.).unwrap();
    signed_in(&work, "work@example.invalid", 20.).unwrap();
    signed_in(&personal, "personal@example.invalid", 30.).unwrap();
    signed_in(&root.join("elsewhere"), "stranger@example.invalid", 40.).unwrap();

    let claude = root.join("claude");
    let script = format!(
        "#!/bin/sh\nexec '{}' '{FAKE_CLAUDE}' \"$@\"\n",
        node.display()
    );
    fs::write(&claude, script).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir_all(base.join("userdata")).unwrap();
    // Claude runs in `work`, as after a switch to it.
    let settings = json!({ "providerInstances": {
        "codex": { "driver": "codex", "enabled": false },
        "antigravity": { "driver": "antigravity", "enabled": false },
        "claudeAgent": { "driver": "claudeAgent", "enabled": true, "config": {
            "binaryPath": claude, "homePath": work,
        } },
    } });
    fs::write(base.join("userdata/settings.json"), settings.to_string()).unwrap();

    let (own, address) = common::start_own_with(&base, scratch_tools(&home)).await?;
    let mut bridge = source_bridge(&node)
        .unwrap()
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .env("TERN_KEYCHAIN", "off");
    bridge.clear_env = true;
    own.attach_bridge(bridge);

    let check = async |home: Value| -> TestResult<Value> {
        let mut socket = open(&address).await?;
        let input = json!({ "instanceId": "claudeAgent", "homePath": home });
        call(&mut socket, 1, CHECK, &input).await
    };
    // Two at once for one folder: the second waits for the first.
    let (default, one, two) = tokio::try_join!(
        check(Value::Null),
        check(json!(personal)),
        check(json!(personal)),
    )?;
    for (answer, email, used) in [
        (&default, "default@example.invalid", 10.),
        (&one, "personal@example.invalid", 30.),
        (&two, "personal@example.invalid", 30.),
    ] {
        assert_eq!(answer["_tag"], "Success", "{answer}");
        assert_eq!(answer["value"]["email"], email);
        let window = &answer["value"]["limits"]["windows"][0];
        assert_eq!(window["id"], "five_hour");
        assert_eq!(window["usedPercent"].as_f64(), Some(used));
    }
    assert_eq!(
        log(&personal).unwrap(),
        "start\nanswered\nend\nstart\nanswered\nend\n"
    );
    assert_eq!(
        log(&home.join(".claude")).unwrap(),
        "start\nanswered\nend\n"
    );

    let stranger = root.join("elsewhere");
    let refused = check(json!(stranger)).await?;
    assert_eq!(refused["_tag"], "Failure", "{refused}");
    assert!(!stranger.join("fake-log").exists());
    Ok(())
}
