//! A step whose agent ends its turn to wait for work it left running in the background. The turns
//! run on the Claude adapter, with a scripted SDK in place of Claude Code, whose own turns report
//! the end of the work as the real one's do.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tern_server_claude::adapter::{ClaudeAdapter, ClaudeHost};
use tern_server_claude::homes::Homes;
use tern_server_claude::model::ModelCatalog;
use tern_server_claude::pipe::fake::{FakeQuery, FakeSdk, Sent};
use tern_server_claude::pipe::{ClaudeSdk, QueryEnd};
use tern_server_provider::Registry;
use tern_server_provider::mcp_sessions::{McpSessions, NoMcpSessions};
use tokio::sync::mpsc;

use super::*;

const CLAUDE: &str = "claudeAgent";
const WAITING: &str = "I'll report once the checks are done.";
const NO_RESULT: &str = "the agent did not return what the step asks for: its last message has no \
                         ```json block";

struct Host {
    home: PathBuf,
    sdk: FakeSdk,
}

impl ClaudeHost for Host {
    fn instance(&self, _: &str) -> Option<Value> {
        Some(json!({ "driver": CLAUDE, "enabled": true }))
    }

    fn environment(&self) -> HashMap<String, String> {
        let home = self.home.display().to_string();
        HashMap::from(["HOME", "USERPROFILE"].map(|name| (name.to_owned(), home.clone())))
    }

    fn sdk(&self) -> Arc<dyn ClaudeSdk> {
        Arc::new(self.sdk.clone())
    }

    fn homes(&self) -> Arc<Homes> {
        Arc::default()
    }

    fn mcp(&self) -> Arc<dyn McpSessions> {
        Arc::new(NoMcpSessions)
    }

    fn model_catalog(&self, _: &str) -> ModelCatalog {
        ModelCatalog::default()
    }

    fn attachments_dir(&self) -> PathBuf {
        self.home.join("attachments")
    }

    fn resolve_attachment_path(&self, _: &Value) -> Option<String> {
        None
    }

    fn skills(&self, _: &str, _: Option<&str>) -> Vec<Value> {
        Vec::new()
    }

    fn idle_compaction(&self, _: &str) -> String {
        "off".to_owned()
    }

    fn retry_budget(&self) -> Duration {
        Duration::from_secs(10 * 60)
    }
}

/// A server whose turns the test plays as Claude Code.
struct Played {
    server: Server,
    sdk: FakeSdk,
    /// Frames sent, which gives each an id of its own.
    frames: AtomicUsize,
}

impl Played {
    fn open(root: &Path, base: &Path) -> TestResult<Self> {
        let sdk = FakeSdk::new();
        let host = Host {
            home: root.join("home"),
            sdk: sdk.clone(),
        };
        let server = Server::open_on(root, base, |own| {
            // Sessions get a credential for tern's tools once the server says where it listens.
            own.turns.mcp.listening(([127, 0, 0, 1], 9).into(), None);
            let (events, received) = mpsc::channel(256);
            let claude = ClaudeAdapter::new(Arc::new(host), events);
            own.turns
                .attach(Arc::new(Registry::new().route(CLAUDE, claude)), received);
            mpsc::unbounded_channel().1
        })?;
        Ok(Self {
            server,
            sdk,
            frames: AtomicUsize::new(0),
        })
    }

    async fn start(root: &Path, mut settings: Value) -> TestResult<Self> {
        settings["providerInstances"][CLAUDE] = json!({ "driver": CLAUDE, "enabled": true });
        let base = folders(root, settings)?;
        let Self {
            server,
            sdk,
            frames,
        } = Self::open(root, &base)?;
        let server = server.with_project(root).await?;
        server.engine.set_enabled(true);
        Ok(Self {
            server,
            sdk,
            frames,
        })
    }

    /// The server that starts again on what this one had written when it was killed.
    async fn restarted(&self, root: &Path) -> TestResult<Self> {
        let base = self.server.killed(root)?;
        let Self {
            server,
            sdk,
            frames,
        } = Self::open(root, &base)?;
        Ok(Self {
            server: server.recovered().await,
            sdk,
            frames,
        })
    }

    /// A run of the workflow whose first step returns data.
    async fn counts(&self) -> TestResult<String> {
        let input = json!({ "project": "p", "counter": claude() });
        self.server.run_of(returns::WORKFLOW, input).await
    }

