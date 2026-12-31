//! Whole exports and imports between two computers, each a scratch home of its own.

mod imports;
mod systems;

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::json;
use tern_protocol::backup::*;
use tern_server_paths::testing;
use tern_server_store::db::Database;

use crate::{Backup, Failure};

const KEY: &str = "sk-ant-fake00000000000000000000";
/// What each fake credential file holds, so an archive can be searched for it.
const SECRET: &str = "FAKE-CREDENTIAL-CONTENT";

struct Computer {
    _root: tempfile::TempDir,
    home: PathBuf,
    folders: BackupFolders,
    base: PathBuf,
    backup: Backup,
}

/// A home folder of `user` with tern's folders in `place`, and an open and shut database.
fn computer(user: &str, place: &str) -> Computer {
    let root = tempfile::tempdir().unwrap();
    let home = tern_server_paths::canonicalize(root.path())
        .unwrap()
        .join(user);
    let data = home.join(place);
    let base = data.join("server");
    fs::create_dir_all(&base).unwrap();
    drop(Database::open(&base.join("userdata")).unwrap());
    let id = format!("environment-{user}");
    let backup = Backup::new(
        base.clone(),
        Some(home.clone()),
        Box::new(move || Ok(id.clone())),
    );
    Computer {
        _root: root,
        folders: BackupFolders {
            config: data.display().to_string(),
            data: data.display().to_string(),
        },
        home,
        base,
        backup,
    }
}

impl Computer {
    fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        let path = self.home.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn data(&self, path: &str, text: impl AsRef<[u8]>) {
        self.write(&format!("{}/{path}", self.folders.data), text);
    }

    fn database(&self) -> Connection {
        Connection::open(self.base.join("userdata/statev2.sqlite")).unwrap()
    }

    /// What is at `path` in the home folder, as this OS writes it.
    fn path(&self, path: &str) -> String {
        let path = self.home.join(PathBuf::from_iter(path.split('/')));
        path.display().to_string()
    }

    fn export(&self, name: &str) -> Result<BackupExported, Failure> {
        self.backup.export(&BackupExportInput {
            path: self.path(name),
            folders: self.folders.clone(),
            sections: ALL.to_vec(),
            agents: AGENTS.to_vec(),
        })
    }
}

const ALL: [BackupSection; 3] = [
    BackupSection::App,
    BackupSection::Server,
    BackupSection::Chats,
];
const AGENTS: [BackupAgent; 3] = [BackupAgent::Claude, BackupAgent::Codex, BackupAgent::Gemini];

