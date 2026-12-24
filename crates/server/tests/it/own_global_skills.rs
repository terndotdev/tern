//! `provider.skills.*`: each agent's own global skills, read and changed in a scratch home whose
//! `.claude`, `.codex` and `.gemini` stand in for the user's. Nothing here reads the real ones,
//! and no agent is asked anything.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server::bridge;

use crate::common::{
    self, Socket, Streamed, TestResult, call, call_beside, collect, link_folder, open, scratch,
    scratch_tools,
};

/// The stream of the server's config, which carries each provider's row.
const CONFIG: u64 = 1;

/// The last row of `instance` the config stream sent.
fn row<'a>(items: &'a [Value], instance: &str) -> Option<&'a Value> {
    items.iter().rev().find_map(|item| {
        let providers = match item["type"].as_str() {
            Some("snapshot") => &item["config"]["providers"],
            _ => &item["payload"]["providers"],
        };
        let mut rows = providers.as_array()?.iter();
        rows.find(|row| row["instanceId"] == instance)
    })
}

fn skills(row: &Value) -> Vec<&str> {
    let skills = row["skills"].as_array().into_iter().flatten();
    skills.filter_map(|skill| skill["name"].as_str()).collect()
}

/// Waits until `instance` lists exactly `expected`.
async fn until_listed(
    socket: &mut Socket,
    config: &mut Streamed,
    instance: &str,
    expected: &[&str],
) -> TestResult {
    let listed = |items: &[Value]| {
        row(items, instance).is_some_and(|row| {
            row["checkedAt"].is_string() && row["installed"] == true && skills(row) == expected
        })
    };
    collect(socket, CONFIG, config, listed, Duration::from_secs(30)).await?;
    let found = row(&config.items, instance).map(skills);
    assert!(
        listed(&config.items),
        "{instance} lists {found:?}, not {expected:?}"
    );
    Ok(())
}

/// A server on a scratch home, with stand-ins for `claude` and `agy` and no Codex, so Codex's
/// skills are there without it running.
struct Fixture {
    _scratch: tempfile::TempDir,
    home: PathBuf,
    socket: Socket,
    config: Streamed,
    id: u64,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        let (guard, root) = scratch()?;
        let (home, base) = (root.join("home"), root.join("server"));
        fs::create_dir_all(base.join("userdata"))?;
        // An account's folder links the user's skills, as `docs/accounts.md` says.
        let account = root.join("account");
        fs::create_dir_all(home.join(".claude/skills"))?;
        fs::create_dir_all(&account)?;
        link_folder(&home.join(".claude/skills"), &account.join("skills"))?;
        let program = |name: &str, version: &str| {
            let script = format!("#!/bin/sh\necho '{version}'\n");
            tern_server_stand_ins::write(&root, name, &script)
        };
        let claude = program("claude", "2.1.300 (Claude Code)")?;
        let agy = program("agy", "1.5.30")?;
        let no_adapter = tern_server_stand_ins::write(&root, "node", "#!/bin/sh\nexit 1\n")?;
        let settings = json!({ "providerInstances": {
            "claudeAgent": { "driver": "claudeAgent", "enabled": true,
                             "config": { "binaryPath": claude } },
            "claude_work": { "driver": "claudeAgent", "enabled": true,
                             "config": { "binaryPath": claude, "homePath": account } },
            "codex": { "driver": "codex", "enabled": false },
            "antigravity": { "driver": "antigravity", "enabled": true,
                             "config": { "binaryPath": agy, "setupMode": "existing" } },
            "grok": { "driver": "acpRegistry", "enabled": false,
                      "config": { "agentId": "grok" } },
        } });
        fs::write(base.join("userdata/settings.json"), settings.to_string())?;
        let (own, address) = common::start_own_with(&base, scratch_tools(&home)).await?;
        let mut bridge = bridge::Command::new(no_adapter).env("TERN_KEYCHAIN", "off");
        bridge.env.extend(common::clean_environment(&home, &[])?);
        bridge.clear_env = true;
        own.attach_bridge(bridge);
        let mut socket = open(&address).await?;
        common::start_stream(&mut socket, CONFIG, "subscribeServerConfig", &json!({})).await?;
        Ok(Self {
            _scratch: guard,
            home,
            socket,
            config: Streamed::default(),
            id: CONFIG,
        })
    }

    /// Calls `provider.skills.<method>`, and answers its exit.
    async fn exit(&mut self, method: &str, input: Value) -> TestResult<Value> {
        self.id += 1;
        let method = format!("provider.skills.{method}");
        let (socket, config) = (&mut self.socket, &mut self.config);
        call_beside(socket, self.id, &method, &input, CONFIG, config).await
    }

    async fn ask(&mut self, method: &str, input: Value) -> TestResult<Value> {
        let exit = self.exit(method, input).await?;
        assert_eq!(exit["_tag"], "Success", "{method}: {exit}");
        Ok(exit["value"].clone())
    }

    /// Why the server refused the call.
    async fn refusal(&mut self, method: &str, input: Value) -> TestResult<String> {
        let exit = self.exit(method, input).await?;
        assert_eq!(exit["_tag"], "Failure", "{method}: {exit}");
        let error = &exit["cause"][0]["error"];
        assert_eq!(error["_tag"], "GlobalSkillsError", "{exit}");
        Ok(error["reason"].as_str().unwrap_or_default().to_owned())
    }

    async fn until_listed(&mut self, instance: &str, expected: &[&str]) -> TestResult {
        until_listed(&mut self.socket, &mut self.config, instance, expected).await
    }
}