    /// The step's thread, once its turns are `statuses`.
    async fn thread(&self, run: &str, step: &str, statuses: &[&str]) -> TestResult<String> {
        let thread = linked(&self.server.step(run, step)?)?.thread_id;
        self.server.runs_are(&thread, statuses).await?;
        Ok(thread)
    }

    /// The `nth` Claude Code started, and the last prompt of the `count` it was sent.
    async fn prompted(&self, nth: usize, count: usize) -> TestResult<(FakeQuery, String)> {
        let prompt = tokio::time::timeout(PATIENCE, async {
            self.sdk.wait_started(nth + 1).await?;
            let query = self.sdk.query(nth)?;
            let mut seen = count;
            loop {
                let sent = query.wait_sent(seen).await?;
                seen = sent.len() + 1;
                let prompts = sent.iter().filter_map(|sent| match sent {
                    Sent::Input(message) => Some(message),
                    _ => None,
                });
                if let Some(message) = prompts.skip(count - 1).last() {
                    let content = &message["message"]["content"];
                    let text = content.as_str().or_else(|| content[0]["text"].as_str());
                    return TestResult::Ok((query, text.unwrap_or_default().to_owned()));
                }
            }
        });
        prompt
            .await
            .map_err(|_| format!("prompt {count} of Claude {nth} was not sent"))?
    }

    fn frame(&self) -> usize {
        self.frames.fetch_add(1, Ordering::Relaxed)
    }

    /// Claude runs `command` in the background, as the task `id`.
    fn runs(&self, query: &FakeQuery, id: &str, command: &str) -> TestResult {
        let (frame, call) = (self.frame(), format!("call-{id}"));
        query.emit(json!({
            "type": "assistant", "uuid": format!("u-{frame}"), "parent_tool_use_id": null,
            "message": { "id": format!("m-{frame}"), "model": "claude-opus-5-5", "content": [
                { "type": "tool_use", "id": call, "name": "Bash",
                  "input": { "command": command, "run_in_background": true } },
            ] },
        }))?;
        query.emit(json!({
            "type": "system", "subtype": "task_started", "task_id": id, "tool_use_id": call,
            "task_type": "local_bash", "is_backgrounded": true, "description": command,
        }))?;
        Ok(())
    }

    /// Claude ends its turn with `text`.
    fn says(&self, query: &FakeQuery, text: &str) -> TestResult {
        let frame = self.frame();
        query.emit(json!({
            "type": "assistant", "uuid": format!("u-{frame}"), "parent_tool_use_id": null,
            "message": { "id": format!("m-{frame}"), "model": "claude-opus-5-5",
              "content": [{ "type": "text", "text": text }] },
        }))?;
        query.emit(json!({
            "type": "result", "subtype": "success", "is_error": false, "result": text,
            "uuid": format!("r-{frame}"), "num_turns": 1,
            "usage": { "input_tokens": 1, "output_tokens": 1 },
        }))?;
        Ok(())
    }

    /// The task `id` ends while Claude is idle, and Claude starts a turn by itself to report it.
    fn wakes(&self, query: &FakeQuery, id: &str) -> TestResult {
        query.emit(json!({
            "type": "system", "subtype": "task_notification", "task_id": id,
            "status": "completed", "summary": format!("{id} finished"),
        }))?;
        query.emit(json!({ "type": "system", "subtype": "init" }))?;
        Ok(())
    }

