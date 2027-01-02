//! Imports on a computer other than the one the file was made on.

use std::path::Path;

use serde_json::Value;
use tern_server_paths::testing::local;

use super::*;
use crate::chats::testing::when_refused;
use crate::pending;

impl Computer {
    pub(super) fn read(&self, path: &str) -> String {
        fs::read_to_string(self.home.join(path)).unwrap()
    }

    pub(super) fn json(&self, path: &str) -> Value {
        serde_json::from_str(&self.read(&format!("{}/{path}", self.folders.data))).unwrap()
    }

    pub(super) fn text(&self, sql: &str) -> String {
        self.database()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    fn count(&self, table: &str) -> i64 {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        self.database()
            .query_row(&sql, [], |row| row.get(0))
            .unwrap()
    }

    /// The server starts, taking in what is staged.
    pub(super) fn start(&self) -> BackupLastImport {
        drop(pending::open(&self.base, &self.base.join("userdata")).unwrap());
        self.backup.last_import()
    }

    pub(super) fn inspect(&self, path: &str) -> Result<BackupPreview, Failure> {
        self.backup.inspect(&BackupInspectInput {
            path: path.to_owned(),
            folders: self.folders.clone(),
        })
    }

    /// Everything in the home folder but what an import keeps for itself.
    pub(super) fn everything(&self) -> Vec<(String, Vec<u8>)> {
        let mut found = Vec::new();
        let mut folders = vec![self.home.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(&self.home).unwrap().display().to_string();
                let name = name.replace('\\', "/");
                if path.is_dir() {
                    if !name.ends_with("/backups") {
                        folders.push(path);
                    }
                } else if name.ends_with("statev2.sqlite") {
                    found.push((name, rows(&path).into_bytes()));
                } else if !["last-import.json", "-wal", "-shm"]
                    .iter()
                    .any(|end| name.ends_with(end))
                {
                    found.push((name, fs::read(&path).unwrap()));
                }
            }
        }
        found.sort();
        found
    }
}

/// Every row of a database, which is what counts in one, however its pages lie.
fn rows(path: &Path) -> String {
    let database = Connection::open(path).unwrap();
    let mut tables = database
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
        .unwrap();
    let tables = tables.query_map([], |row| row.get::<_, String>(0)).unwrap();
    let mut text = String::new();
    // SQLite's statistics follow from the rest, and are gathered again when it opens.
    for table in tables
        .map(Result::unwrap)
        .filter(|name| !name.starts_with("sqlite_"))
    {
        let mut select = database
            .prepare(&format!("SELECT * FROM \"{table}\""))
            .unwrap();
        let count = select.column_count();
        let mut rows = select.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let values: Vec<_> = (0..count)
                .map(|index| row.get_ref(index).unwrap())
                .collect();
            text += &format!("{table} {values:?}\n");
        }
    }
    text
}

/// Says which files differ rather than what is in them.
pub(super) fn same(now: &[(String, Vec<u8>)], before: &[(String, Vec<u8>)]) {
    let names = |files: &[(String, Vec<u8>)]| -> Vec<String> {
        files.iter().map(|(name, _)| name.clone()).collect()
    };
    assert_eq!(names(now), names(before));
    for (now, before) in now.iter().zip(before) {
        assert!(now.1 == before.1, "{} changed", now.0);
    }
}

pub(super) fn everything_of(preview: &BackupPreview) -> BackupImportInput {
    let replaces = preview
        .agents
        .iter()
        .flat_map(|agent| agent.replaces.clone());
    BackupImportInput {
        import_id: preview.import_id.clone(),
        sections: ALL.to_vec(),
        agents: AGENTS.to_vec(),
        projects: Vec::new(),
        replaces: replaces.collect(),
    }
}