/// al's computer: settings, a thread with an attachment, CLIs, and sign-ins that stay.
fn als() -> Computer {
    let al = computer("al", "Library/tern");
    let home = al.home.display();
    al.data(
        "settings.json",
        json!({ "theme": "dark", "themes": [{ "name": "Mine" }], "nodePath": "/no/such/node" })
            .to_string(),
    );
    al.data(
        "server.json",
        json!({ "servers": [{ "origin": "wss://vps", "token": SECRET }], "active": "wss://vps" })
            .to_string(),
    );
    al.data("muted-threads.json", r#"["wss://vps t1"]"#);
    al.data(
        "claude-accounts.json",
        json!({ "accounts": [
            { "id": "a", "email": "al@example.com", "home": { "kind": "profile", "folder": "p" } },
            { "id": "b", "home": { "kind": "default" } },
        ] })
        .to_string(),
    );
    al.data("tokens.json", SECRET);
    al.data("claude-profiles/p/.credentials.json", SECRET);
    al.data("server/userdata/secrets/key.bin", SECRET);
    al.data("server/userdata/environment-id", "environment-al");
    let claude = json!({ "driver": "claudeAgent", "config": {
        "homePath": format!("{}/claude-profiles/p", al.folders.data),
        "binaryPath": al.path("bin/claude"),
    } });
    al.data(
        "server/userdata/settings.json",
        json!({
            "worktreesDirectory": al.path("trees"),
            "customSkills": { "review": {
                "description": "Reviews.", "instructions": format!("Look in {home}/work."),
            } },
            "customHooks": { "h": {
                "event": "stop", "command": format!("{home}/bin/notify done"), "timeout": 60,
            } },
            "mcpServers": { "linear": { "transport": {
                "type": "http", "url": "https://mcp.example/a",
                "headers": [{ "name": "Authorization", "value": SECRET, "sensitive": true }],
            } } },
            "providerInstances": { "claudeAgent": claude },
        })
        .to_string(),
    );
    al.data("server/userdata/workflows/ship.json", r#"{"name":"ship"}"#);
    let deploy = json!({ "name": "deploy", "command": format!("tool --token {SECRET}") });
    al.data("server/userdata/workflows/deploy.json", deploy.to_string());
    al.data("server/userdata/attachments/t1/shot.png", [0x89, 1, 2, 3]);
    al.write(".claude/CLAUDE.md", format!("Notes are in {home}/notes.\n"));
    al.write(
        ".claude/settings.json",
        json!({ "env": { "ANTHROPIC_API_KEY": KEY } }).to_string(),
    );
    al.write(".claude/skills/pdf/SKILL.md", "Read PDFs.");
    al.write(".claude/skills/pdf/key.md", format!("It is {KEY}"));
    al.write(
        ".claude/hooks/notify.sh",
        format!("curl -H 'Authorization: Bearer {SECRET}' https://x\n"),
    );
    al.write(
        ".claude/hooks/lint.sh",
        "curl -H \"X-Api-Key: $KEY\" https://x\n",
    );
    al.write(
        ".claude/hooks/login.sh",
        "export DB_PASSWORD=12345\ncurl -u al:admin https://host\n",
    );
    al.write(
        ".claude/skills/pdf/db.json",
        r#"{ "db": { "password": 12345 } }"#,
    );
    al.write(".claude/.credentials.json", SECRET);
    al.write(".claude/projects/x/session.jsonl", SECRET);
    al.write(".claude.json", SECRET);
    al.write(
        ".codex/config.toml",
        format!(
            "model = \"gpt\"\nnotify_token = \"{SECRET}\"\n[projects.'{}']\n\
             [mcp_servers.db]\ncommand = \"npx\"\nargs = [\"db\", \"--api-key\", \"{SECRET}\"]\n",
            al.path("work")
        ),
    );
    al.write(".codex/auth.json", SECRET);
    al.write(".gemini/GEMINI.md", "Be brief.");
    al.write(".gemini/oauth_creds.json", SECRET);
    fill(&al, "One", "work");
    let database = al.database();
    let command = json!({ "command": format!("deploy --token {SECRET}") });
    let scripts = json!([command]).to_string();
    let event = json!({ "scripts": [command] }).to_string();
    let kept = json!({ "kept": { "definition": { "steps": [command] } } }).to_string();
    for (sql, value) in [
        ("UPDATE projection_projects SET scripts_json = ?1", &scripts),
        (
            "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, stream_version, \
             event_type, occurred_at, actor_kind, payload_json, metadata_json) \
             VALUES ('v1', 'project', 'p1', 0, 'project.created', 'x', 'client', ?1, '{}')",
            &event,
        ),
        (
            "UPDATE scheduled_tasks SET prompt = 'Go with ' || json_extract(?1, '$[0].command')",
            &scripts,
        ),
        (
            "INSERT INTO workflow_triggers (trigger_id, next_at, tern_trigger_json) \
             VALUES ('nightly', 'x', ?1)",
            &event,
        ),
        (
            "UPDATE workflow_runs SET input_json = ?1, tern_definition_json = ?1, \
             tern_title = json_extract(?1, '$.kept.definition.steps[0].command')",
            &kept,
        ),
        (
            "INSERT INTO workflow_waits (run_id, name, workflow, token, schema_json, request_json, \
             opened_at) VALUES ('r1', 'ask', 'ship', 'x', '{}', ?1, 'x')",
            &event,
        ),
        (
            "INSERT INTO workflow_store (key, value_json, updated_at) \
             VALUES ('tern/definitions/deploy/1', ?1, 'x'), ('tern/definitions/ship/1', '{}', 'x')",
            &kept,
        ),
    ] {
        database.execute(sql, [value]).unwrap();
    }
    al
}

/// A project in `folder` with a thread that ran, and everything around it that does not move along
/// as it is.
fn fill(computer: &Computer, title: &str, folder: &str) {
    let inside = |name: &str| computer.path(&format!("{folder}/{name}"));
    let folder = &computer.path(folder);
    let now = "2026-12-24T00:00:00.000Z";
    let thread = json!({
        "id": "t1", "worktreePath": inside("tree"),
        "limitRecovery": { "autoResume": true },
        "pullRequests": [{ "url": "https://x/1", "watch": { "state": "on" } }],
    });
    let native = json!({ "id": "pt1", "status": "idle", "nativeThreadRef": { "nativeId": "n1" } });
    let text = format!("Open {}", inside("main.rs"));
    let message = json!({ "id": "m1", "text": text });
    let database = computer.database();
    let run = |sql: &str, values: &[&str]| {
        database
            .execute(sql, rusqlite::params_from_iter(values))
            .unwrap();
    };
    run(
        "INSERT INTO projection_projects (project_id, title, workspace_root, scripts_json, \
         created_at, updated_at) VALUES ('p1', ?1, ?2, '[]', ?3, ?3)",
        &[title, folder, now],
    );
    run(
        "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
         default_provider, runtime_mode, interaction_mode, created_at, updated_at, payload_json) \
         VALUES ('t1', 'p1', ?1, 'claudeAgent', 'full-access', 'default', ?2, ?2, ?3)",
        &[title, now, &thread.to_string()],
    );
    run(
        "INSERT INTO orchestration_v2_projection_provider_threads (provider_thread_id, thread_id, \
         provider, status, updated_at, payload_json) VALUES ('pt1', 't1', 'claudeAgent', 'idle', \
         ?1, ?2)",
        &[now, &native.to_string()],
    );
    run(
        "INSERT INTO orchestration_v2_projection_messages (message_id, thread_id, role, streaming, \
         created_at, updated_at, payload_json, search_text) VALUES ('m1', 't1', 'user', 0, ?1, ?1, \
         ?2, ?3)",
        &[now, &message.to_string(), &text],
    );
    run(
        "INSERT INTO scheduled_tasks (task_id, title, prompt, enabled, schedule_json, project_id, \
         workspace_strategy_json, model_selection_json, runtime_mode, interaction_mode, created_by, \
         creation_source, created_at, updated_at, next_run_at, last_run_status, run_count, \
         webhook_token, webhook_secret) VALUES ('s1', 'Daily', 'Go', 1, '{}', 'p1', '{}', '{}', \
         'full-access', 'default', 'user', 'app', ?1, ?1, ?1, 'never', 0, ?2, ?2)",
        &[now, SECRET],
    );
    run(
        "INSERT INTO workflow_runs (run_id, workflow, version, engine_tag, idempotency_key, title, \
         status, started_at, updated_at) VALUES ('r1', 'ship', 1, 'x', 'k', 'Ship', 'running', ?1, \
         ?1)",
        &[now],
    );
    run(
        "INSERT INTO orchestration_v2_effect_outbox (effect_id, command_id, thread_id, effect_type, \
         payload_json, status, available_at, created_at, updated_at) VALUES ('e1', 'c1', 't1', \
         'provider-turn.start', '{}', 'pending', ?1, ?1, ?1)",
        &[now],
    );
    client(computer, SECRET);
}

fn client(computer: &Computer, session: &str) {
    let sql = "INSERT INTO auth_sessions (session_id, subject, scopes, method, issued_at, \
               expires_at) VALUES (?1, 'phone', '[]', 'x', 'x', 'x')";
    computer.database().execute(sql, [session]).unwrap();
}

/// Everything in a backup file, unpacked.
fn unpacked(path: &str) -> Vec<u8> {
    let mut content = Vec::new();
    let file = fs::File::open(path).unwrap();
    std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(file), &mut content).unwrap();
    content
}

