//! `server.checkClaudeAccount`: the limits of Claude accounts not in use, read with Claude Code
//! in each account's folder, through the server, the Claude adapter in `bridge/` and a fake
//! Claude Code (`bridge/test/fixtures/fake-claude.mjs`), so nothing reaches Anthropic. It runs
//! as `claude_pipe.rs` does, with Node and the adapter's packages.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::common::{
    self, PATIENCE, TestResult, call, node, open, scratch, scratch_tools, source_bridge,
};

const CHECK: &str = "server.checkClaudeAccount";
const FAKE_CLAUDE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../bridge/test/fixtures/fake-claude.mjs"
);

/// A Claude home signed in to `email`, `used` percent into its session window. With `hold`, Claude
/// Code tells that only once the home has a file `release`.
fn signed_in(home: &Path, email: &str, used: f64, hold: bool) -> std::io::Result<()> {
    fs::create_dir_all(home)?;
    let usage = json!({
        "email": email,
        "hold": hold,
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
    signed_in(&home.join(".claude"), "default@example.invalid", 10., false).unwrap();
    signed_in(&work, "work@example.invalid", 20., false).unwrap();
    signed_in(&personal, "personal@example.invalid", 30., true).unwrap();
    signed_in(
        &root.join("elsewhere"),
        "stranger@example.invalid",
        40.,
        false,
    )
    .unwrap();

    let script = format!(
        "#!/bin/sh\nexec '{}' '{FAKE_CLAUDE}' \"$@\"\n",
        node.display()
    );
    let claude = tern_server_stand_ins::write(&root, "claude", &script).unwrap();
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
    let mut bridge = source_bridge(&node).unwrap().env("TERN_KEYCHAIN", "off");
    bridge.env.extend(common::clean_environment(&home, &[])?);
    bridge.clear_env = true;
    own.attach_bridge(bridge);

    let check = async |home: Value| -> TestResult<Value> {
        let mut socket = open(&address).await?;
        let input = json!({ "instanceId": "claudeAgent", "homePath": home });
        call(&mut socket, 1, CHECK, &input).await
    };
    let let_go = async {
        tokio::time::timeout(PATIENCE, async {
            while log(&personal).is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .map_err(|_| "Claude Code never started for the account")?;
        // Time for the second to start, were it not to wait.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(log(&personal)?, "start\n");
        fs::write(personal.join("release"), "")?;
        TestResult::Ok(())
    };
    // Two at once for one folder: the second waits for the first.
    let (default, one, two, ()) = tokio::try_join!(
        check(Value::Null),
        check(json!(personal)),
        check(json!(personal)),
        let_go,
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