#[test]
fn another_computer_takes_everything_in_with_its_own_paths() {
    let al = als();
    let exported = al.export("a.tern-backup").unwrap();
    let bo = computer("bo", ".local/tern");
    client(&bo, "bos-phone");
    bo.write(".claude/CLAUDE.md", "Mine.");
    bo.data(
        "claude-accounts.json",
        json!({ "accounts": [{ "id": "b", "home": { "kind": "default" } }] }).to_string(),
    );
    fs::create_dir_all(bo.home.join("work")).unwrap();

    let before = bo.everything();
    let preview = bo.inspect(&exported.path).unwrap();
    assert_eq!((preview.home_from.as_str(), preview.home_to.as_str()), {
        (al.home.to_str().unwrap(), bo.home.to_str().unwrap())
    });
    assert_eq!(
        preview.incoming,
        BackupContents {
            projects: 1,
            threads: 1
        }
    );
    assert_eq!(preview.here, BackupContents::default());
    assert_eq!(preview.turned_off, 3);
    assert_eq!(preview.projects[0].to, bo.path("work"));
    assert!(preview.projects[0].exists);
    assert_eq!(preview.agents[0].replaces, [bo.path(".claude/CLAUDE.md")]);
    let notify = format!("{}/bin/notify done", bo.home.display());
    let shown = |command: &String| command.replace('\\', "/") == notify.replace('\\', "/");
    assert!(preview.commands.iter().any(shown), "{:?}", preview.commands);
    let codex = "npx db --api-key ".to_owned();
    assert!(preview.commands.contains(&codex), "{:?}", preview.commands);
    let script = "deploy --token <removed>".to_owned();
    assert!(preview.commands.contains(&script), "{:?}", preview.commands);
    assert!(
        preview
            .credentials
            .iter()
            .any(|left| left.contains("ANTHROPIC_API_KEY"))
    );

    // What was not agreed to is not replaced.
    let mut chosen = everything_of(&preview);
    chosen.replaces.clear();
    let refused = bo.backup.import(&chosen).unwrap_err();
    assert_eq!(refused.reason, BackupErrorReason::Replaces);
    assert_eq!(refused.paths, [bo.path(".claude/CLAUDE.md")]);

    let staged = bo.backup.import(&everything_of(&preview)).unwrap();
    assert_eq!(bo.count("projection_projects"), 0);
    let outcome = bo.start().outcome.unwrap();
    assert_eq!((outcome.error, &outcome.backup), (None, &staged.backup));

    let home = bo.home.display().to_string();
    let settings = bo.json("server/userdata/settings.json");
    assert_eq!(settings["worktreesDirectory"], bo.path("trees"));
    assert_eq!(
        settings["customSkills"]["review"]["instructions"],
        format!("Look in {home}/work.")
    );
    assert_eq!(
        settings["customHooks"]["h"]["command"],
        format!("{home}/bin/notify done")
    );
    // The account's folder and a program that is not here stay behind.
    assert_eq!(
        settings["providerInstances"]["claudeAgent"]["config"],
        json!({})
    );
    assert_eq!(
        bo.json("server/userdata/workflows/ship.json"),
        json!({ "name": "ship" })
    );
    assert_eq!(
        bo.json("settings.json"),
        json!({ "theme": "dark", "themes": [{ "name": "Mine" }] })
    );
    assert_eq!(
        bo.json("server.json")["servers"],
        json!([{ "origin": "wss://vps" }])
    );
    let accounts = &bo.json("claude-accounts.json")["accounts"];
    assert_eq!(accounts[0]["home"]["kind"], "signedOut");
    assert_eq!(accounts[1]["home"]["kind"], "default");

    assert_eq!(
        bo.text("SELECT workspace_root FROM projection_projects"),
        bo.path("work")
    );
    let threads = "FROM orchestration_v2_projection_threads";
    let thread: Value =
        serde_json::from_str(&bo.text(&format!("SELECT payload_json {threads}"))).unwrap();
    assert_eq!(thread["worktreePath"], bo.path("work/tree"));
    assert_eq!(thread["limitRecovery"]["autoResume"], false);
    assert_eq!(thread["pullRequests"][0]["endedWatch"]["state"], "on");
    assert_eq!(thread["pullRequests"][0].get("watch"), None);
    // The message is found by its new path.
    let search = "SELECT COUNT(*) || '' FROM orchestration_v2_projection_messages \
                  WHERE search_text = json_extract(payload_json, '$.text') AND search_text LIKE";
    let moved = bo.path("work/main.rs");
    assert_eq!(bo.text(&format!("{search} '%{moved}'")), "1");
    // Nothing starts by itself, and the agent's own session is asked for no more.
    for (sql, expected) in [
        (
            "SELECT enabled || COALESCE(webhook_token, '') FROM scheduled_tasks",
            "0",
        ),
        ("SELECT status || held FROM workflow_runs", "paused1"),
        (
            "SELECT status FROM orchestration_v2_effect_outbox",
            "cancelled",
        ),
        (
            "SELECT status FROM orchestration_v2_projection_provider_threads",
            "error",
        ),
        (
            "SELECT group_concat(session_id) FROM auth_sessions",
            "bos-phone",
        ),
    ] {
        assert_eq!(bo.text(sql), expected, "{sql}");
    }
    let attached = bo.base.join("userdata/attachments/t1/shot.png");
    assert_eq!(fs::read(attached).unwrap(), [0x89, 1, 2, 3]);
    assert_eq!(
        bo.read(".claude/CLAUDE.md"),
        format!("Notes are in {home}/notes.\n")
    );
    assert!(
        bo.read(".codex/config.toml")
            .contains(&format!("[projects.'{}']", bo.path("work")))
    );
    assert_eq!(bo.read(".gemini/GEMINI.md"), "Be brief.");

    // What was here is in the backup folder, and nothing is staged any more.
    let kept = Path::new(&staged.backup);
    assert_eq!(
        fs::read_to_string(kept.join("agents/claude/CLAUDE.md")).unwrap(),
        "Mine."
    );
    let database = before
        .iter()
        .find(|(name, _)| name.ends_with("statev2.sqlite"))
        .unwrap();
    let kept = rows(&kept.join("chats/statev2.sqlite"));
    assert!(kept.as_bytes() == database.1);
    assert!(!bo.base.join("imports").exists());
    let after = bo.everything();
    bo.start();
    same(&bo.everything(), &after);
}