fn holds(content: &[u8], text: &str) -> bool {
    content
        .windows(text.len())
        .any(|window| window == text.as_bytes())
}

#[test]
fn a_backup_holds_no_credential_and_says_what_it_left() {
    let al = als();
    let exported = al.export("a.tern-backup").unwrap();
    let content = unpacked(&exported.path);
    for expected in ["Look in ", "X-Api-Key: $KEY", r#"{"name":"ship"}"#] {
        assert!(holds(&content, expected), "{expected}");
    }
    for credential in [SECRET, KEY, "al:admin", r#""password""#] {
        assert!(!holds(&content, credential), "{credential}");
    }
    let left: Vec<&str> = exported
        .left_out
        .iter()
        .map(|left| left.path.as_str())
        .collect();
    for expected in [
        "settings.json: mcpServers.linear.transport.headers.Authorization",
        "~/.claude/hooks/login.sh",
        "~/.claude/hooks/notify.sh",
        "~/.claude/settings.json: env.ANTHROPIC_API_KEY",
        "~/.claude/skills/pdf/db.json",
        "~/.claude/skills/pdf/key.md",
        "~/.codex/config.toml: mcp_servers.db.args",
        "~/.codex/config.toml: notify_token",
    ] {
        assert!(left.contains(&expected), "{expected} in {left:?}");
    }
    assert!(left.iter().any(|path| path.ends_with("deploy.json")));
    // What was set up in the database counts as the settings do.
    for expected in [
        "Daily: prompt",
        "One: command",
        "Ship: kept.definition.steps.command",
        "Ship: title",
        "deploy/1: kept.definition.steps.command",
        "nightly: scripts.command",
        "ship: scripts.command",
    ] {
        assert!(left.contains(&expected), "{expected} in {left:?}");
    }
    assert!(holds(&content, "deploy --token <removed>"));
    assert!(holds(&content, "tern/definitions/ship/1"));
    assert!(!holds(&content, "tern/definitions/deploy/1"));
    // What tern does while it exports is not left behind.
    assert_eq!(fs::read_dir(al.base.join("exports")).unwrap().count(), 0);
}

