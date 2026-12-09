//! Antigravity's flavor on the adapter: which instances it runs, the agy it starts, what its
//! sessions send, a sign-in link failing the start as "sign in first", a read tern served
//! completing its tool call, and a pending edit placed in the file it changes.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_provider::adapter::{Answer, Operation, ProviderAdapter, SessionRuntime};
use tern_server_provider::instructions::PULL_REQUEST_LINKING_INSTRUCTIONS;
use tern_server_provider::mcp_sessions::NoMcpSessions;
use tern_server_provider::{AdapterError, EventSink};
use tokio::sync::mpsc;

use super::tests::{Harness, Opening, host, turn};
use crate::adapter::errors::Failure;
use crate::adapter::flavor::Flavor;
use crate::adapter::{AcpAdapter, AcpHost, Drivers, SelfInvocation, resolve_instance};
use crate::antigravity::auth::{
    ANTIGRAVITY_AUTH_STDOUT_PREFIX, ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE,
};
use crate::antigravity::flavor::Antigravity;
use crate::antigravity::host::{AntigravityHost, NoAntigravityHost, PreparedSpawn};
use crate::antigravity::local::antigravity_instance;
use crate::rpc::AcpError;

const LINK: &str = "https://accounts.google.com/o/oauth2/v2/auth?state=abc&response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%3A49152%2F";

/// What stands in for the bridge: it runs nothing.
struct NoBridge;

impl ProviderAdapter for NoBridge {
    fn name(&self) -> &'static str {
        "bridge"
    }
    fn capabilities(&self, _: &str) -> Answer {
        Box::pin(async { Ok(json!("bridge")) })
    }
    fn plan_selection_transition(&self, _: &str, _: Value) -> Answer {
        Box::pin(async { Ok(Value::Null) })
    }
    fn try_handle_prompt_command(&self, _: Value) -> Answer {
        Box::pin(async { Ok(Value::Null) })
    }
    fn open_session(&self, _: &str, _: Value) -> Answer<Arc<dyn SessionRuntime>> {
        Box::pin(async { Err(AdapterError::Closed) })
    }
}

fn executable(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// An existing-mode instance whose PATH finds `bin/agy` in `dir`, with its profile in `dir`.
fn entry(dir: &Path, mode: &str) -> Value {
    json!({
        "driver": "antigravity",
        "config": { "setupMode": mode },
        "environment": [
            { "name": "PATH", "value": format!("{}:/usr/bin:/bin", dir.join("bin").display()) },
            { "name": "GEMINI_HOME", "value": dir.join("gemini").display().to_string() },
            { "name": "chrome_crashpad_pipe_name", "value": "pipe" },
        ],
    })
}

fn server_environment(dir: &Path) -> HashMap<String, String> {
    HashMap::from([
        ("HOME".to_owned(), dir.display().to_string()),
        ("ELECTRON_RUN_AS_NODE".to_owned(), "1".to_owned()),
        ("SERVER_ONLY".to_owned(), "kept".to_owned()),
    ])
}

/// A folder with an `agy` that does nothing; the FakeAgent speaks for it.
fn agy_folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("bin")).unwrap();
    executable(&dir.path().join("bin/agy"), "#!/bin/sh\nexit 0\n");
    dir
}

fn flavor(dir: &Path) -> Arc<dyn Flavor> {
    let instance = antigravity_instance(&entry(dir, "existing"), &server_environment(dir)).unwrap();
    Arc::new(Antigravity::new(
        "agy",
        instance,
        Arc::new(NoAntigravityHost),
        "/attachments".to_owned(),
        "1.2.3".to_owned(),
    ))
}

fn policy(dir: &Path) -> Value {
    json!({ "cwd": dir.display().to_string(), "runtimeMode": "full-access", "interactionMode": "default" })
}

fn open_input(dir: &Path) -> Value {
    json!({
        "providerSessionId": "ps1",
        "threadId": "t1",
        "modelSelection": { "instanceId": "agy", "model": "antigravity-default" },
        "runtimePolicy": policy(dir),
    })
}

