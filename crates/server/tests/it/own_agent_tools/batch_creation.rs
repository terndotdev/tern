use super::*;
use tern_server_agent_tools::{AgentTools, Caller, Exposure, Mode};
use tern_server_mcp::ThreadCaller;

const TOOL: &str = "create_threads";
pub(super) const PARENT: &str = "batch-parent";
pub(super) const PROJECT: &str = "batch-project";

pub(super) struct Fixture {
    base: tempfile::TempDir,
    pub(super) own: std::sync::Arc<Own>,
    pub(super) socket: Socket,
    pub(super) address: String,
    port: u16,
    caller: ThreadCaller,
    pub(super) providers: Value,
    exposure: Exposure,
}

impl Fixture {
    pub(super) async fn open() -> TestResult<Self> {
        Self::open_with_runtime("approval-required").await
    }

    /// A fixture whose calling thread runs in `runtime`, the ceiling of what it launches.
    pub(super) async fn open_with_runtime(runtime: &str) -> TestResult<Self> {
        let (fixture, ()) = Self::open_on(runtime, fake_provider::attach_paused).await?;
        Ok(fixture)
    }

    /// A fixture whose turns the test ends, one at a time, as they come.
    pub(super) async fn open_controlled() -> TestResult<(
        Self,
        tokio::sync::mpsc::UnboundedReceiver<fake_provider::Turn>,
    )> {
        Self::open_on("approval-required", fake_provider::controlled).await
    }

    async fn open_on<T>(runtime: &str, attach: impl FnOnce(&Own) -> T) -> TestResult<(Self, T)> {
        let base = tempfile::tempdir()?;
        let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
        let attached = attach(&own);
        let mut socket = open(&address).await?;
        project(&mut socket, base.path(), PROJECT, "Batch project").await?;
        let worktree = base.path().join("existing-checkout");
        std::fs::create_dir(&worktree)?;
        let mut create = thread(PARENT, PROJECT, "Batch parent");
        create["branch"] = json!("fixture-branch");
        create["worktreePath"] = json!(worktree);
        create["interactionMode"] = json!("plan");
        create["runtimeMode"] = json!(runtime);
        dispatch(&mut socket, create).await?;
        let (_, caller) = own
            .turns
            .mcp
            .issue(PARENT, fake_provider::INSTANCE, false, false, false);
        let providers = json!([{
            "instanceId": fake_provider::INSTANCE, "driver": "codex",
            "installed": true, "enabled": true, "status": "ready",
            "supportedRuntimeModes": ["approval-required", "full-access"],
            "models": [{"slug": "gpt-5.4"}, {"slug": "fixture-secondary"}],
        }]);
        let fixture = Self {
            base,
            own,
            socket,
            port: port(&address)?,
            address,
            caller,
            providers,
            exposure: Exposure::default(),
        };
        Ok((fixture, attached))
    }

    pub(super) async fn start(&mut self) -> TestResult {
        let changes = self.own.db.changes();
        dispatch(&mut self.socket, replay::message(PARENT, 1)).await?;
        wait_for_shell(&self.own, changes, PARENT, |shell| {
            shell["activityRunStatus"] == "running"
        })
        .await?;
        Ok(())
    }

    // Own mode's listener has no live provider catalog in this fixture. Give the MCP dispatcher
    // a synthetic catalog and use the same authenticated caller and native command path.
    pub(super) fn bind_caller(&mut self) -> TestResult {
        let prepared = self
            .own
            .turns
            .mcp
            .session(PARENT)
            .ok_or("missing fake session")?;
        let token = prepared
            .authorization_header
            .strip_prefix("Bearer ")
            .ok_or("missing fake bearer")?;
        self.caller = self
            .own
            .turns
            .mcp
            .resolve(token)
            .ok_or("unbound fake caller")?
            .0;
        Ok(())
    }

    /// Saves `defaults` as the calling thread's project's own new-thread defaults.
    pub(super) async fn project_defaults(&mut self, defaults: Value) -> TestResult {
        let reply = call(
            &mut self.socket,
            3,
            "projects.mutate",
            &json!({
                "type": "project.updateThreadDefaults", "commandId": "project-defaults",
                "projectId": PROJECT, "defaults": defaults,
            }),
        )
        .await?;
        assert_eq!(reply["_tag"], "Success", "{reply}");
        Ok(())
    }