#[test]
fn settings_that_say_little_go_along_as_they_are() {
    let al = computer("al", "tern");
    for settings in [
        json!({ "enableAgentHooks": true }),
        json!({ "providerInstances": { "codex": { "driver": "codex" } } }),
    ] {
        al.data("server/userdata/settings.json", settings.to_string());
        let exported = al.export("a.tern-backup").unwrap();
        assert!(holds(&unpacked(&exported.path), &settings.to_string()));
    }
}

/// Has an agent work in al's thread.
fn work(computer: &Computer) {
    computer
        .database()
        .execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, provider, \
             status, requested_at, payload_json) VALUES ('r', 't1', 1, 'x', 'running', 'x', '{}')",
            [],
        )
        .unwrap();
}

#[test]
fn threads_at_work_stop_an_export_of_the_chats() {
    let al = als();
    work(&al);
    let survey = al.backup.survey(&al.folders).unwrap();
    assert_eq!(survey.running_threads, 1);
    assert_eq!(survey.agents.len(), 3);
    let refused = al.export("a.tern-backup").unwrap_err();
    assert_eq!(refused.reason, BackupErrorReason::Running);
    assert!(!al.home.join("a.tern-backup").exists());
}

#[test]
fn an_export_writes_nowhere_among_terns_own_files() {
    let al = als();
    let refused = al.export("Library/tern/settings.json").unwrap_err();
    assert_eq!(refused.reason, BackupErrorReason::Folder);
    let settings = fs::read(al.home.join("Library/tern/settings.json")).unwrap();
    assert!(settings.starts_with(b"{"));
}