/// An Antigravity session opened on the FakeAgent, whose session is `s1`: it introduces itself
/// as upstream does, signs in with the user's Google account, and appends T3's pull request
/// linking to an agent that takes it.
async fn opened(dir: &Path) -> Harness {
    let mut opening = Opening::start(open_input(dir), flavor(dir), host());
    let request = opening.agent.expect("initialize").await;
    assert_eq!(
        request["params"]["clientInfo"],
        json!({ "name": "t3-code", "title": "T3 Code", "version": "1.2.3" })
    );
    assert_eq!(
        request["params"]["clientCapabilities"]["fs"],
        json!({ "readTextFile": true, "writeTextFile": false })
    );
    opening
        .agent
        .answer(
            &request,
            json!({
                "protocolVersion": 1,
                "agentCapabilities": { "_meta": { "antigravity": { "systemPrompt": { "append": true } } } },
            }),
        )
        .await;
    let request = opening.agent.expect("authenticate").await;
    assert_eq!(request["params"]["methodId"], "oauth-personal");
    opening.agent.answer(&request, json!({})).await;
    let request = opening.agent.expect("session/new").await;
    assert_eq!(
        request["params"]["_meta"]["antigravity"]["systemPrompt"]["append"],
        PULL_REQUEST_LINKING_INSTRUCTIONS
    );
    opening
        .agent
        .answer(
            &request,
            json!({
                "sessionId": "s1",
                "modes": {
                    "currentModeId": "default",
                    "availableModes": [{ "id": "default", "name": "Default" }],
                },
            }),
        )
        .await;
    opening.opened().await
}

fn failure_data(error: AdapterError) -> Value {
    match error {
        AdapterError::Failed(failure) => failure.data.expect("data"),
        other => panic!("a failure, not {other:?}"),
    }
}

#[test]
fn each_driver_runs_with_its_own_flavor_and_a_registry_agent_stays_on_the_bridge() {
    let dir = agy_folder();
    let host = AcpHost {
        instance: Arc::new(|_| None),
        environment: server_environment(dir.path()),
        invocation: SelfInvocation::default(),
        mcp: Arc::new(NoMcpSessions),
        resolve_attachment_path: Arc::new(|_| None),
        attachments_dir: "/attachments".into(),
        server_version: "1.2.3".into(),
        antigravity: Arc::new(crate::antigravity::host::NoAntigravityHost),
    };
    let generic = json!({
        "driver": "acpRegistry",
        "config": { "source": "local", "commandPath": "/bin/sh" },
    });
    let driver = |entry: &Value, drivers: Drivers| {
        resolve_instance("agy", entry, &host, drivers).map(|(_, flavor)| flavor.driver())
    };
    let both = Drivers {
        acp_registry: true,
        antigravity: true,
    };
    assert_eq!(driver(&generic, both), Some("acpRegistry"));
    assert_eq!(
        driver(&entry(dir.path(), "existing"), both),
        Some("antigravity")
    );
    assert_eq!(
        driver(&entry(dir.path(), "managed"), both),
        Some("antigravity")
    );
    let registry_agent = json!({
        "driver": "acpRegistry",
        "config": { "source": "registry", "agentId": "gemini" },
    });
    assert_eq!(driver(&registry_agent, both), None);
    assert_eq!(
        driver(
            &generic,
            Drivers {
                antigravity: true,
                ..Drivers::default()
            }
        ),
        None
    );
    assert_eq!(
        driver(
            &entry(dir.path(), "existing"),
            Drivers {
                acp_registry: true,
                ..Drivers::default()
            }
        ),
        None
    );
}

/// What the provider registry heard, and the spawn it prepares.
#[derive(Default)]
struct FakeRegistry {
    calls: Mutex<Vec<Value>>,
    refuse: Option<String>,
}

impl FakeRegistry {
    fn record(&self, call: Value) {
        self.calls.lock().unwrap().push(call);
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }
}

