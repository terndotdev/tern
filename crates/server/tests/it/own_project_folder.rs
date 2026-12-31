//! Pointing a project at the folder it was moved to: its threads go on there with what they had,
//! Claude's memory of it comes along, and a folder it cannot have is refused with why.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_protocol::project::{FolderChange, FolderRefusal, PROJECT_FOLDER_MISSING};
use tern_server::own::Own;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::common::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const PATIENCE: Duration = Duration::from_secs(20);

struct Fixture {
    _scratch: tempfile::TempDir,
    home: PathBuf,
    own: Arc<Own>,
    socket: Socket,
    turns: UnboundedReceiver<fake_provider::Turn>,
    calls: u64,
}

fn commit(folder: &Path, file: &str) -> std::io::Result<()> {
    std::fs::write(folder.join(file), "first\n")?;
    git(folder, &["add", file])?;
    git(folder, &["commit", "-q", "-m", file])
}

/// The folder Claude Code names after the real `path`.
fn claude_name(path: &Path) -> String {
    let dashed = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    path.display().to_string().chars().map(dashed).collect()
}

impl Fixture {
    /// The project `p-main` in a repository at `work`.
    async fn new() -> TestResult<Self> {
        let (scratch, home) = scratch()?;
        repository(&home.join("work"))?;
        commit(&home.join("work"), "readme")?;
        let (own, address) = start_own_with(&home.join("server"), scratch_tools(&home)).await?;
        let claude = home.join("claude");
        std::fs::create_dir(&claude)?;
        own.projects
            .attach_claude_homes(move || vec![claude.clone()]);
        let turns = fake_provider::controlled(&own);
        let socket = open(&address).await?;
        let mut this = Self {
            _scratch: scratch,
            home,
            own,
            socket,
            turns,
            calls: 0,
        };
        this.create("p-main", "Work", "work").await?;
        Ok(this)
    }

    /// The place of `path`, with the separators of the system, as the server has it.
    fn at(&self, path: &str) -> PathBuf {
        let names: PathBuf = path.split('/').collect();
        self.home.join(names)
    }

    async fn call(&mut self, method: &str, input: &Value) -> TestResult<Value> {
        self.calls += 1;
        call(&mut self.socket, self.calls, method, input).await
    }

    async fn done(&mut self, method: &str, input: Value) -> TestResult<Value> {
        let answer = self.call(method, &input).await?;
        assert_eq!(answer["_tag"], "Success", "{method}: {answer}");
        Ok(answer["value"].clone())
    }

    async fn create(&mut self, id: &str, title: &str, folder: &str) -> TestResult<Value> {
        let input = json!({
            "type": "project.create", "commandId": format!("c-{id}"), "projectId": id,
            "title": title, "workspaceRoot": self.at(folder),
        });
        self.done("projects.mutate", input).await
    }

    async fn thread(&mut self, id: &str, worktree: Option<&str>) -> TestResult {
        let mut thread = replay::create_thread(id, "");
        thread["modelSelection"] = fake_provider::selection();
        thread["worktreePath"] = json!(worktree.map(|path| self.at(path)));
        self.done(DISPATCH, thread).await?;
        Ok(())
    }

    async fn say(&mut self, thread: &str, index: usize) -> TestResult<fake_provider::Turn> {
        self.done(DISPATCH, replay::message(thread, index)).await?;
        let turn = tokio::time::timeout(PATIENCE, self.turns.recv()).await;
        Ok(turn
            .map_err(|_| "no turn started")?
            .ok_or("no fake provider")?)
    }

    /// Runs the thread's turn `index` in `folder`, where it writes a file of its name.
    async fn work(&mut self, thread: &str, index: usize, folder: &str) -> TestResult {
        let turn = self.say(thread, index).await?;
        let folder = self.at(folder);
        assert_eq!(
            turn.input["runtimePolicy"]["cwd"],
            json!(folder),
            "{thread}"
        );
        assert!(folder.join("readme").exists());
        std::fs::write(folder.join(format!("{thread}-{index}")), "new\n")?;
        turn.answer("Done.").await?;
        let db = self.at("server/userdata/statev2.sqlite");
        replay::settle(&db, thread, index + 1).await;
        replay::effects_done(&db, thread).await;
        Ok(())
    }