#[test]
fn settings_that_say_little_arrive_as_they_are() {
    let (al, bo) = (computer("al", "tern"), computer("bo", "tern"));
    for settings in [
        json!({ "enableAgentHooks": true }),
        json!({ "providerInstances": { "codex": { "driver": "codex" } } }),
        // The limits the user set, one of them turned off.
        json!({
            "sidebarAutoSettleAfterDays": null,
            "idleAgentReleaseMinutes": null,
            "claudeRetryLimitMinutes": 45,
            "antigravitySilenceLimitMinutes": 30,
            "agentSilenceNoticeMinutes": 5,
            "pullRequestWatchCommentLimit": 3,
            "terminalScrollbackLines": 2_000,
            "backgroundActivity": {
                "profile": "custom", "baseProfile": "balanced",
                "overrides": { "providerHealthRefreshInterval": 600_000 },
            },
        }),
    ] {
        al.data("server/userdata/settings.json", settings.to_string());
        let exported = al.export("a.tern-backup").unwrap();
        let preview = bo.inspect(&exported.path).unwrap();
        bo.backup.import(&everything_of(&preview)).unwrap();
        assert_eq!(bo.start().outcome.unwrap().error, None);
        assert_eq!(bo.json("server/userdata/settings.json"), settings);
    }
}

#[test]
fn a_project_goes_where_the_user_says_and_shares_no_folder() {
    let al = als();
    let two = local("/srv/two");
    al.database()
        .execute(
            "INSERT INTO projection_projects (project_id, title, workspace_root, scripts_json, \
             created_at, updated_at) VALUES ('p2', 'Two', ?1, '[]', 'x', 'x')",
            [&two],
        )
        .unwrap();
    let exported = al.export("a.tern-backup").unwrap();
    let bo = computer("bo", "tern");
    let preview = bo.inspect(&exported.path).unwrap();
    let mut chosen = everything_of(&preview);
    let to = |from: &str, to: &str| BackupFolderMove {
        from: from.to_owned(),
        to: to.to_owned(),
    };
    chosen.projects = vec![to(&al.path("work"), &bo.path("nowhere"))];
    let refused = |chosen: &BackupImportInput| bo.backup.import(chosen).unwrap_err().reason;
    assert_eq!(refused(&chosen), BackupErrorReason::Folder);
    let code = bo.path("code");
    fs::create_dir_all(&code).unwrap();
    chosen.projects = vec![to(&al.path("work"), &code), to(&two, &code)];
    assert_eq!(refused(&chosen), BackupErrorReason::Folder);
    // The same file takes another choice.
    chosen.projects.pop();
    bo.backup.import(&chosen).unwrap();
    // One that fails leaves nothing staged of the one before.
    let mut nothing = chosen.clone();
    (nothing.sections, nothing.agents) = (Vec::new(), Vec::new());
    assert_eq!(refused(&nothing), BackupErrorReason::Nothing);
    assert!(!bo.base.join("import-pending.json").exists());
    bo.backup.import(&chosen).unwrap();
    bo.start();
    let folders = "SELECT group_concat(workspace_root) FROM \
                   (SELECT workspace_root FROM projection_projects ORDER BY project_id)";
    assert_eq!(bo.text(folders), format!("{code},{two}"));
}