#[test]
fn an_export_through_a_link_writes_nowhere_among_terns_own_files() {
    let al = als();
    let link = |to: &str, at: &str| {
        testing::link(&al.home.join(to), &al.home.join(at)).unwrap();
    };
    link("Library/tern", "alias");
    link("Library/tern/server/userdata", "state");
    fs::create_dir(al.home.join("backups")).unwrap();
    link("backups", "elsewhere");
    for path in ["alias/settings.json", "state/statev2.sqlite"] {
        let before = fs::read(al.home.join(path)).unwrap();
        let refused = al.export(path).unwrap_err();
        assert_eq!(refused.reason, BackupErrorReason::Folder, "{path}");
        assert_eq!(fs::read(al.home.join(path)).unwrap(), before, "{path}");
    }
    // Any other link leads where the user meant it to.
    let exported = al.export("elsewhere/a.tern-backup").unwrap();
    assert_eq!(exported.path, al.path("elsewhere/a.tern-backup"));
    assert!(al.home.join("backups/a.tern-backup").is_file());
}

#[test]
fn links_are_followed_only_within_the_home_folder() {
    let al = computer("al", "tern");
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("a.md"), "outside").unwrap();
    al.write("dotfiles/shared/SKILL.md", "Kept elsewhere.");
    al.write(".ssh/id_ed25519", "a key");
    al.write(".claude/skills/own/SKILL.md", "Mine.");
    let link = |to: &Path, at: &str| testing::link(to, &al.home.join(".claude").join(at)).unwrap();
    link(&al.home.join("dotfiles/shared"), "skills/shared");
    link(outside.path(), "skills/theirs");
    link(&al.home.join(".ssh"), "skills/keys");
    link(&al.home.join(".claude/skills"), "skills/own/again");
    let found = crate::agents::collect(&al.home, BackupAgent::Claude);
    let paths: Vec<&str> = found.items.iter().map(|item| item.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "agents/claude/skills/own/SKILL.md",
            "agents/claude/skills/shared/SKILL.md"
        ]
    );
    let left: Vec<_> = (found.left_out.iter())
        .map(|left| (left.path.as_str(), left.reason))
        .collect();
    assert_eq!(
        left,
        [
            ("~/.claude/skills/keys", BackupLeftOutReason::Credential),
            ("~/.claude/skills/own/again", BackupLeftOutReason::Link),
            ("~/.claude/skills/theirs", BackupLeftOutReason::Link),
        ]
    );
}

#[test]
fn a_linked_file_is_taken_along_only_from_the_home_folder() {
    let al = computer("al", "tern");
    let outside = tempfile::tempdir().unwrap();
    let theirs = outside.path().join("a.md");
    fs::write(&theirs, "outside").unwrap();
    al.write("dotfiles/CLAUDE.md", "Kept elsewhere.");
    let claude = al.home.join(".claude");
    fs::create_dir_all(claude.join("commands")).unwrap();
    testing::link(
        &al.home.join("dotfiles/CLAUDE.md"),
        &claude.join("CLAUDE.md"),
    )
    .unwrap();
    testing::link(&theirs, &claude.join("commands/a.md")).unwrap();
    let found = crate::agents::collect(&al.home, BackupAgent::Claude);
    let paths: Vec<&str> = found.items.iter().map(|item| item.path.as_str()).collect();
    assert_eq!(paths, ["agents/claude/CLAUDE.md"]);
    let [left] = &found.left_out[..] else {
        panic!("only the link out stays: {:?}", found.left_out);
    };
    assert_eq!(
        (left.path.as_str(), left.reason),
        ("~/.claude/commands/a.md", BackupLeftOutReason::Link)
    );
}