    /// The project folder the calling thread's project works in.
    pub(super) fn project_root(&self) -> std::path::PathBuf {
        self.base.path().join(PROJECT)
    }

    pub(super) async fn invoke(&self, name: &str, arguments: Value) -> Value {
        let tools = AgentTools {
            projects: &self.own.projects,
            threads: &self.own.threads,
            shell: &self.own.shell,
            caller: Caller::Thread(self.caller.clone()),
            environment_id: "fixture-env",
            settings: &self.own.settings.current(),
            providers: &self.providers,
            source_control: &self.own.source_control,
            devices: &self.own.devices,
            mac_app: &self.own.mac_app,
            previews: &self.own.previews,
            paths: &self.own.server_paths(),
            attachments_dir: self.own.assets.attachments_dir(),
            browser_artifacts: self.base.path(),
            scheduled_tasks: &self.own.scheduled_tasks,
            workflows: &self.own.workflows,
            exposure: &self.exposure,
            exposure_mode: Some(Mode::Proxy),
        };
        match tools
            .call(&json!({ "name": name, "arguments": arguments }))
            .await
        {
            Ok(result) => json!({"result": result}),
            Err((code, message)) => json!({"error": {"code": code, "message": message}}),
        }
    }

    fn created(&self) -> TestResult<Vec<Value>> {
        let rows = self.own.db.read(|transaction| {
            transaction
                .prepare_cached(
                    "SELECT payload_json FROM orchestration_v2_projection_turn_items
                 WHERE thread_id = ?1 AND type = 'thread_created' ORDER BY ordinal",
                )?
                .query_map([PARENT], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        rows.iter()
            .map(|payload| Ok(serde_json::from_str(payload)?))
            .collect()
    }

    fn batch_thread_count(&self) -> rusqlite::Result<i64> {
        self.own.db.read(|transaction| {
            transaction.query_row(
                "SELECT COUNT(*) FROM orchestration_v2_projection_threads
                 WHERE project_id = ?1 AND thread_id <> ?2",
                [PROJECT, PARENT],
                |row| row.get(0),
            )
        })
    }

    fn first_messages(&self, thread: &Value) -> TestResult<Vec<Value>> {
        let thread = thread.as_str().ok_or("fixture thread id is not a string")?;
        let rows = self.own.db.read(|transaction| {
            transaction
                .prepare_cached(
                    "SELECT payload_json FROM orchestration_v2_projection_messages
                 WHERE thread_id = ?1 AND role = 'user' ORDER BY created_at",
                )?
                .query_map([thread], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        rows.iter()
            .map(|payload| Ok(serde_json::from_str(payload)?))
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn batch_entries_commit_with_first_messages_and_retry_in_order() -> TestResult {
    let mut fixture = Fixture::open().await?;
    fixture.start().await?;
    fixture.own.db.write(|db| db.execute_batch(
        "CREATE TRIGGER fail_batch_record BEFORE INSERT ON orchestration_v2_projection_turn_items
         WHEN NEW.type = 'thread_created' AND json_extract(NEW.payload_json, '$.title') = 'Fail this entry'
         BEGIN SELECT RAISE(ABORT, 'synthetic timeline write failure'); END;",
    )).unwrap();
    let input = json!({"clientRequestId": "  batch:α  ", "threads": [
        {"title": "  First\nignored", "prompt": "  First prompt  "},
        {"title": "Fail this entry", "prompt": "Second prompt",
         "target": {"providerInstanceId": "codex", "model": "fixture-secondary", "options": {}}},
        {},
    ]});
    let failed = fixture.invoke(TOOL, input.clone()).await;
    assert_eq!(refusal(&failed)?["code"], "orchestration_error");
    assert!(
        refusal(&failed)?["message"]
            .as_str()
            .unwrap()
            .starts_with("Unable to create thread 2:")
    );
    let prefix = fixture.created()?;
    assert_eq!(prefix.len(), 1);
    assert_eq!(fixture.batch_thread_count()?, 1);
    assert_eq!(prefix[0]["title"], "First");
    assert_eq!(
        fixture.first_messages(&prefix[0]["targetThreadId"])?[0]["text"],
        "First prompt"
    );

    fixture
        .own
        .db
        .write(|db| db.execute_batch("DROP TRIGGER fail_batch_record"))
        .unwrap();
    let proxy = json!({"name": TOOL, "arguments": input});
    let (left, right) = tokio::join!(
        fixture.invoke("tool_call", proxy.clone()),
        fixture.invoke("tool_call", proxy),
    );
    let left = success(&left)["threads"].as_array().unwrap();
    let right = success(&right)["threads"].as_array().unwrap();
    assert_eq!(left.len(), 3);
    assert_eq!(right.len(), 3);
    for (index, (reply, retry)) in left.iter().zip(right).enumerate() {
        let id = reply["threadId"].as_str().unwrap();
        assert_eq!(retry["threadId"], id);
        assert_eq!(retry["runId"], reply["runId"]);
        assert!(reply["link"].as_str().unwrap().contains("tern-thread://"));
        assert_eq!(reply["createdBy"], "agent");
        assert_eq!(reply["creationSource"], "mcp");
        assert_eq!(reply["providerInstanceId"], fake_provider::INSTANCE);
        let shell = fixture.own.shell.thread_shell(id).unwrap();
        assert_eq!(shell["projectId"], PROJECT);
        assert_eq!(shell["branch"], "fixture-branch");
        assert_eq!(
            shell["worktreePath"],
            fixture
                .base
                .path()
                .join("existing-checkout")
                .to_str()
                .unwrap()
        );
        assert_eq!(shell["runtimeMode"], "approval-required");
        assert_eq!(shell["interactionMode"], "plan");
        assert!(shell["lineage"]["parentThreadId"].is_null());
        let messages = fixture.first_messages(&reply["threadId"])?;
        assert_eq!(messages.len(), usize::from(index < 2));
        if index < 2 {
            assert_eq!(messages[0]["senderThreadId"], PARENT);
            assert_eq!(messages[0]["createdBy"], "agent");
            assert_eq!(messages[0]["creationSource"], "mcp");
        }
    }
    assert_eq!(left[0]["threadId"], prefix[0]["targetThreadId"]);
    assert_eq!(left[0]["runId"], prefix[0]["targetRunId"]);
    assert_eq!(left[1]["model"], "fixture-secondary");
    assert_eq!(left[2]["title"], "Batch parent thread 3");
    assert_eq!(left[2]["status"], "idle");
    assert!(left[2]["runId"].is_null());
    let rows = fixture.created()?;
    assert_eq!(rows.len(), 3);
    assert_eq!(fixture.batch_thread_count()?, 3);
    for (entry, row) in left.iter().zip(&rows) {
        assert_eq!(row["targetThreadId"], entry["threadId"]);
        assert_eq!(row["targetRunId"], entry["runId"]);
    }

    let idle = &left[2]["threadId"];
    let start_idle = json!({"clientRequestId": "batch:α", "threads": [
        {"prompt": "This retry must preserve the original first message"},
        {},
        {"prompt": "Start the idle thread"},
    ]});
    dispatch(
        &mut fixture.socket,
        json!({
            "type": "thread.runtime-mode.set", "commandId": "raise-idle",
            "threadId": idle, "runtimeMode": "full-access",
        }),
    )
    .await?;
    let denied = fixture.invoke(TOOL, start_idle.clone()).await;
    assert_eq!(refusal(&denied)?["code"], "runtime_mode_escalation_denied");
    assert!(fixture.first_messages(idle)?.is_empty());
    dispatch(
        &mut fixture.socket,
        json!({
            "type": "thread.runtime-mode.set", "commandId": "lower-idle",
            "threadId": idle, "runtimeMode": "approval-required",
        }),
    )
    .await?;
    let started = fixture.invoke(TOOL, start_idle.clone()).await;
    assert_eq!(success(&started)["threads"][2]["threadId"], *idle);
    assert!(success(&started)["threads"][2]["runId"].is_string());
    assert_eq!(
        fixture.first_messages(idle)?[0]["text"],
        "Start the idle thread"
    );
    assert_eq!(fixture.created()?, rows);
    let retried = fixture.invoke(TOOL, start_idle).await;
    assert_eq!(
        success(&retried)["threads"][2]["runId"],
        success(&started)["threads"][2]["runId"]
    );
    assert_eq!(fixture.first_messages(idle)?.len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn batch_creation_requires_the_live_thread_caller_and_validates_limits() -> TestResult {
    let mut fixture = Fixture::open().await?;
    let mut outside = read_only_client(&fixture.own, fixture.port)?;
    outside.open().await?;
    let list = json!({"jsonrpc": "2.0", "id": 5, "method": "tools/list"});
    let (_, catalog) = outside.post(&list, &[]).await?;
    assert!(
        catalog["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["name"] != TOOL)
    );
    let call = json!({"threads": [{}]});
    assert_eq!(
        outside.invoke(TOOL, call.clone(), &[]).await?["error"]["code"],
        -32602
    );
    assert_eq!(
        refusal(&fixture.invoke(TOOL, call.clone()).await)?["code"],
        "parent_not_active"
    );
    fixture.start().await?;
    let (token, _) = fixture
        .own
        .turns
        .mcp
        .issue(PARENT, "different-provider", false, false, false);
    let mut stale = McpClient::new(fixture.port, &token);
    stale.open().await?;
    assert_eq!(
        refusal(&stale.invoke(TOOL, call, &[]).await?)?["code"],
        "parent_not_active"
    );
    for (entry, code) in [
        (
            json!({"runtimeMode": "full-access"}),
            "runtime_mode_escalation_denied",
        ),
        (
            json!({"interactionMode": "default"}),
            "interaction_mode_escalation_denied",
        ),
        (
            json!({"target": {"options": {" _tern/session-mode ": "unrestricted"}}}),
            "runtime_mode_escalation_denied",
        ),
        (
            json!({"target": {"projectId": "another-project"}}),
            "invalid_request",
        ),
        (
            json!({"target": {"environmentId": "another-environment"}}),
            "invalid_request",
        ),
        (
            json!({"target": {"model": "missing-model"}}),
            "model_unavailable",
        ),
    ] {
        let response = fixture.invoke(TOOL, json!({"threads": [entry]})).await;
        assert_eq!(refusal(&response)?["code"], code);
    }
    for input in [
        json!({}),
        json!({"threads": null}),
        json!({"threads": {}}),
        json!({"threads": [{}, false]}),
        json!({"threads": []}),
        json!({"threads": vec![json!({}); 21]}),
        json!({"threads": [{}, {"title": "　"}]}),
        json!({"threads": [{"title": "😀".repeat(257)}]}),
        json!({"threads": [{"prompt": "😀".repeat(60_001)}]}),
        json!({"threads": [{}], "clientRequestId": "😀".repeat(129)}),
    ] {
        assert_eq!(fixture.invoke(TOOL, input).await["error"]["code"], -32602);
    }
    assert_eq!(fixture.batch_thread_count()?, 0);
    assert!(fixture.created()?.is_empty());

    let options = [("tern-tool-exposure", "deferred-proxy")];
    let (token, _) =
        fixture
            .own
            .turns
            .mcp
            .issue(PARENT, fake_provider::INSTANCE, false, false, false);
    let mut agent = McpClient::new(fixture.port, &token);
    agent.open().await?;
    let search = agent
        .invoke("tool_search", json!({"query": TOOL}), &options)
        .await?;
    assert_eq!(success(&search)["tools"][0]["name"], TOOL);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn delegation_needs_the_bound_session_even_for_the_same_provider() -> TestResult {
    let mut fixture = Fixture::open().await?;
    fixture.start().await?;
    let input = json!({"task":"Synthetic task","clientRequestId":"dispatch-owner"});
    let denied = fixture.invoke("delegate_task", input.clone()).await;
    assert_eq!(refusal(&denied)?["code"], "capability_denied");
    assert!(fixture.own.threads.open_delegated_tasks(PARENT)?.is_empty());
    fixture.bind_caller()?;
    let accepted = fixture.invoke("delegate_task", input).await;
    assert!(success(&accepted)["taskId"].is_string());
    Ok(())
}