impl AntigravityHost for FakeRegistry {
    fn prepare_spawn(
        &self,
        instance_id: &str,
        cwd: &str,
        thread_env: Option<HashMap<String, String>>,
    ) -> BoxFuture<'static, Result<PreparedSpawn, AcpError>> {
        self.record(json!({ "prepare": instance_id, "cwd": cwd, "threadEnv": thread_env }));
        Box::pin(async {
            Ok(PreparedSpawn {
                command: "/managed/agy".to_owned(),
                args: vec!["acp".to_owned(), "--app-data-dir".to_owned()],
                env: HashMap::from([("GEMINI_HOME".to_owned(), "/profile".to_owned())]),
                lease_id: "lease-1".to_owned(),
                profile_directory: "/profile".to_owned(),
                auth_method: "gemini-api-key".to_owned(),
                stop: None,
            })
        })
    }

    fn check_version(
        &self,
        lease_id: &str,
        version: Option<String>,
    ) -> BoxFuture<'static, Result<(), AcpError>> {
        self.record(json!({ "checkVersion": lease_id, "version": version }));
        let refused = self.refuse.clone();
        Box::pin(async move { refused.map_or(Ok(()), |detail| Err(AcpError::transport(detail))) })
    }

    fn release(&self, lease_id: &str) {
        self.record(json!({ "release": lease_id }));
    }

    fn session_started(&self, instance_id: &str, started: Value, cwd: &str, resumed: bool) {
        self.record(json!({
            "started": instance_id,
            "sessionId": started["sessionId"],
            "cwd": cwd,
            "resumed": resumed,
        }));
    }

    fn session_event(&self, instance_id: &str, event: Value, _cwd: &str) {
        self.record(json!({ "event": instance_id, "tag": event["_tag"] }));
    }

    fn auth_required(&self, instance_id: &str, lease_id: Option<&str>) {
        self.record(json!({ "authRequired": instance_id, "lease": lease_id }));
    }

    fn default_model(&self, _instance_id: &str) -> BoxFuture<'static, Option<String>> {
        Box::pin(async { None })
    }

    fn provider(&self, _instance_id: &str) -> Option<Value> {
        Some(json!({ "slashCommands": [{ "name": "goal" }], "models": [] }))
    }
}

fn managed(dir: &Path, registry: Arc<FakeRegistry>) -> Arc<dyn Flavor> {
    let instance = antigravity_instance(&entry(dir, "managed"), &server_environment(dir)).unwrap();
    Arc::new(Antigravity::new(
        "agy",
        instance,
        registry,
        "/attachments".to_owned(),
        "1.2.3".to_owned(),
    ))
}

fn initialize(version: &str) -> Value {
    json!({ "protocolVersion": 1, "agentInfo": { "name": "agy", "version": version }, "agentCapabilities": {} })
}

#[tokio::test]
async fn a_managed_instance_runs_what_the_registry_prepares_and_tells_it_how_the_session_goes() {
    let dir = agy_folder();
    let registry = Arc::new(FakeRegistry::default());
    let flavor = managed(dir.path(), registry.clone());
    assert_eq!(flavor.supports_native_goals(), Some(true));
    let mut opening = Opening::start(open_input(dir.path()), flavor, host());
    let request = opening.agent.expect("initialize").await;
    opening.agent.answer(&request, initialize("1.5.9")).await;
    let request = opening.agent.expect("authenticate").await;
    assert_eq!(request["params"]["methodId"], "gemini-api-key");
    opening.agent.answer(&request, json!({})).await;
    let request = opening.agent.expect("session/new").await;
    opening
        .agent
        .answer(
            &request,
            json!({
                "sessionId": "s1",
                "modes": {
                    "currentModeId": "default",
                    "availableModes": [{ "id": "default", "name": "Default" }],
                },
            }),
        )
        .await;
    let mut harness = opening.opened().await;
    harness
        .agent
        .update(
            "s1",
            json!({ "sessionUpdate": "available_commands_update", "availableCommands": [] }),
        )
        .await;
    let cwd = dir.path().display().to_string();
    let heard = |call: &Value| registry.calls().contains(call);
    let event = json!({ "event": "agy", "tag": "AvailableCommandsUpdated" });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !heard(&event) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the registry hears the commands");
    let calls = registry.calls();
    assert_eq!(
        calls[..3],
        [
            json!({ "prepare": "agy", "cwd": cwd, "threadEnv": null }),
            json!({ "checkVersion": "lease-1", "version": "1.5.9" }),
            json!({ "started": "agy", "sessionId": "s1", "cwd": cwd, "resumed": false }),
        ]
    );
    // The lease ends with the runtime.
    harness.runtime.session.close().await;
    drop(harness);
    let release = json!({ "release": "lease-1" });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !heard(&release) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the lease ends");
}