#[test]
fn a_thread_without_a_project_gets_a_folder_to_go_on_in() {
    let al = als();
    let old_folder = al.base.join("scratch").join("2026-12-24-hi-t1");
    let promoted = al
        .home
        .join(".tern")
        .join("scratch")
        .join("2026-12-24-app-p2");
    al.database()
        .execute(
            "INSERT INTO projection_projects (project_id, title, workspace_root, scripts_json, \
             created_at, updated_at) VALUES ('p2', 'Promoted App', ?1, '[]', 'x', 'x')",
            [promoted.display().to_string()],
        )
        .unwrap();
    al.database()
        .execute(
            "UPDATE orchestration_v2_projection_threads \
             SET payload_json = json_set(payload_json, '$.worktreePath', ?1)",
            [old_folder.display().to_string()],
        )
        .unwrap();
    let exported = al.export("a.tern-backup").unwrap();
    let bo = computer("bo", "tern");
    let bo_scratch = bo
        .home
        .join(".tern")
        .join("scratch")
        .join("2026-12-24-hi-t1");
    let bo_promoted = bo
        .home
        .join(".tern")
        .join("scratch")
        .join("2026-12-24-app-p2");
    let preview = bo.inspect(&exported.path).unwrap();
    // A project promoted from a scratch thread is an ordinary project, not hidden like No project.
    assert!(
        preview
            .projects
            .iter()
            .any(|project| project.title == "Promoted App"
                && project.to == bo_promoted.display().to_string()),
        "{:?}",
        preview.projects
    );
    bo.backup.import(&everything_of(&preview)).unwrap();
    assert!(!bo_scratch.exists());
    assert_eq!(bo.start().outcome.unwrap().error, None);
    let path = "SELECT json_extract(payload_json, '$.worktreePath') \
                FROM orchestration_v2_projection_threads";
    assert_eq!(Path::new(&bo.text(path)), bo_scratch);
    assert!(bo_scratch.is_dir());
    // Promoted projects are not given an empty scratch thread folder by backup restore.
    assert!(!bo_promoted.exists());
    // What it does there stays when the same file is taken in again.
    fs::write(bo_scratch.join("notes.md"), "mine").unwrap();
    let preview = bo.inspect(&exported.path).unwrap();
    bo.backup.import(&everything_of(&preview)).unwrap();
    assert_eq!(bo.start().outcome.unwrap().error, None);
    assert!(bo_scratch.join("notes.md").is_file());
}

// The user took a backup in again on the same computer, and the thread has to find the files it
// made in the folder of an earlier tern, not an empty one in the new place.
#[test]
fn a_thread_without_a_project_keeps_its_earlier_folder_on_the_same_computer() {
    let al = als();
    let scratch = al.base.join("scratch");
    let folder = scratch.join("2026-12-24-hi-t1");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("notes.md"), "mine").unwrap();
    al.database()
        .execute(
            "UPDATE orchestration_v2_projection_threads \
             SET payload_json = json_set(payload_json, '$.worktreePath', ?1)",
            [folder.display().to_string()],
        )
        .unwrap();
    let exported = al.export("a.tern-backup").unwrap();
    let take_in = || {
        let preview = al.inspect(&exported.path).unwrap();
        al.backup.import(&everything_of(&preview)).unwrap();
        assert_eq!(al.start().outcome.unwrap().error, None);
        let path = "SELECT json_extract(payload_json, '$.worktreePath') \
                    FROM orchestration_v2_projection_threads";
        assert_eq!(Path::new(&al.text(path)), folder);
    };
    take_in();
    assert!(folder.join("notes.md").is_file());
    // Without its folder it gets an empty one there, as no agent starts in one that is gone.
    fs::remove_dir_all(&folder).unwrap();
    take_in();
    assert!(folder.is_dir());
}

#[test]
fn threads_at_work_stop_an_import() {
    let al = als();
    let exported = al.export("a.tern-backup").unwrap();
    let preview = al.inspect(&exported.path).unwrap();
    work(&al);
    let refused = al.backup.import(&everything_of(&preview)).unwrap_err();
    assert_eq!(refused.reason, BackupErrorReason::Running);
}