    /// The commands the thread still lists, each with whether the agent waits for it.
    fn listed(&self, thread: &str) -> TestResult<Vec<(String, bool)>> {
        let tasks: Option<String> = read_only(self.server.own.db.path())?
            .query_row(
                "SELECT json_extract(payload_json, '$.pendingBackgroundTasks') \
                 FROM orchestration_v2_projection_provider_threads WHERE thread_id = ?1",
                [thread],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let tasks: Vec<Value> = serde_json::from_str(tasks.as_deref().unwrap_or("[]"))?;
        Ok(tasks
            .iter()
            .map(|task| {
                let id = task["taskId"].as_str().unwrap_or_default();
                (id.to_owned(), task["awaited"] == true)
            })
            .collect())
    }

    /// The agent calls `tern_background_wait` for the task `id`, which its thread lists.
    async fn awaits(&self, thread: &str, id: &str) -> TestResult {
        self.lists(thread, id, false).await?;
        let mcp = &self.server.own.turns.mcp;
        let session = mcp.session(thread).ok_or("the agent has no credential")?;
        let token = session.authorization_header.replace("Bearer ", "");
        let (caller, _) = mcp.resolve(&token).ok_or("the credential is unknown")?;
        let threads = &self.server.own.threads;
        let matched = threads.await_background_tasks(&caller, &[id], true).await;
        assert_eq!(matched.map_err(|error| format!("{error:?}"))?, [id]);
        self.lists(thread, id, true).await
    }

    async fn lists(&self, thread: &str, id: &str, waited_for: bool) -> TestResult {
        let wanted = (id.to_owned(), waited_for);
        self.server
            .until(&format!("{id} being listed"), |_| {
                Ok(self.listed(thread)?.contains(&wanted).then_some(()))
            })
            .await
    }

    /// The agent of the run's first step starts its checks and ends its turn to wait for them; the
    /// Claude Code it runs on, and its thread.
    async fn waits(&self, run: &str, step: &str) -> TestResult<(FakeQuery, String)> {
        let (query, _) = self.prompted(0, 1).await?;
        let thread = linked(&self.server.step(run, step)?)?.thread_id;
        self.runs(&query, "checks", "scripts/verify")?;
        self.awaits(&thread, "checks").await?;
        self.says(&query, WAITING)?;
        self.thread(run, step, &["completed"]).await?;
        Ok((query, thread))
    }

    /// The run once it no longer works.
    async fn ended(&self, run: &str) -> TestResult<Run> {
        self.server
            .until(&format!("{run} ending"), |server| {
                let found = server.engine.store().run(run)?.ok_or("no such run")?;
                let works = [RunStatus::Running, RunStatus::Waiting];
                Ok((!works.contains(&found.summary.status)).then_some(found))
            })
            .await
    }

    /// Waits until nothing is left of the thread's background work and Claude Code was closed.
    async fn cleared(&self, thread: &str, query: &FakeQuery) -> TestResult {
        self.server
            .until("the background work ending", |_| {
                Ok(self.listed(thread)?.is_empty().then_some(()))
            })
            .await?;
        let closed = |sent: &Sent| matches!(sent, Sent::Close { .. });
        assert!(query.sent()?.iter().any(closed), "Claude Code runs on");
        Ok(())
    }
}

fn claude() -> Value {
    model(CLAUDE, "claude-opus-5-5")
}

/// The answer of an agent that returns `found`.
fn counted(found: &[&str]) -> (String, Value) {
    let found: Vec<Value> = found.iter().map(|name| json!({ "name": name })).collect();
    let returned = json!({ "state": "part", "found": found });
    let said = format!("The checks pass.\n\n```json\n{returned}\n```");
    (said, returned)
}

/// tern tells an agent to wait for a long command so, and the end of its turn failed the step: "its
/// last message has no ```json block".
#[tokio::test(flavor = "multi_thread")]
async fn a_step_returns_what_its_agent_says_once_its_background_work_is_done() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.counts().await?;
    let (query, _) = played.waits(&run, "count").await?;
    played.wakes(&query, "checks")?;
    let (said, returned) = counted(&["one"]);
    played.says(&query, &said)?;
    let ended = played.ended(&run).await?;
    assert_eq!(ended.summary.status, RunStatus::Stopped, "{ended:?}");
    let output = played.server.output(&run, "count")?;
    assert_eq!(output["returns"], returned);
    let step = played.server.step(&run, "count")?;
    assert_eq!((step.attempts, step.said), (1, Some(said)));
    // The turn that reported the work was Claude's own: tern sent no other prompt.
    assert_eq!((query.sent()?.len(), played.sdk.started()?), (1, 1));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_goes_on_for_as_many_turns_as_its_agent_waits_in() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.counts().await?;
    let (query, thread) = played.waits(&run, "count").await?;
    played.wakes(&query, "checks")?;
    played.server.begun(&thread).await?;
    played.runs(&query, "again", "scripts/verify")?;
    played.awaits(&thread, "again").await?;
    // An answer the agent does not mean yet, since it still waits.
    played.says(&query, &counted(&["one"]).0)?;
    played
        .thread(&run, "count", &["completed", "completed"])
        .await?;
    assert_eq!(
        played.server.step(&run, "count")?.status,
        StepStatus::Running
    );
    played.wakes(&query, "again")?;
    let (said, returned) = counted(&["one", "two"]);
    played.says(&query, &said)?;
    let ended = played.ended(&run).await?;
    assert_eq!(ended.summary.status, RunStatus::Stopped, "{ended:?}");
    assert_eq!(played.server.output(&run, "count")?["returns"], returned);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_whose_agent_waited_and_returned_nothing_fails() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.counts().await?;
    let (query, _) = played.waits(&run, "count").await?;
    played.wakes(&query, "checks")?;
    played.says(&query, "The checks pass.")?;
    let detail = played.server.held(&run).await?;
    assert!(detail.contains(NO_RESULT), "{detail}");
    // It was the turn after the wait that lacked it.
    played
        .thread(&run, "count", &["completed", "completed"])
        .await?;
    Ok(())
}