    /// Whether the changes of the thread's turn `index` show the file it wrote.
    async fn shows_changes(&mut self, thread: &str, index: usize) -> TestResult<bool> {
        let range = json!({
            "threadId": thread, "fromTurnCount": index, "toTurnCount": index + 1,
        });
        let diff = self.done("orchestration.getTurnDiff", range).await?;
        let diff = diff["diff"].as_str().unwrap_or_default();
        Ok(diff.contains(&format!("+++ b/{thread}-{index}")))
    }

    async fn change(&mut self, folder: &str, anyway: bool) -> TestResult<Value> {
        let input = json!({
            "type": "project.update", "commandId": format!("c-folder-{}", self.calls),
            "projectId": "p-main", "workspaceRoot": self.at(folder),
            "allowOtherRepository": anyway,
        });
        self.call("projects.mutate", &input).await
    }

    /// Changes the folder and gives what was left behind.
    async fn change_to(&mut self, folder: &str, anyway: bool) -> TestResult<FolderChange> {
        let answer = self.change(folder, anyway).await?;
        assert_eq!(answer["_tag"], "Success", "{answer}");
        assert_eq!(answer["value"]["id"], "p-main");
        assert_eq!(answer["value"]["workspaceRoot"], json!(self.at(folder)));
        Ok(serde_json::from_value(
            answer["value"]["folderChange"].clone(),
        )?)
    }