#[tokio::test]
async fn a_version_the_registry_refuses_fails_the_start_and_a_needed_sign_in_tells_it() {
    let dir = agy_folder();
    let registry = Arc::new(FakeRegistry {
        refuse: Some("Antigravity 1.2.0 only serves allowlisted editors.".to_owned()),
        ..FakeRegistry::default()
    });
    let mut opening = Opening::start(
        open_input(dir.path()),
        managed(dir.path(), registry.clone()),
        host(),
    );
    let request = opening.agent.expect("initialize").await;
    opening.agent.answer(&request, initialize("1.2.0")).await;
    let failure = opening.failure().await;
    assert!(matches!(
        failure,
        Failure::Acp(AcpError::Transport { detail: Some(detail), .. })
            if detail == "Antigravity 1.2.0 only serves allowlisted editors."
    ));

    let registry = Arc::new(FakeRegistry::default());
    let mut opening = Opening::start(
        open_input(dir.path()),
        managed(dir.path(), registry.clone()),
        host(),
    );
    let request = opening.agent.expect("initialize").await;
    opening.agent.answer(&request, initialize("1.5.9")).await;
    let request = opening.agent.expect("authenticate").await;
    opening
        .agent
        .fail(&request, -32000, "Authentication required")
        .await;
    opening.failure().await;
    assert!(
        registry
            .calls()
            .contains(&json!({ "authRequired": "agy", "lease": "lease-1" }))
    );
}

#[tokio::test]
async fn the_users_agy_starts_with_its_environment_and_a_sign_in_link_on_stderr_fails_the_open() {
    let dir = agy_folder();
    let record = dir.path().join("record");
    executable(
        &dir.path().join("bin/agy"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{record}.args'\nenv > '{record}.env'\n\
             printf '%s%s\\n' '{ANTIGRAVITY_AUTH_STDOUT_PREFIX}' '{LINK}' >&2\nexec sleep 30\n",
            record = record.display(),
        ),
    );
    let instances = HashMap::from([("agy".to_owned(), entry(dir.path(), "existing"))]);
    let host = AcpHost {
        instance: Arc::new(move |id| instances.get(id).cloned()),
        environment: server_environment(dir.path()),
        invocation: SelfInvocation::default(),
        mcp: Arc::new(NoMcpSessions),
        resolve_attachment_path: Arc::new(|_| None),
        attachments_dir: "/attachments".into(),
        server_version: "1.2.3".into(),
        antigravity: Arc::new(crate::antigravity::host::NoAntigravityHost),
    };
    let (sink, _events): (EventSink, _) = mpsc::channel(1024);
    let adapter = AcpAdapter::new(
        host,
        Arc::new(NoBridge),
        sink,
        Drivers {
            antigravity: true,
            ..Drivers::default()
        },
    );
    let opening = adapter.open_session("agy", open_input(dir.path()));
    let Err(error) = tokio::time::timeout(Duration::from_secs(20), opening)
        .await
        .expect("the open ends")
    else {
        panic!("the session opened");
    };
    let data = failure_data(error);
    assert_eq!(data["_tag"], "ProviderAdapterOpenSessionError");
    assert_eq!(data["driver"], "antigravity");
    assert_eq!(data["requiresSignIn"], true);
    assert_eq!(
        data["cause"]["detail"],
        ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE
    );

    let args = std::fs::read_to_string(format!("{}.args", record.display())).unwrap();
    assert_eq!(args, "acp\n");
    let env = std::fs::read_to_string(format!("{}.env", record.display())).unwrap();
    let env: HashMap<&str, &str> = env
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    assert_eq!(env.get("AGY_CLI_DISABLE_AUTO_UPDATE"), Some(&"true"));
    assert_eq!(env.get("SERVER_ONLY"), Some(&"kept"));
    assert_eq!(
        env.get("GEMINI_HOME").map(|home| home.to_string()),
        Some(dir.path().join("gemini").display().to_string())
    );
    assert!(!env.contains_key("ELECTRON_RUN_AS_NODE"));
    assert!(!env.contains_key("chrome_crashpad_pipe_name"));
}

