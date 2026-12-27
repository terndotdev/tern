//! The workflow tools: who sees them, a definition that an agent drafts and a person approves,
//! and a run that an agent starts, reads and acts on from its own thread, which tern tells how
//! the run goes.

use std::path::Path;
use std::sync::Arc;

use tern_server::own::turns::recovery::Trigger;
use tokio::sync::mpsc::UnboundedReceiver;

use super::delegated_wait::turn;
use super::interrupt::wait_run;
use super::*;
use crate::common::fake_provider::Turn;

const PROJECT: &str = "p-main";
const COORDINATOR: &str = "coordinator";
const TOOLS: [&str; 8] = [
    "list_workflows",
    "workflow_guide",
    "read_workflow_definition",
    "save_workflow_draft",
    "start_workflow",
    "list_workflow_runs",
    "read_workflow_run",
    "control_workflow_run",
];

/// A definition that has an agent write a note with `access`, and a person keep it or not.
fn note(name: &str, access: &str) -> Value {
    json!({
        "format": 1, "name": name, "title": "Note",
        "inputs": [
            { "name": "project", "type": "project" },
            { "name": "topic", "type": "text", "maxLength": 40 },
        ],
        "roles": [{ "name": "writer", "agent": fake_provider::selection() }],
        "start": "write",
        "steps": [
            { "id": "write", "next": "decide", "agent": {
                "role": "writer", "access": access, "prompt": "Write a note.",
                "quotes": [{ "tag": "topic", "from": { "input": "topic" } }],
            } },
            { "id": "decide", "ask": { "title": "Keep it?", "references": ["write"], "choices": [
                { "value": "keep", "next": { "end": "completed", "result": { "step": "write" } } },
                { "value": "drop", "next": { "end": "stopped" } },
            ] } },
        ],
    })
}

/// A server whose workflows are on, with a person's connection to it, and whose turns the test
/// ends one by one.
struct Server {
    own: Arc<Own>,
    address: String,
    socket: Socket,
    turns: UnboundedReceiver<Turn>,
}

impl Server {
    async fn open(base: &Path) -> TestResult<Self> {
        let userdata = base.join("userdata");
        std::fs::create_dir_all(&userdata)?;
        let settings = json!({ "workflowsEnabled": true });
        std::fs::write(userdata.join("settings.json"), settings.to_string())?;
        let (own, address) = start_own_with(base, scratch_tools(base)).await?;
        Ok(Self {
            turns: fake_provider::controlled(&own),
            socket: open(&address).await?,
            own,
            address,
        })
    }

    /// One with a project, and the thread [`COORDINATOR`], whose agent may edit files.
    async fn start(base: &Path) -> TestResult<Self> {
        let mut server = Self::open(base).await?;
        server.own.run_scheduled_tasks();
        project(&mut server.socket, base, PROJECT, "Workflows").await?;
        server.thread(COORDINATOR, "auto-accept-edits").await?;
        Ok(server)
    }