fn shown(path: &Path) -> Value {
    json!(path.display().to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn each_agents_global_skills_are_read_and_changed_in_its_own_folder() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let home = fixture.home.clone();
    for (instance, folders) in [
        ("claudeAgent", vec![home.join(".claude").join("skills")]),
        (
            "codex",
            vec![
                home.join(".codex").join("skills"),
                home.join(".agents").join("skills"),
            ],
        ),
        (
            "antigravity",
            vec![
                home.join(".gemini").join("config").join("skills"),
                home.join(".gemini").join("antigravity-cli").join("skills"),
            ],
        ),
    ] {
        let listed = fixture
            .ask("list", json!({ "instanceId": instance }))
            .await?;
        let paths: Vec<&Value> = listed["folders"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|folder| &folder["path"])
            .collect();
        let expected: Vec<Value> = folders.iter().map(|folder| shown(folder)).collect();
        assert_eq!(paths, expected.iter().collect::<Vec<_>>(), "{instance}");

        let new = json!({ "instanceId": instance, "name": "review",
                          "description": "Reviews a change.", "instructions": "Read the diff." });
        let listed = fixture.ask("create", new.clone()).await?;
        assert_eq!(
            listed["folders"][0]["skills"],
            json!([{ "name": "review", "description": "Reviews a change.", "access": "edit" }])
        );
        assert_eq!(fixture.refusal("create", new).await?, "taken");

        let skill = json!({ "instanceId": instance, "folder": expected[0], "name": "review" });
        let opened = fixture.ask("read", skill.clone()).await?;
        let file = folders[0].join("review").join("SKILL.md");
        assert_eq!(opened["contents"], fs::read_to_string(&file)?.as_str());

        let edited = "---\nname: review\ndescription: Checks a change.\n---\nRead it all.";
        let mut change = skill.clone();
        change["contents"] = json!(edited);
        change["revision"] = opened["revision"].clone();
        let listed = fixture.ask("update", change.clone()).await?;
        assert_eq!(
            listed["folders"][0]["skills"][0]["description"],
            "Checks a change."
        );
        assert_eq!(fs::read_to_string(&file)?, edited);
        assert_eq!(fixture.refusal("update", change).await?, "changed");

        let listed = fixture.ask("delete", skill.clone()).await?;
        assert_eq!(listed["folders"][0]["skills"], json!([]));
        assert!(!folders[0].join("review").exists());
        assert_eq!(fixture.refusal("read", skill).await?, "missing");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_shows_in_every_agent_that_reads_the_folder() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let new = |instance: &str| {
        json!({ "instanceId": instance, "name": "review", "description": "Reviews.",
                "instructions": "Read the diff." })
    };
    for instance in ["claudeAgent", "claude_work", "antigravity"] {
        fixture.until_listed(instance, &[]).await?;
        let row = row(&fixture.config.items, instance).ok_or("the row is listed")?;
        assert_eq!(row["managesGlobalSkills"], true, "{instance}");
    }
    fixture.ask("create", new("claudeAgent")).await?;
    fixture.until_listed("claudeAgent", &["review"]).await?;
    // The other account reads the same folder through its link.
    fixture.until_listed("claude_work", &["review"]).await?;
    let folder = fixture.home.join(".claude").join("skills");
    let skill = json!({ "instanceId": "claudeAgent", "folder": shown(&folder), "name": "review" });
    fixture.ask("delete", skill).await?;
    fixture.until_listed("claudeAgent", &[]).await?;
    fixture.until_listed("claude_work", &[]).await?;

    fixture.ask("create", new("antigravity")).await?;
    fixture.until_listed("antigravity", &["review"]).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_never_leaves_the_folders_or_the_agents_tern_knows() -> TestResult {
    let mut fixture = Fixture::start().await?;
    let home = fixture.home.clone();
    let secret = home.join("secret");
    fs::create_dir_all(&secret)?;
    fs::write(secret.join("SKILL.md"), "nobody reads this")?;
    let folder = home.join(".claude").join("skills");
    link_folder(&secret, &folder.join("linked"))?;

    let skill = |folder: &Path, name: &str| {
        json!({ "instanceId": "claudeAgent", "folder": shown(folder), "name": name,
                "contents": "mine", "revision": "" })
    };
    for method in ["read", "update", "delete"] {
        for (folder, name, reason) in [
            (&folder, "../../secret", "invalid"),
            (&folder, "..", "invalid"),
            (&folder, &*secret.display().to_string(), "invalid"),
            (&folder, "linked", "linked"),
            (&home, "secret", "invalid"),
            // Another agent's folder is not this one's.
            (&home.join(".codex").join("skills"), "review", "invalid"),
        ] {
            let refused = fixture.refusal(method, skill(folder, name)).await?;
            assert_eq!(refused, reason, "{method} {name}");
        }
    }
    let new = json!({ "instanceId": "claudeAgent", "name": "../../escape",
                      "description": "x", "instructions": "y" });
    assert_eq!(fixture.refusal("create", new).await?, "invalid");
    assert!(!home.join("escape").exists());
    assert_eq!(
        fs::read_to_string(secret.join("SKILL.md"))?,
        "nobody reads this"
    );

    for instance in ["grok", "nobody"] {
        let refused = fixture
            .refusal("list", json!({ "instanceId": instance }))
            .await?;
        assert_eq!(refused, "unsupported", "{instance}");
    }
    let malformed = call(
        &mut fixture.socket,
        900,
        "provider.skills.read",
        &json!({ "instanceId": "claudeAgent", "folder": 3 }),
    )
    .await?;
    assert_eq!(malformed["_tag"], "Failure", "{malformed}");
    assert_eq!(malformed["cause"][0]["_tag"], "Die", "{malformed}");
    Ok(())
}