/// The next step started on "I'll report once the checks are done".
#[tokio::test(flavor = "multi_thread")]
async fn the_step_after_one_that_waited_reads_its_last_answer() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let input = json!({ "review": claude(), "check": claude() });
    let run = played.server.run(input).await?;
    let (query, _) = played.waits(&run, "review").await?;
    assert_eq!(played.sdk.started()?, 1);
    played.wakes(&query, "checks")?;
    played.says(&query, "The change drops a lock.")?;
    let (check, asked) = played.prompted(1, 1).await?;
    assert_eq!(asked, "The change drops a lock.");
    played.says(&check, "It does.")?;
    played.server.run_is(&run, RunStatus::Completed).await?;
    Ok(())
}

/// A subagent leaves the thread's work before the turn that reports its end is recorded.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_waits_for_a_subagent_its_agent_left_running() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.counts().await?;
    let (query, _) = played.prompted(0, 1).await?;
    query.emit(json!({
        "type": "system", "subtype": "task_started", "task_id": "survey", "tool_use_id": "agent",
        "task_type": "local_agent", "is_backgrounded": true, "description": "Survey",
        "prompt": "Survey the files",
    }))?;
    played.says(&query, WAITING)?;
    played.thread(&run, "count", &["completed"]).await?;
    query.emit(json!({
        "type": "system", "subtype": "task_notification", "task_id": "survey",
        "tool_use_id": "agent", "status": "completed", "summary": "Two files",
    }))?;
    let (said, returned) = counted(&["one", "two"]);
    played.says(&query, &said)?;
    let ended = played.ended(&run).await?;
    assert_eq!(ended.summary.status, RunStatus::Stopped, "{ended:?}");
    assert_eq!(played.server.output(&run, "count")?["returns"], returned);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_left_running_keeps_no_step_open() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.counts().await?;
    let (query, _) = played.prompted(0, 1).await?;
    played.runs(&query, "dev", "npm run dev")?;
    let (said, returned) = counted(&["one"]);
    played.says(&query, &said)?;
    let ended = played.ended(&run).await?;
    assert_eq!(ended.summary.status, RunStatus::Stopped, "{ended:?}");
    assert_eq!(played.server.output(&run, "count")?["returns"], returned);
    // It was left running.
    let thread = played.thread(&run, "count", &["completed"]).await?;
    assert_eq!(played.listed(&thread)?, [("dev".to_owned(), false)]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_whose_time_is_up_as_it_waits_ends_with_its_background_work() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut played = Played::start(dir.path(), json!({})).await?;
    let input = json!({ "review": claude(), "minutes": 10 });
    let run = played.server.run(input).await?;
    let (query, thread) = played.waits(&run, "review").await?;
    played.server.time_is_up().await?;
    let detail = played.server.held(&run).await?;
    assert!(
        detail.contains("the agent did not finish in 10 minutes, so tern stopped it."),
        "{detail}"
    );
    played.cleared(&thread, &query).await?;

    // Asked again, the agent answers in the same thread.
    assert!(played.server.engine.resume(&run).await?);
    let (again, asked) = played.prompted(1, 1).await?;
    assert!(asked.ends_with("Review the change."), "{asked}");
    played.says(&again, "Fine.")?;
    played.server.run_is(&run, RunStatus::Completed).await?;
    played
        .thread(&run, "review", &["completed", "completed"])
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_run_ends_the_background_work_its_step_waits_for() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.counts().await?;
    let (query, thread) = played.waits(&run, "count").await?;
    played.server.engine.cancel(&run).await?;
    // The cancel waits for the work it ends.
    played.cleared(&thread, &query).await?;
    played.server.run_is(&run, RunStatus::Cancelled).await?;
    played.thread(&run, "count", &["completed"]).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_stopped_in_its_thread_as_it_waits_fails() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.server.run(json!({ "review": claude() })).await?;
    let (query, thread) = played.waits(&run, "review").await?;
    let stop = json!({ "type": "thread.stop", "commandId": "stop", "threadId": thread });
    accepted(&played.server.client(stop).await);
    let detail = played.server.held(&run).await?;
    assert!(
        detail.contains("the agent was stopped before it finished."),
        "{detail}"
    );
    played.cleared(&thread, &query).await
}