    /// The server that starts again in `base` on what this one had written when it was killed.
    async fn killed(&self, base: &Path) -> TestResult<Self> {
        let userdata = base.join("userdata");
        std::fs::create_dir_all(&userdata)?;
        let from = self.own.db.path();
        let id = from.with_file_name("environment-id");
        std::fs::copy(id, userdata.join("environment-id"))?;
        let copy = userdata.join(from.file_name().ok_or("no database file")?);
        let copy = copy.to_str().ok_or("the copy's path is not UTF-8")?;
        rusqlite::Connection::open_with_flags(from, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?
            .execute("VACUUM INTO ?1", [copy])?;
        let server = Self::open(base).await?;
        server.own.recover(Trigger::Startup).await;
        server.own.run_scheduled_tasks();
        Ok(server)
    }

    async fn thread(&mut self, id: &str, runtime_mode: &str) -> TestResult {
        let mut thread = thread(id, PROJECT, id);
        thread["runtimeMode"] = json!(runtime_mode);
        dispatch(&mut self.socket, thread).await
    }

    /// The agent of the thread, whether it has a turn under way or not.
    async fn agent(&self, thread: &str) -> TestResult<McpClient> {
        let mcp = &self.own.turns.mcp;
        let (token, _) = mcp.issue(thread, fake_provider::INSTANCE, false, false, false);
        let mut agent = McpClient::new(port(&self.address)?, &token);
        agent.open().await?;
        Ok(agent)
    }

    /// The agent of the thread in its first turn, which goes on until the test ends it.
    async fn working(&mut self, thread: &str) -> TestResult<(McpClient, Turn)> {
        dispatch(&mut self.socket, replay::message(thread, 1)).await?;
        let turn = turn(&mut self.turns, thread).await?;
        wait_run(&self.own, thread, 1, "running").await?;
        Ok((self.agent(thread).await?, turn))
    }

    /// What a person gets who calls the workflow `method`.
    async fn person(&mut self, method: &str, input: Value) -> TestResult<Value> {
        let method = format!("workflows.{method}");
        let exit = call(&mut self.socket, 3, &method, &input).await?;
        assert_eq!(exit["_tag"], "Success", "{method}: {exit}");
        Ok(exit["value"].clone())
    }

    /// Has the agent draft the definition and a person approve it.
    async fn approved(&mut self, agent: &mut McpClient, definition: Value) -> TestResult {
        let draft = json!({ "definition": definition });
        let saved = agent.invoke("save_workflow_draft", draft, &[]).await?;
        let saved = success(&saved);
        assert_eq!(saved["status"], "draft");
        let approve = json!({ "name": saved["name"], "hash": saved["hash"] });
        self.person("approveDefinition", approve).await?;
        Ok(())
    }

    /// The run `ordinal` of the coordinator, which starts by itself: its turn, and what the
    /// conversation shows of what it is told.
    async fn told(&mut self, ordinal: i64) -> TestResult<(Turn, Value)> {
        let turn = turn(&mut self.turns, COORDINATOR).await?;
        let run = wait_run(&self.own, COORDINATOR, ordinal, "running").await?;
        let item: String = self.own.db.read(|transaction| {
            transaction.query_row(
                "SELECT payload_json FROM orchestration_v2_projection_turn_items \
                 WHERE run_id = ?1 AND type = 'notification'",
                [run["id"].as_str()],
                |row| row.get(0),
            )
        })?;
        Ok((turn, serde_json::from_str(&item)?))
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

async fn tools(client: &mut McpClient) -> TestResult<Vec<String>> {
    let list = json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/list" });
    let (_, listed) = client.post(&list, &[]).await?;
    let listed = listed["result"]["tools"].as_array().ok_or("no tools")?;
    let names = listed.iter().filter_map(|tool| tool["name"].as_str());
    let own = names.filter(|name| TOOLS.contains(name));
    Ok(own.map(str::to_owned).collect())
}

/// The code and the message `tool` refuses `input` with.
async fn refuses(agent: &mut McpClient, tool: &str, input: Value) -> TestResult<(String, String)> {
    let refused = refusal(&agent.invoke(tool, input, &[]).await?)?;
    let says = |field: &str| text(&refused[field]).to_owned();
    Ok((says("code"), says("message")))
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_threads_agent_has_the_tools_and_only_while_workflows_are_on() -> TestResult {
    let base = tempfile::tempdir()?;
    let server = Server::start(base.path()).await?;
    let mut agent = server.agent(COORDINATOR).await?;
    assert_eq!(tools(&mut agent).await?, TOOLS);
    let proxy = [("tern-tool-exposure", "deferred-proxy")];
    let search = json!({ "query": "start a workflow" });
    let found = agent.invoke("tool_search", search.clone(), &proxy).await?;
    assert!(success(&found).to_string().contains("start_workflow"));

    let port = port(&server.address)?;
    let mut outside = client_with_scope(&server.own, port, "orchestration:operate")?;
    outside.open().await?;
    assert!(tools(&mut outside).await?.is_empty());
    let called = outside.invoke("list_workflows", json!({}), &[]).await?;
    assert!(called["result"]["structuredContent"].is_null(), "{called}");

    // An agent that knows them from before is told why they do nothing.
    server.own.workflows.set_enabled(false);
    assert!(tools(&mut agent).await?.is_empty());
    let found = agent.invoke("tool_search", search, &proxy).await?;
    assert!(!success(&found).to_string().contains("start_workflow"));
    let run = json!({ "runId": "r" });
    let start = json!({ "workflow": "second-opinion" });
    for (tool, input) in [("start_workflow", start), ("read_workflow_run", run)] {
        let (code, message) = refuses(&mut agent, tool, input).await?;
        assert_eq!(code, "workflows_off", "{tool}: {message}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_drafts_a_definition_that_starts_nothing_until_a_person_approves_it() -> TestResult
{
    let base = tempfile::tempdir()?;
    let mut server = Server::start(base.path()).await?;
    let (mut agent, _turn) = server.working(COORDINATOR).await?;
    let guide = agent.invoke("workflow_guide", json!({}), &[]).await?;
    let guide = success(&guide);
    assert!(text(&guide["guide"]).contains("forEach"));
    let mut whole = guide["examples"].as_array().ok_or("no examples")?.clone();
    assert_eq!(whole.len(), 3);
    whole.push(note("note", "approval-required"));
    let save = "save_workflow_draft";
    let only_check = |definition: Value| json!({ "definition": definition, "validateOnly": true });

    // Checked alone it is not kept, and what is wrong with one is said.
    let mut lists = Vec::new();
    for definition in whole {
        let checked = agent.invoke(save, only_check(definition), &[]).await?;
        assert_eq!(success(&checked)["valid"], true, "{checked}");
        let steps = success(&checked)["steps"].as_array().ok_or("no steps")?;
        lists.extend(steps.iter().map(|step| step["fanOut"]["most"].clone()));
    }
    // How many agents one that works through a list can start is said before anyone approves it.
    lists.retain(|most| !most.is_null());
    assert_eq!(lists, [6]);
    let list = agent.invoke("list_workflows", json!({}), &[]).await?;
    assert_eq!(success(&list)["definitions"], json!([]));
    let mut round = note("note", "approval-required");
    round["steps"][1]["ask"]["choices"][1]["next"] = json!("write");
    let mut unknown = note("note", "approval-required");
    unknown["steps"][0]["run"] = json!("rm -rf .");
    for (definition, says) in [(round, "write"), (unknown, "run")] {
        for input in [
            only_check(definition.clone()),
            json!({ "definition": definition }),
        ] {
            let (code, message) = refuses(&mut agent, save, input).await?;
            assert_eq!(code, "invalid_request", "{message}");
            assert!(message.contains(says), "{message}");
        }
    }
    let broken = agent
        .invoke(save, json!({ "definition": "{" }), &[])
        .await?;
    assert_eq!(broken["error"]["code"], -32602, "{broken}");

    let draft = json!({ "definition": note("note", "approval-required") });
    let saved = agent.invoke(save, draft, &[]).await?;
    let hash = success(&saved)["hash"].clone();
    assert_eq!(success(&saved)["status"], "draft");
    let start = json!({ "workflow": "custom/note", "input": { "topic": "Tea" } });
    let (code, _) = refuses(&mut agent, "start_workflow", start).await?;
    assert_eq!(code, "not_found");
    // Another change is made from what is there, not over it.
    let mut changed = note("note", "approval-required");
    changed["title"] = json!("A note");
    let (code, _) = refuses(&mut agent, save, json!({ "definition": changed })).await?;
    assert_eq!(code, "stale");
    let change = json!({ "definition": changed, "madeFrom": hash });
    let saved = agent.invoke(save, change, &[]).await?;
    let read = json!({ "name": "custom/note" });
    let read = agent.invoke("read_workflow_definition", read, &[]).await?;
    let read = success(&read);
    assert_eq!(read["draft"]["content"], changed);
    assert_eq!(
        read["draft"]["steps"][0]["access"]["runtimeMode"],
        "approval-required"
    );
    assert_eq!(read["definition"]["saved"]["threadId"], COORDINATOR);

    let approve = json!({ "name": "note", "hash": success(&saved)["hash"] });
    server.person("approveDefinition", approve).await?;
    let list = agent.invoke("list_workflows", json!({}), &[]).await?;
    let list = success(&list);
    assert_eq!(list["definitions"][0]["status"], "approved");
    let offered = list["workflows"].as_array().ok_or("no workflows")?;
    let names: Vec<_> = offered.iter().map(|offer| &offer["workflow"]).collect();
    assert!(names.contains(&&json!("second-opinion")), "{names:?}");
    let own = offered
        .iter()
        .find(|offer| offer["workflow"] == "custom/note");
    let inputs = &own.ok_or("the approved one is not offered")?["inputs"];
    assert_eq!(inputs[1]["maxLength"], 40, "{inputs}");
    assert_eq!(inputs[2]["defaultModel"], fake_provider::selection());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_tells_the_thread_that_started_it_how_it_goes_also_after_a_restart() -> TestResult {
    let base = tempfile::tempdir()?;
    let mut server = Server::start(base.path()).await?;
    let (mut agent, own_turn) = server.working(COORDINATOR).await?;
    let definition = note("note", "approval-required");
    server.approved(&mut agent, definition).await?;
    let start = json!({
        "workflow": "custom/note", "input": { "topic": "Tea" }, "title": "Tea",
        "clientRequestId": "one",
    });
    let started = agent.invoke("start_workflow", start.clone(), &[]).await?;
    let run = success(&started)["runId"].clone();
    assert_eq!(success(&started)["started"], true);
    let again = agent.invoke("start_workflow", start, &[]).await?;
    assert_eq!(success(&again)["runId"], run);
    assert_eq!(success(&again)["started"], false);
    let read = json!({ "runId": run });

    let write = tokio::time::timeout(Duration::from_secs(15), server.turns.recv()).await?;
    let write = write.ok_or("the step's agent did not start")?;
    let step = write.thread.clone();
    let seen = agent.invoke("read_workflow_run", read.clone(), &[]).await?;
    let seen = success(&seen);
    assert_eq!(seen["steps"][0]["thread"]["threadId"], step.as_str());
    assert_eq!(seen["mayFollow"], json!(["decide"]));
    write.answer("Tea is warm.").await?;

    // What it is told waits for the turn it is in, and comes by itself.
    wait_run(&server.own, COORDINATOR, 2, "queued").await?;
    own_turn.finish("completed").await?;
    let (told, notice) = server.told(2).await?;
    assert_eq!(notice["summary"], "Workflow run needs a decision: Tea");
    assert_eq!(notice["source"]["workflowRunId"], run);
    let says = text(&told.input["message"]["text"]);
    assert!(
        says.contains("Keep it?") && says.contains(text(&run)),
        "{says}"
    );
    let mut agent = server.agent(COORDINATOR).await?;
    let seen = agent.invoke("read_workflow_run", read.clone(), &[]).await?;
    let question = &success(&seen)["questions"][0];
    assert_eq!(question["title"], "Keep it?");
    assert_eq!(question["references"][0]["threadId"], step.as_str());
    let open = server.own.workflows.questions().await?;
    told.finish("completed").await?;
    wait_run(&server.own, COORDINATOR, 2, "completed").await?;

    // The server that starts again still knows whose run it is, and what that was told.
    let other = tempfile::tempdir()?;
    let mut server = server.killed(other.path()).await?;
    let mut agent = server.agent(COORDINATOR).await?;
    let runs = agent.invoke("list_workflow_runs", json!({}), &[]).await?;
    let runs = success(&runs)["runs"].clone();
    assert_eq!((&runs[0]["runId"], &runs[1]), (&run, &Value::Null));
    assert_eq!(runs[0]["coordinator"]["threadId"], COORDINATOR);
    let keep = json!({
        "runId": run, "name": "decide", "questionId": open[0].id, "choice": "keep",
    });
    server.person("answer", keep).await?;
    let (_told, notice) = server.told(3).await?;
    assert_eq!(notice["summary"], "Workflow run completed: Tea");
    assert_eq!(notice["outcome"], "completed");
    // The turn's session took a credential of its own.
    let mut agent = server.agent(COORDINATOR).await?;
    let seen = agent.invoke("read_workflow_run", read, &[]).await?;
    assert_eq!(success(&seen)["result"]["answer"], "Tea is warm.", "{seen}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_starts_and_acts_on_runs_only_within_its_thread() -> TestResult {
    let base = tempfile::tempdir()?;
    let mut server = Server::start(base.path()).await?;
    server.thread("reader", "approval-required").await?;
    server.thread("free", "full-access").await?;
    let topic = json!({ "topic": "Tea" });
    let start = |name: &str, input: &Value| json!({ "workflow": name, "input": input });
    let mut idle = server.agent(COORDINATOR).await?;
    let early = start("second-opinion", &topic);
    let (code, _) = refuses(&mut idle, "start_workflow", early).await?;
    assert_eq!(code, "parent_not_active");

    let (mut agent, _turn) = server.working(COORDINATOR).await?;
    for (name, access) in [("edits", "auto-accept-edits"), ("sends", "full-access")] {
        server.approved(&mut agent, note(name, access)).await?;
    }
    let mut above = topic.clone();
    above["writer"] = fake_provider::selection();
    above["writer"]["options"] = json!([{ "id": "_tern/session-mode", "value": "yolo" }]);
    let long = json!({ "topic": "T".repeat(41) });
    let other = json!({ "topic": "Tea", "colour": "green" });
    for (name, input, expected) in [
        ("custom/edits", &above, "invalid_request"),
        ("custom/edits", &long, "invalid_request"),
        ("custom/edits", &other, "invalid_request"),
        ("custom/edits", &json!({}), "invalid_request"),
        ("custom/none", &topic, "not_found"),
        ("custom/sends", &topic, "capability_denied"),
    ] {
        let start = start(name, input);
        let (code, message) = refuses(&mut agent, "start_workflow", start).await?;
        assert_eq!(code, expected, "{name} with {input}: {message}");
    }
    let (mut reader, _reads) = server.working("reader").await?;
    let edits = start("custom/edits", &topic);
    let (code, message) = refuses(&mut reader, "start_workflow", edits.clone()).await?;
    assert_eq!(code, "runtime_mode_escalation_denied", "{message}");
    // Sending something is for a person to start, whatever the thread may do.
    let (mut free, _works) = server.working("free").await?;
    let sends = start("custom/sends", &topic);
    let (code, message) = refuses(&mut free, "start_workflow", sends.clone()).await?;
    assert_eq!(code, "capability_denied", "{message}");
    assert!(message.contains("only a person"), "{message}");
    assert!(server.own.workflows.store().unfinished()?.is_empty());

    let started = agent.invoke("start_workflow", edits, &[]).await?;
    let run = success(&started)["runId"].clone();
    let act = |action: &str| json!({ "runId": run, "action": action });
    for action in ["pause", "resume", "cancel"] {
        let (code, _) = refuses(&mut free, "control_workflow_run", act(action)).await?;
        assert_eq!(code, "capability_denied", "{action}");
    }
    let all = json!({ "allThreads": true });
    for (input, seen) in [(json!({}), 0), (all, 1)] {
        let runs = free.invoke("list_workflow_runs", input, &[]).await?;
        let runs = success(&runs)["runs"].as_array().map(Vec::len);
        assert_eq!(runs, Some(seen));
    }

    // Unless the user lets agents do it too, and then only as far as the thread itself may go.
    let allowed = json!({ "patch": { "workflowAutonomy": { "agentsStart": true } } });
    let allowed = server.own.settings.update(&allowed).await;
    allowed.map_err(|error| error.to_string())?;
    let started = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let started = free.invoke("start_workflow", sends.clone(), &[]).await?;
            if started["result"]["isError"] == false {
                return TestResult::Ok(started);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let run = success(&started.await??)["runId"].clone();
    let (code, _) = refuses(&mut reader, "start_workflow", sends).await?;
    assert_eq!(code, "runtime_mode_escalation_denied");
    let cancel = json!({ "runId": run, "action": "cancel" });
    success(&free.invoke("control_workflow_run", cancel, &[]).await?);

    for (action, leaves) in [
        ("pause", &["paused"][..]),
        // As far as its step has come.
        ("resume", &["running", "waiting"]),
        ("cancel", &["cancelled"]),
    ] {
        let acted = agent.invoke("control_workflow_run", act(action), &[]);
        let acted = acted.await?;
        let status = text(&success(&acted)["run"]["status"]);
        assert!(leaves.contains(&status), "{action}: {acted}");
    }
    let (code, _) = refuses(&mut agent, "control_workflow_run", act("resume")).await?;
    assert_eq!(code, "run_ended");

    // The agent of a thread that another server's agent started changes nothing here.
    server.own.db.write(|transaction| {
        transaction.execute(
            "UPDATE orchestration_v2_projection_threads \
             SET payload_json = json_set(payload_json, '$.linkOrigin', json(?1)) \
             WHERE thread_id = 'free'",
            [json!({ "sessionId": "synthetic-link", "label": "Fixture" }).to_string()],
        )
    })?;
    let draft = json!({ "definition": note("other", "approval-required") });
    let edits = start("custom/edits", &topic);
    for (tool, input) in [("save_workflow_draft", draft), ("start_workflow", edits)] {
        let (code, message) = refuses(&mut free, tool, input).await?;
        assert_eq!(code, "capability_denied", "{tool}");
        assert!(message.contains("linked caller"), "{tool}: {message}");
    }
    Ok(())
}