    /// Why the folder is refused, once nothing of the project changed.
    async fn refused(&mut self, folder: &str) -> TestResult<FolderRefusal> {
        let was: String = self.stored("SELECT workspace_root FROM projection_projects")?;
        let answer = self.change(folder, false).await?;
        assert_eq!(answer["_tag"], "Failure", "{answer}");
        let error = failure(&answer).ok_or(format!("no failure in {answer}"))?;
        assert!(
            error["message"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
        assert_eq!(
            self.stored("SELECT workspace_root FROM projection_projects")?,
            was
        );
        FolderRefusal::from_server(error).ok_or(format!("no refusal in {error}").into())
    }

    fn db(&self) -> rusqlite::Result<Connection> {
        Connection::open(self.at("server/userdata/statev2.sqlite"))
    }

    /// The first value `sql` gives.
    fn stored(&self, sql: &str) -> TestResult<String> {
        Ok(self.db()?.query_row(sql, [], |row| row.get(0))?)
    }

    fn memory(&self, folder: &str) -> PathBuf {
        let projects = self.at("claude/projects");
        projects.join(claude_name(&self.at(folder))).join("memory")
    }

    fn remember(&self, folder: &str, note: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(self.memory(folder))?;
        std::fs::write(self.memory(folder).join("MEMORY.md"), note)
    }

    fn remembers(&self, folder: &str) -> Option<String> {
        std::fs::read_to_string(self.memory(folder).join("MEMORY.md")).ok()
    }
}

/// The error an answer failed with.
fn failure(answer: &Value) -> Option<&Value> {
    let find = |value: &Value| value.get("folderRefusal").is_some();
    fn walk<'a>(value: &'a Value, find: &dyn Fn(&Value) -> bool) -> Option<&'a Value> {
        if find(value) {
            return Some(value);
        }
        match value {
            Value::Array(items) => items.iter().find_map(|item| walk(item, find)),
            Value::Object(fields) => fields.values().find_map(|field| walk(field, find)),
            _ => None,
        }
    }
    walk(answer, &find)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moved_projects_threads_go_on_in_its_new_folder() -> TestResult {
    let mut fixture = Fixture::new().await?;
    let (beside, inside) = ("trees/fix", "work/.trees/inside");
    let work = fixture.at("work");
    for (path, branch) in [(beside, "fix"), (inside, "inside")] {
        let path = fixture.at(path).display().to_string();
        git(&work, &["worktree", "add", "-q", "-b", branch, &path])?;
    }
    fixture.thread("main", None).await?;
    fixture.thread("beside", Some(beside)).await?;
    fixture.thread("inside", Some(inside)).await?;
    for (thread, folder) in [("main", "work"), ("beside", beside), ("inside", inside)] {
        fixture.work(thread, 0, folder).await?;
        assert!(fixture.shows_changes(thread, 0).await?, "{thread}");
    }
    let schedule = json!({
        "commandId": "c-nightly", "title": "Nightly", "prompt": "Look around.", "enabled": false,
        "schedule": { "type": "interval", "everyMs": 3_600_000 }, "projectId": "p-main",
        "workspaceStrategy": { "type": "existing_worktree", "worktreePath": fixture.at(inside) },
        "modelSelection": fake_provider::selection(), "runtimeMode": "full-access",
        "interactionMode": "default", "createdBy": "user", "creationSource": "web",
    });
    fixture.done("scheduledTasks.upsert", schedule).await?;
    fixture.remember("work", "Use tabs.")?;
    fixture.thread("quiet", Some(inside)).await?;
    let time = "SELECT updated_at FROM orchestration_v2_projection_threads \
                WHERE thread_id = 'quiet'";
    let quiet_since = fixture.stored(time)?;

    std::fs::create_dir(fixture.at("new"))?;
    tern_server_paths::move_folder(&work, &fixture.at("new/place"))?;
    let left = fixture.change_to("new/place", false).await?;
    assert_eq!(left, FolderChange::default());

    // Moving a thread along is no work in it.
    assert_eq!(fixture.stored(time)?, quiet_since);
    let inside = "new/place/.trees/inside";
    let strategy = fixture.stored("SELECT workspace_strategy_json FROM scheduled_tasks")?;
    let strategy: Value = serde_json::from_str(&strategy)?;
    assert_eq!(strategy["worktreePath"], json!(fixture.at(inside)));
    let quiet = "SELECT json_extract(payload_json, '$.worktreePath') \
                 FROM orchestration_v2_projection_threads WHERE thread_id = 'quiet'";
    assert_eq!(json!(fixture.stored(quiet)?), json!(fixture.at(inside)));
    for (thread, folder) in [
        ("main", "new/place"),
        ("beside", beside),
        ("inside", inside),
    ] {
        assert!(fixture.shows_changes(thread, 0).await?, "{thread}");
        said(&fixture.at(folder), &["status"])?;
        fixture.work(thread, 1, folder).await?;
        assert!(fixture.shows_changes(thread, 1).await?, "{thread}");
    }
    assert_eq!(fixture.remembers("new/place").as_deref(), Some("Use tabs."));
    assert_eq!(fixture.remembers("work").as_deref(), Some("Use tabs."));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_the_project_cannot_have_is_refused_with_why() -> TestResult {
    let mut fixture = Fixture::new().await?;
    let path = |fixture: &Fixture, name: &str| fixture.at(name).display().to_string();
    std::fs::create_dir(fixture.at("other"))?;
    fixture.create("p-other", "Other", "other").await?;
    std::fs::write(fixture.at("file"), "")?;
    let work = fixture.at("work");
    git(&work, &["clone", "-q", ".", "../place"])?;

    let gone = path(&fixture, "gone");
    assert_eq!(
        fixture.refused("gone").await?,
        FolderRefusal::NotFound { path: gone }
    );
    let file = path(&fixture, "file");
    assert_eq!(
        fixture.refused("file").await?,
        FolderRefusal::NotFolder { path: file }
    );
    // By any name of the folder.
    link_folder(&fixture.at("other"), &fixture.at("link"))?;
    for name in ["other", "link"] {
        let project = "Other".to_owned();
        assert_eq!(
            fixture.refused(name).await?,
            FolderRefusal::Taken { project }
        );
    }

    fixture.thread("busy", None).await?;
    let turn = fixture.say("busy", 0).await?;
    let thread = "Thread busy".to_owned();
    let refusal = FolderRefusal::ThreadRunning { thread };
    assert_eq!(fixture.refused("place").await?, refusal);
    turn.answer("Done.").await?;
    replay::settle(&fixture.at("server/userdata/statev2.sqlite"), "busy", 1).await;

    let run = "INSERT INTO workflow_runs (run_id, workflow, version, engine_tag, idempotency_key, \
                 title, status, started_at, updated_at, input_json) \
               VALUES ('r', 'w', 1, '', 'r', 'Ship it', 'running', '', '', '{\"project\":\"p-main\"}'); \
               INSERT INTO workflow_steps (run_id, name, kind, status, started_at) \
               VALUES ('r', 'merge', 'step', 'running', '');";
    fixture.db()?.execute_batch(run)?;
    let refusal = FolderRefusal::StepRunning {
        run: "Ship it".into(),
    };
    assert_eq!(fixture.refused("place").await?, refusal);
    fixture
        .db()?
        .execute_batch("UPDATE workflow_steps SET kind = 'ask'")?;

    let shell = |cwd: &Path| json!({ "threadId": "busy", "terminalId": "t", "cwd": cwd });
    fixture.done("terminal.open", shell(&work)).await?;
    let thread = Some("Thread busy".to_owned());
    let refusal = FolderRefusal::TerminalOpen { thread };
    assert_eq!(fixture.refused("place").await?, refusal);
    let close = json!({ "threadId": "busy", "terminalId": "t" });
    fixture.done("terminal.close", close).await?;

    // Nothing is in the way any more, and a step that waits for a person works nowhere.
    fixture.change_to("place", false).await?;
    fixture.own.terminals.shutdown().await;
    Ok(())
}

/// Someone who picks another repository most likely missed the folder, so the project moves there
/// only once they say so. What the threads keep of the old one stays, and so does Claude's memory.
#[tokio::test(flavor = "multi_thread")]
async fn another_repository_takes_a_word_from_the_user() -> TestResult {
    let mut fixture = Fixture::new().await?;
    fixture.thread("main", None).await?;
    fixture.work("main", 0, "work").await?;
    fixture.remember("work", "Use tabs.")?;
    std::fs::create_dir(fixture.at("plain"))?;
    repository(&fixture.at("stranger"))?;
    commit(&fixture.at("stranger"), "readme")?;
    // The checkpoint of the thread's turn still says which repository the project had.
    tern_server_paths::move_folder(&fixture.at("work"), &fixture.at("moved"))?;
    for (folder, is_repository) in [("plain", false), ("stranger", true)] {
        let refusal = FolderRefusal::OtherRepository { is_repository };
        assert_eq!(fixture.refused(folder).await?, refusal);
    }
    let left = fixture.change_to("stranger", true).await?;
    assert_eq!(left, FolderChange::default());
    assert_eq!(fixture.remembers("stranger"), None);
    fixture.work("main", 1, "stranger").await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_memory_other_projects_still_use_or_that_is_in_the_way_stays() -> TestResult {
    let mut fixture = Fixture::new().await?;
    std::fs::create_dir(fixture.at("work/sub"))?;
    fixture.create("p-sub", "Sub", "work/sub").await?;
    fixture.remember("work", "Use tabs.")?;
    tern_server_paths::move_folder(&fixture.at("work"), &fixture.at("place"))?;
    // The memory is that of the whole repository, and the other project is still in the old one.
    fixture.change_to("place", false).await?;
    assert_eq!(fixture.remembers("place"), None);

    // The last one of them brings it, from below the top of the repository.
    let sub = json!({
        "type": "project.update", "commandId": "c-sub", "projectId": "p-sub",
        "workspaceRoot": fixture.at("place/sub"),
    });
    fixture.done("projects.mutate", sub).await?;
    assert_eq!(fixture.remembers("place").as_deref(), Some("Use tabs."));

    fixture.remember("last", "Use spaces.")?;
    let delete = json!({
        "type": "project.delete", "commandId": "c-gone", "projectId": "p-sub", "force": true,
    });
    fixture.done("projects.mutate", delete).await?;
    tern_server_paths::move_folder(&fixture.at("place"), &fixture.at("last"))?;
    let left = fixture.change_to("last", false).await?;
    let [memory] = &left.memories_left[..] else {
        return Err(format!("one memory is in the way: {left:?}").into());
    };
    let paths = [&memory.from, &memory.to].map(PathBuf::from);
    assert_eq!(paths, [fixture.memory("place"), fixture.memory("last")]);
    assert_eq!(memory.error, None);
    assert_eq!(fixture.remembers("last").as_deref(), Some("Use spaces."));
    Ok(())
}

/// A project of several repositories is in none itself, so there is nothing to ask about.
#[tokio::test(flavor = "multi_thread")]
async fn a_plain_folder_moves_with_the_repositories_in_it() -> TestResult {
    let mut fixture = Fixture::new().await?;
    let input = json!({
        "type": "project.delete", "commandId": "c-none", "projectId": "p-main", "force": true,
    });
    fixture.done("projects.mutate", input).await?;
    repository(&fixture.at("many/one"))?;
    commit(&fixture.at("many/one"), "readme")?;
    let tree = fixture.at("trees/one").display().to_string();
    git(
        &fixture.at("many/one"),
        &["worktree", "add", "-q", "-b", "one", &tree],
    )?;
    let input = json!({
        "type": "project.create", "commandId": "c-many", "projectId": "p-many", "title": "Many",
        "workspaceRoot": fixture.at("many"),
    });
    fixture.done("projects.mutate", input).await?;
    let mut thread = replay::create_thread("one", "");
    thread["projectId"] = json!("p-many");
    thread["modelSelection"] = fake_provider::selection();
    thread["worktreePath"] = json!(tree);
    fixture.done(DISPATCH, thread).await?;
    tern_server_paths::move_folder(&fixture.at("many"), &fixture.at("place"))?;
    let input = json!({
        "type": "project.update", "commandId": "c-place", "projectId": "p-many",
        "workspaceRoot": fixture.at("place"),
    });
    let project = fixture.done("projects.mutate", input).await?;
    let left: FolderChange = serde_json::from_value(project["folderChange"].clone())?;
    assert!(left.is_whole(), "{left:?}");
    assert_eq!(
        project["trackedFolders"][0]["path"],
        json!(fixture.at("place/one"))
    );
    said(&fixture.at("trees/one"), &["status"])?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_git_cannot_find_again_is_named() -> TestResult {
    let mut fixture = Fixture::new().await?;
    let tree = fixture.at("trees/fix");
    let path = tree.display().to_string();
    git(
        &fixture.at("work"),
        &["worktree", "add", "-q", "-b", "fix", &path],
    )?;
    fixture.thread("beside", Some("trees/fix")).await?;
    tern_server_paths::move_folder(&fixture.at("work"), &fixture.at("place"))?;
    std::fs::remove_dir_all(fixture.at("place/.git/worktrees"))?;
    // The history is the only thing left to know the repository by, and it is gone with the
    // folder, so the user says that this is the one.
    let left = fixture.change_to("place", true).await?;
    let paths: Vec<&str> = left
        .broken_worktrees
        .iter()
        .map(|w| w.path.as_str())
        .collect();
    assert_eq!(paths, [path]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_in_a_project_whose_folder_is_gone_says_what_to_change() -> TestResult {
    let mut fixture = Fixture::new().await?;
    fixture.thread("main", None).await?;
    tern_server_paths::move_folder(&fixture.at("work"), &fixture.at("place"))?;
    fixture.done(DISPATCH, replay::message("main", 0)).await?;
    let ask = json!({ "projectId": "p-main", "threadId": "main", "timeoutMs": 10_000 });
    let tern_server_wire::Answer::Exit(Ok(waited)) = fixture.own.threads.wait(&ask).await else {
        return Err("the thread was not waited for".into());
    };
    let failure = &waited["run"]["failure"];
    assert_eq!(failure["code"], PROJECT_FOLDER_MISSING, "{waited}");
    let work = fixture.at("work").display().to_string();
    assert!(
        failure["message"]
            .as_str()
            .is_some_and(|text| text.contains(&work))
    );

    fixture.change_to("place", false).await?;
    fixture.work("main", 1, "place").await
}