#[tokio::test]
async fn an_antigravity_session_introduces_itself_and_reports_its_driver() {
    let dir = agy_folder();
    let harness = opened(dir.path()).await;
    let state = harness.runtime.session.lock();
    assert_eq!(state.provider_session["driver"], "antigravity");
    assert_eq!(
        state.provider_session["capabilities"]["subagents"]["supportsSubagents"],
        true
    );
}

#[tokio::test]
async fn a_sign_in_link_on_stdout_fails_the_open_as_sign_in_required() {
    let dir = agy_folder();
    let flavor = flavor(dir.path());
    let mut opening = Opening::start(open_input(dir.path()), flavor.clone(), host());
    opening.agent.expect("initialize").await;
    opening
        .agent
        .send_line(&format!("{ANTIGRAVITY_AUTH_STDOUT_PREFIX}{LINK}"))
        .await;
    let failure = opening.failure().await;
    assert!(matches!(
        &failure,
        Failure::Acp(AcpError::Transport { detail: Some(detail), .. })
            if detail == ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE
    ));
    assert!(flavor.requires_sign_in(&failure));
}

#[tokio::test]
async fn a_read_tern_served_completes_its_tool_call() {
    let dir = agy_folder();
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "hello").unwrap();
    let mut harness = opened(dir.path()).await;
    let mut input = turn("read the notes", "full-access");
    input["modelSelection"] = open_input(dir.path())["modelSelection"].clone();
    input["runtimePolicy"] = policy(dir.path());
    harness
        .runtime
        .run(Operation::StartTurn, input)
        .await
        .expect("the turn starts");
    harness.agent.expect("session/prompt").await;
    let path = file.display().to_string();
    harness
        .agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call_read",
                "title": "Running client_view_file",
                "kind": "read",
                "status": "in_progress",
                "locations": [{ "path": path }],
            }),
        )
        .await;
    harness
        .agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "fs/read_text_file",
            "params": { "sessionId": "s1", "path": path },
        }))
        .await;
    let answer = harness.agent.next().await;
    assert_eq!(answer["id"], 7);
    assert_eq!(answer["result"]["content"], "hello");
    let completed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let item = harness.next("turn_item.updated").await;
            if item["turnItem"]["nativeItemRef"]["nativeId"] == "call_read"
                && item["turnItem"]["status"] == "completed"
            {
                return item;
            }
        }
    })
    .await
    .expect("the read completes");
    assert_eq!(completed["driver"], "antigravity");
}

#[tokio::test]
async fn a_pending_edit_is_placed_at_its_line_in_the_file_it_changes() {
    let dir = agy_folder();
    let file = dir.path().join("app.ts");
    let lines: Vec<String> = (1..=12)
        .map(|line| {
            if line == 10 {
                "const target = 10;".to_owned()
            } else {
                format!("line {line}")
            }
        })
        .collect();
    std::fs::write(&file, lines.join("\n")).unwrap();
    let mut harness = opened(dir.path()).await;
    let mut input = turn("raise the target", "full-access");
    input["modelSelection"] = open_input(dir.path())["modelSelection"].clone();
    input["runtimePolicy"] = policy(dir.path());
    harness
        .runtime
        .run(Operation::StartTurn, input)
        .await
        .expect("the turn starts");
    harness.agent.expect("session/prompt").await;
    let path = file.display().to_string();
    harness
        .agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "edit-1",
                "title": "Run edit_file?",
                "kind": "edit",
                "status": "pending",
                "content": [{
                    "type": "diff",
                    "path": path,
                    "oldText": "const target = 10;",
                    "newText": "const target = 100;",
                }],
                "locations": [{ "path": path }],
                "rawInput": {
                    "TargetContent": "const target = 10;",
                    "ReplacementContent": "const target = 100;",
                    "TargetFile": path,
                },
            }),
        )
        .await;
    let edit = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let item = harness.next("turn_item.updated").await;
            if item["turnItem"]["nativeItemRef"]["nativeId"] == "edit-1" {
                return item;
            }
        }
    })
    .await
    .expect("the edit shows");
    // The file still holds the old text, so the hunk sits at its line, not at line 1.
    assert!(edit.to_string().contains("@@ -10,1 +10,1 @@"), "{edit}");
}