/// The person's turn is not the step's to stop, nor its answer the step's while the agent waits.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_that_waits_leaves_a_persons_turn_alone() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.counts().await?;
    let (query, thread) = played.waits(&run, "count").await?;
    played.server.person_asks(&thread, "m-one").await;
    played.prompted(0, 2).await?;
    played.says(&query, "They still run.")?;
    played
        .thread(&run, "count", &["completed", "completed"])
        .await?;
    assert_eq!(
        played.server.step(&run, "count")?.status,
        StepStatus::Running
    );

    played.server.person_asks(&thread, "m-two").await;
    played.prompted(0, 3).await?;
    let engine = played.server.engine.clone();
    let cancelled = run.clone();
    let cancelling = tokio::spawn(async move { engine.cancel(&cancelled).await });
    played.server.run_is(&run, RunStatus::Cancelled).await?;
    let asked = ["completed", "completed", "running"];
    played.thread(&run, "count", &asked).await?;
    played.says(&query, "Not long now.")?;
    cancelling.await??;
    // The work ends once the person's turn has.
    played.cleared(&thread, &query).await?;
    played.thread(&run, "count", &["completed"; 3]).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_persons_turn_that_fails_leaves_the_step_waiting() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.counts().await?;
    let (query, thread) = played.waits(&run, "count").await?;
    played.server.person_asks(&thread, "m-one").await;
    played.prompted(0, 2).await?;
    query.emit(json!({
        "type": "result", "subtype": "error_during_execution", "is_error": true,
        "errors": ["Overloaded"], "uuid": "r-failed", "num_turns": 1,
        "usage": { "input_tokens": 1, "output_tokens": 1 },
    }))?;
    played
        .thread(&run, "count", &["completed", "failed"])
        .await?;
    assert_eq!(played.listed(&thread)?, [("checks".to_owned(), true)]);
    played.wakes(&query, "checks")?;
    let (said, returned) = counted(&["one"]);
    played.says(&query, &said)?;
    let ended = played.ended(&run).await?;
    assert_eq!(ended.summary.status, RunStatus::Stopped, "{ended:?}");
    assert_eq!(played.server.output(&run, "count")?["returns"], returned);
    Ok(())
}

/// Its words from before the wait passed for its answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_whose_work_is_gone_with_nothing_said_of_it_fails() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.server.run(json!({ "review": claude() })).await?;
    let (query, _) = played.waits(&run, "review").await?;
    // Claude Code exits, and its commands with it.
    query.end(QueryEnd::default())?;
    let detail = played.server.held(&run).await?;
    assert!(
        detail.contains("the agent did not go on after it"),
        "{detail}"
    );
    Ok(())
}

/// The end of the work is then in the person's turn, which had yet to say so.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_whose_time_is_up_in_a_persons_turn_has_no_answer() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut played = Played::start(dir.path(), json!({})).await?;
    let input = json!({ "review": claude(), "minutes": 10 });
    let run = played.server.run(input).await?;
    let (query, thread) = played.waits(&run, "review").await?;
    played.server.person_asks(&thread, "m-one").await;
    played.prompted(0, 2).await?;
    query.emit(json!({
        "type": "system", "subtype": "task_notification", "task_id": "checks",
        "status": "completed", "summary": "checks finished",
    }))?;
    played
        .server
        .until("the checks leaving the thread", |_| {
            Ok(played.listed(&thread)?.is_empty().then_some(()))
        })
        .await?;
    played.server.time_is_up().await?;
    let detail = played.server.held(&run).await?;
    assert!(detail.contains("did not finish in 10 minutes"), "{detail}");
    // The person still gets their answer.
    played.says(&query, "They pass.")?;
    played
        .thread(&run, "review", &["completed", "completed"])
        .await?;
    Ok(())
}