/// A staged import on bo's computer, with threads of its own there.
pub(super) fn staged() -> (Computer, Vec<(String, Vec<u8>)>) {
    let exported = als();
    let file = exported.export("a.tern-backup").unwrap();
    let bo = computer("bo", "tern");
    bo.data("settings.json", r#"{"theme":"light"}"#);
    bo.data("server/userdata/settings.json", "{}");
    bo.data("server/userdata/attachments/t9/a.txt", "mine");
    bo.write(".claude/CLAUDE.md", "Mine.");
    fill(&bo, "Mine", "mine");
    let before = bo.everything();
    let preview = bo.inspect(&file.path).unwrap();
    bo.backup.import(&everything_of(&preview)).unwrap();
    (bo, before)
}

#[test]
fn an_import_waits_until_the_server_before_it_closed_the_database() {
    let (bo, _) = staged();
    let ending = bo.database();
    ending
        .pragma_update(None, "journal_mode", "WAL")
        .and_then(|()| ending.execute("DELETE FROM auth_sessions", []))
        .unwrap();
    // The server writes once more and ends, after the import found its database open.
    when_refused(move || {
        let last = "INSERT INTO auth_sessions (session_id, subject, scopes, method, issued_at, \
                    expires_at) VALUES ('last', 'phone', '[]', 'x', 'x', 'x')";
        ending.execute(last, []).unwrap();
    });
    let outcome = bo.start().outcome.unwrap();
    assert_eq!(outcome.error, None);
    assert_eq!(bo.text("SELECT session_id FROM auth_sessions"), "last");
    let kept = Connection::open(Path::new(&outcome.backup).join("chats/statev2.sqlite")).unwrap();
    let last = kept.query_row("SELECT session_id FROM auth_sessions", [], |row| row.get(0));
    assert_eq!(last, Ok("last".to_owned()));
}

pub(super) fn edit_plan(computer: &Computer, edit: impl FnOnce(&mut Value)) {
    let path = computer.base.join("import-pending.json");
    let mut plan: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    edit(&mut plan);
    fs::write(path, plan.to_string()).unwrap();
}

#[test]
fn an_import_that_fails_leaves_everything_as_it_was() {
    // A database that does not open once it is in place.
    let (bo, before) = staged();
    let ready = fs::read_dir(bo.base.join("imports"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let database = Connection::open(ready.join("ready/chats/statev2.sqlite")).unwrap();
    database
        .execute("DELETE FROM effect_sql_migrations", [])
        .unwrap();
    drop(database);
    let outcome = bo.start().outcome.unwrap();
    let error = outcome.error.unwrap();
    assert!(error.contains("baseline"), "{error}");
    same(&bo.everything(), &before);

    // A move in the middle that cannot be made.
    let (bo, before) = staged();
    edit_plan(&bo, |plan| {
        let moves = plan["moves"].as_array_mut().unwrap();
        moves.last_mut().unwrap()["from"] = json!("/no/such/file");
    });
    assert!(bo.start().outcome.unwrap().error.is_some());
    same(&bo.everything(), &before);
}

#[test]
fn a_start_after_tern_stopped_in_the_middle_puts_everything_back() {
    let (bo, before) = staged();
    // The first three moves, the last of them only half done.
    edit_plan(&bo, |plan| {
        plan["phase"] = json!("applying");
        for (index, step) in plan["moves"].as_array_mut().unwrap().iter_mut().enumerate() {
            let at = |name: &str| step[name].as_str().map(PathBuf::from);
            let (from, to, keep) = (at("from"), at("to").unwrap(), at("keep").unwrap());
            step["had"] = json!(to.exists());
            if index < 3 && to.exists() {
                fs::create_dir_all(keep.parent().unwrap()).unwrap();
                fs::rename(&to, keep).unwrap();
            }
            if let Some(from) = from.filter(|_| index < 2) {
                fs::rename(from, to).unwrap();
            }
        }
    });
    assert!(
        bo.start()
            .outcome
            .unwrap()
            .error
            .unwrap()
            .contains("stopped")
    );
    same(&bo.everything(), &before);
}

#[test]
fn a_file_that_is_not_whole_or_not_terns_changes_nothing() {
    let al = als();
    let exported = al.export("a.tern-backup").unwrap();
    let bo = computer("bo", "tern");
    bo.data("settings.json", r#"{"theme":"light"}"#);
    let before = bo.everything();
    let whole = fs::read(&exported.path).unwrap();
    fs::write(&exported.path, &whole[..whole.len() / 2]).unwrap();
    let refused = bo.inspect(&exported.path).unwrap_err();
    assert_eq!(refused.reason, BackupErrorReason::Damaged);
    same(&bo.everything(), &before);

    // An opened file that is given up is forgotten.
    fs::write(&exported.path, &whole).unwrap();
    let preview = bo.inspect(&exported.path).unwrap();
    bo.backup.import(&everything_of(&preview)).unwrap();
    bo.backup
        .discard(&BackupRef {
            import_id: preview.import_id.clone(),
        })
        .unwrap();
    assert_eq!(bo.start(), BackupLastImport::default());
    same(&bo.everything(), &before);
    let expired = bo.backup.import(&everything_of(&preview)).unwrap_err();
    assert_eq!(expired.reason, BackupErrorReason::Expired);
}

/// al's backup file with its database changed by `edit`, and its hash with it.
fn with_database(edit: impl FnOnce(&Path)) -> (Computer, String) {
    use crate::archive::{self, Item};
    let al = als();
    let exported = al.export("a.tern-backup").unwrap();
    let files = al.home.join("files");
    let mut manifest = archive::read(Path::new(&exported.path), &files).unwrap();
    edit(&files.join("chats/statev2.sqlite"));
    let listed = std::mem::take(&mut manifest.files).into_iter();
    let items: Vec<Item> = listed
        .map(|entry| Item::file(entry.path.clone(), files.join(entry.path)))
        .collect();
    let path = al.path("b.tern-backup");
    archive::write(Path::new(&path), manifest, &items).unwrap();
    (al, path)
}

#[test]
fn a_database_tern_did_not_write_is_refused_or_loses_what_it_brought() {
    let bo = computer("bo", "tern");
    let before = bo.everything();
    let sql = |sql: &'static str| {
        move |path: &Path| Connection::open(path).unwrap().execute_batch(sql).unwrap()
    };
    let refused = |edit: &dyn Fn(&Path)| {
        let (_al, path) = with_database(edit);
        let refused = bo.inspect(&path).unwrap_err();
        same(&bo.everything(), &before);
        refused.reason
    };
    let damaged = BackupErrorReason::Damaged;
    assert_eq!(
        refused(&|path| fs::write(path, "not a database").unwrap()),
        damaged
    );
    // Whole at its start, with the pages after it gone wrong.
    let torn = |path: &Path| {
        let mut content = fs::read(path).unwrap();
        let from = content.len() / 4;
        content[from..].fill(0xA5);
        fs::write(path, content).unwrap();
    };
    assert_eq!(refused(&torn), damaged);
    assert_eq!(refused(&sql("CREATE TABLE extra (x)")), damaged);
    assert_eq!(refused(&sql("DROP TABLE scheduled_tasks")), damaged);
    let other = BackupErrorReason::OtherVersion;
    assert_eq!(
        refused(&sql(
            "DELETE FROM effect_sql_migrations WHERE migration_id = 1"
        )),
        other
    );

    let (_al, path) = with_database(sql(
        "CREATE TRIGGER planted AFTER UPDATE ON projection_projects
           BEGIN DELETE FROM projection_projects; END;
         CREATE VIEW seen AS SELECT 1;",
    ));
    let preview = bo.inspect(&path).unwrap();
    bo.backup.import(&everything_of(&preview)).unwrap();
    assert_eq!(bo.start().outcome.unwrap().error, None);
    assert_eq!(bo.count("projection_projects"), 1);
    let schema = "SELECT COUNT(*) || '' FROM sqlite_schema WHERE type IN ('trigger', 'view')";
    let fresh = computer("cy", "tern");
    assert_eq!(bo.text(schema), fresh.text(schema));
}

#[test]
fn an_import_writes_through_the_users_own_link() {
    let al = computer("al", "tern");
    al.write(".claude/CLAUDE.md", "Kept elsewhere.");
    let exported = al.export("a.tern-backup").unwrap();
    let bo = computer("bo", "tern");
    bo.write("dotfiles/claude.md", "Bo's.");
    fs::create_dir_all(bo.home.join(".claude")).unwrap();
    let linked = bo.home.join(".claude/CLAUDE.md");
    testing::link(&bo.home.join("dotfiles/claude.md"), &linked).unwrap();
    let preview = bo.inspect(&exported.path).unwrap();
    assert_eq!(preview.agents[0].replaces, [bo.path("dotfiles/claude.md")]);
    bo.backup.import(&everything_of(&preview)).unwrap();
    bo.start();
    assert!(linked.is_symlink());
    assert_eq!(bo.read("dotfiles/claude.md"), "Kept elsewhere.");
}