/// The bridge's adapter, counting the sessions it was asked to open.
#[derive(Default)]
struct CountingBridge {
    opened: std::sync::atomic::AtomicUsize,
}

impl ProviderAdapter for CountingBridge {
    fn name(&self) -> &'static str {
        "bridge"
    }
    fn capabilities(&self, _: &str) -> Answer {
        Box::pin(async { Ok(json!("bridge")) })
    }
    fn plan_selection_transition(&self, _: &str, _: Value) -> Answer {
        Box::pin(async { Ok(Value::Null) })
    }
    fn try_handle_prompt_command(&self, _: Value) -> Answer {
        Box::pin(async { Ok(Value::Null) })
    }
    fn open_session(&self, _: &str, _: Value) -> Answer<Arc<dyn SessionRuntime>> {
        self.opened
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async { Err(AdapterError::Closed) })
    }
}

#[tokio::test]
async fn an_agent_that_speaks_acp_v2_opens_on_the_bridge_from_then_on() {
    let dir = tempfile::tempdir().unwrap();
    let starts = dir.path().join("starts");
    let agent = dir.path().join("v2-agent");
    // Answers `initialize` as a v2 agent does, with `info`.
    executable(
        &agent,
        &format!(
            "#!/bin/sh\necho started >> '{starts}'\nread line\n\
             id=$(printf '%s' \"$line\" | sed 's/.*\"id\":\\([0-9]*\\).*/\\1/')\n\
             printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{{\"protocolVersion\":2,\"info\":{{\"name\":\"v2\"}},\"capabilities\":{{}}}}}}\\n' \"$id\"\n\
             exec sleep 30\n",
            starts = starts.display(),
        ),
    );
    let entry = json!({
        "driver": "acpRegistry",
        "config": { "source": "local", "commandPath": agent, "commandArgs": [] },
    });
    let host = AcpHost {
        instance: Arc::new(move |_| Some(entry.clone())),
        environment: HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
        invocation: SelfInvocation::default(),
        mcp: Arc::new(NoMcpSessions),
        resolve_attachment_path: Arc::new(|_| None),
        attachments_dir: "/attachments".into(),
        server_version: "1.2.3".into(),
        antigravity: Arc::new(NoAntigravityHost),
    };
    let bridge = Arc::new(CountingBridge::default());
    let (sink, _events): (EventSink, _) = mpsc::channel(1024);
    let adapter = AcpAdapter::new(
        host,
        bridge.clone(),
        sink,
        Drivers {
            acp_registry: true,
            ..Drivers::default()
        },
    );
    let input = || {
        json!({
            "providerSessionId": "ps1",
            "threadId": "t1",
            "modelSelection": { "instanceId": "v2", "model": "default" },
            "runtimePolicy": policy(dir.path()),
        })
    };
    let opened = |adapter: &Arc<AcpAdapter>| {
        let opening = adapter.open_session("v2", input());
        async move {
            tokio::time::timeout(Duration::from_secs(20), opening)
                .await
                .expect("the open ends")
        }
    };
    assert!(matches!(opened(&adapter).await, Err(AdapterError::Closed)));
    assert!(matches!(opened(&adapter).await, Err(AdapterError::Closed)));
    let opens = bridge.opened.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(opens, 2);
    // The agent started once: the second open went to the bridge.
    assert_eq!(std::fs::read_to_string(&starts).unwrap(), "started\n");
    assert_eq!(adapter.capabilities("v2").await.unwrap(), json!("bridge"));
}