/// Claude tells the agent of a command's end in the turn it is in, and then starts none for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_ends_with_the_turn_that_read_the_end_of_its_work() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.counts().await?;
    let (query, thread) = played.waits(&run, "count").await?;
    played.server.person_asks(&thread, "m-one").await;
    played.prompted(0, 2).await?;
    query.emit(json!({
        "type": "system", "subtype": "task_notification", "task_id": "checks",
        "status": "completed", "summary": "checks finished",
    }))?;
    played
        .server
        .until("the checks leaving the thread", |_| {
            Ok(played.listed(&thread)?.is_empty().then_some(()))
        })
        .await?;
    let (said, returned) = counted(&["one"]);
    played.says(&query, &said)?;
    let ended = played.ended(&run).await?;
    assert_eq!(ended.summary.status, RunStatus::Stopped, "{ended:?}");
    assert_eq!(played.server.output(&run, "count")?["returns"], returned);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_that_cut_the_work_goes_on_with_the_step_that_waited() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.counts().await?;
    played.waits(&run, "count").await?;

    let played = played.restarted(dir.path()).await?;
    let (query, asked) = played.prompted(0, 1).await?;
    assert!(
        asked.contains("this background work was cancelled before it finished"),
        "{asked}"
    );
    let (said, returned) = counted(&["one"]);
    played.says(&query, &said)?;
    let ended = played.ended(&run).await?;
    assert_eq!(ended.summary.status, RunStatus::Stopped, "{ended:?}");
    assert_eq!(played.server.output(&run, "count")?["returns"], returned);
    assert_eq!(played.server.step(&run, "count")?.attempts, 1);
    Ok(())
}

/// The restart goes on from the person's turn, the last one of the thread.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_goes_on_with_a_step_whose_thread_a_person_wrote_in() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.counts().await?;
    let (query, thread) = played.waits(&run, "count").await?;
    played.server.person_asks(&thread, "m-one").await;
    played.prompted(0, 2).await?;
    played.says(&query, "They still run.")?;
    played
        .thread(&run, "count", &["completed", "completed"])
        .await?;

    let played = played.restarted(dir.path()).await?;
    let (query, _) = played.prompted(0, 1).await?;
    let (said, returned) = counted(&["one"]);
    played.says(&query, &said)?;
    let ended = played.ended(&run).await?;
    assert_eq!(ended.summary.status, RunStatus::Stopped, "{ended:?}");
    assert_eq!(played.server.output(&run, "count")?["returns"], returned);
    Ok(())
}

/// The person's turn has read the end of the work, which only what the step recorded still tells.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_in_a_persons_turn_keeps_that_the_step_waited() -> TestResult {
    let dir = tempfile::tempdir()?;
    let played = Played::start(dir.path(), json!({})).await?;
    let run = played.server.run(json!({ "review": claude() })).await?;
    let (query, thread) = played.waits(&run, "review").await?;
    played.server.person_asks(&thread, "m-one").await;
    played.prompted(0, 2).await?;
    query.emit(json!({
        "type": "system", "subtype": "task_notification", "task_id": "checks",
        "status": "completed", "summary": "checks finished",
    }))?;
    played
        .server
        .until("the checks leaving the thread", |_| {
            Ok(played.listed(&thread)?.is_empty().then_some(()))
        })
        .await?;
    played.server.begun(&thread).await?;

    let played = played.restarted(dir.path()).await?;
    let (query, _) = played.prompted(0, 1).await?;
    played.says(&query, "The change drops a lock.")?;
    played.server.run_is(&run, RunStatus::Completed).await?;
    let output = played.server.output(&run, "review")?;
    assert_eq!(output["answer"], "The change drops a lock.");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_that_cut_the_work_and_goes_on_with_nothing_waits_for_a_person() -> TestResult {
    let dir = tempfile::tempdir()?;
    let settings = json!({ "continueThreadsAfterServerUpdate": false });
    let played = Played::start(dir.path(), settings).await?;
    let run = played.server.run(json!({ "review": claude() })).await?;
    played.waits(&run, "review").await?;

    let played = played.restarted(dir.path()).await?;
    let detail = played.server.held(&run).await?;
    assert!(
        detail.contains("was interrupted: the server stopped while the agent worked"),
        "{detail}"
    );
    assert!(played.server.engine.resume(&run).await?);
    let (query, _) = played.prompted(0, 1).await?;
    played.says(&query, "Fine.")?;
    played.server.run_is(&run, RunStatus::Completed).await?;
    Ok(())
}
