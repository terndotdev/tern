//! Antigravity's flavor on the adapter: which instances it runs, the agy it starts, what its
//! sessions send, a sign-in link failing the start as "sign in first", a read tern served
//! completing its tool call, and a pending edit placed in the file it changes.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_acp_antigravity::auth::{
    ANTIGRAVITY_AUTH_STDOUT_PREFIX, ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE,
};
use tern_server_acp_antigravity::driver::AntigravityFlavorDriver;
use tern_server_acp_antigravity::host::{AntigravityHost, NoAntigravityHost, PreparedSpawn};
use tern_server_acp_core::errors::{self, Failure};
use tern_server_acp_core::flavor::{Flavor, FlavorDriver};
use tern_server_acp_core::rpc::AcpError;
use tern_server_provider::adapter::{Operation, ProviderAdapter, SessionRuntime};
use tern_server_provider::instance_environment::HostEnvironment;
use tern_server_provider::instructions::PULL_REQUEST_LINKING_INSTRUCTIONS;
use tern_server_provider::mcp_sessions::NoMcpSessions;
use tern_server_provider::{AdapterError, EventSink};
use tokio::sync::mpsc;

use super::tests::{Harness, Opening, SILENCE_NOTICE, host, turn};
use super::with_usage_limit;
use crate::{AcpAdapter, AcpHost, SelfInvocation, resolve_instance};

const LINK: &str = "https://accounts.google.com/o/oauth2/v2/auth?state=abc&response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%3A49152%2F";

/// An existing-mode instance whose PATH finds `bin/agy` in `dir`, with its profile in `dir`.
fn entry(dir: &Path, mode: &str) -> Value {
    let path = [dir.join("bin"), "/usr/bin".into(), "/bin".into()];
    let path = std::env::join_paths(path).unwrap().into_string().unwrap();
    json!({
        "driver": "antigravity",
        "config": { "setupMode": mode },
        "environment": [
            { "name": "PATH", "value": path },
            { "name": "GEMINI_HOME", "value": dir.join("gemini").display().to_string() },
            { "name": "chrome_crashpad_pipe_name", "value": "pipe" },
        ],
    })
}

fn fixed(environment: HashMap<String, String>) -> HostEnvironment {
    Arc::new(move || environment.clone())
}

fn server_environment(dir: &Path) -> HashMap<String, String> {
    HashMap::from([
        ("HOME".to_owned(), dir.display().to_string()),
        ("USERPROFILE".to_owned(), dir.display().to_string()),
        ("ELECTRON_RUN_AS_NODE".to_owned(), "1".to_owned()),
        ("SERVER_ONLY".to_owned(), "kept".to_owned()),
    ])
}

/// A folder with an `agy` that does nothing; the FakeAgent speaks for it.
fn agy_folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    tern_server_stand_ins::write(&bin, "agy", "#!/bin/sh\nexit 0\n").unwrap();
    dir
}

/// How long a prompt of these tests may show no progress.
const SILENCE_LIMIT: Duration = Duration::from_secs(15 * 60);

fn driver(host: Arc<dyn AntigravityHost>) -> AntigravityFlavorDriver {
    AntigravityFlavorDriver {
        host,
        attachments_dir: "/attachments".into(),
        server_version: "1.2.3".into(),
        custom_skills_root: None,
        custom_hooks_root: None,
        silence_limit: Arc::new(|| SILENCE_LIMIT),
    }
}

fn flavor(dir: &Path) -> Arc<dyn Flavor> {
    let (_, flavor) = driver(Arc::new(NoAntigravityHost))
        .instance("agy", &entry(dir, "existing"), &server_environment(dir))
        .unwrap();
    flavor
}

/// A session keeps its flavor, so each prompt asks again.
#[test]
fn a_prompt_may_be_silent_for_as_long_as_the_user_has_it_now() {
    let dir = agy_folder();
    let limit = Arc::new(Mutex::new(SILENCE_LIMIT));
    let asked = limit.clone();
    let driver = AntigravityFlavorDriver {
        silence_limit: Arc::new(move || *asked.lock().unwrap()),
        ..driver(Arc::new(NoAntigravityHost))
    };
    let (entry, environment) = (
        entry(dir.path(), "existing"),
        server_environment(dir.path()),
    );
    let (_, flavor) = driver.instance("agy", &entry, &environment).unwrap();
    assert_eq!(flavor.prompt_inactivity_timeout(), Some(SILENCE_LIMIT));
    *limit.lock().unwrap() = 2 * SILENCE_LIMIT;
    assert_eq!(flavor.prompt_inactivity_timeout(), Some(2 * SILENCE_LIMIT));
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
/// as tern, runs on the user's own sign-in without asking agy to sign in, and appends
/// tern's pull request linking to an agent that takes it.
async fn opened(dir: &Path) -> Harness {
    let mut opening = Opening::start(open_input(dir), flavor(dir), host());
    let request = opening.agent.expect("initialize").await.unwrap();
    assert_eq!(
        request["params"]["clientInfo"],
        json!({ "name": "tern", "title": "tern", "version": "1.2.3" })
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
        .await.unwrap();
    let request = opening.agent.next().await.unwrap();
    assert_eq!(request["method"], "session/new", "no authenticate first");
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
        .await
        .unwrap();
    opening.opened().await
}

fn failure_data(error: AdapterError) -> Value {
    match error {
        AdapterError::Failed(failure) => failure.data.expect("data"),
        other => panic!("a failure, not {other:?}"),
    }
}

#[test]
fn each_driver_runs_with_its_own_flavor_and_a_registry_agent_does_not_run() {
    let dir = agy_folder();
    let host = AcpHost {
        instance: Arc::new(|_| None),
        models: Arc::new(|_| Vec::new()),
        environment: fixed(server_environment(dir.path())),
        invocation: SelfInvocation::default(),
        mcp: Arc::new(NoMcpSessions),
        resolve_attachment_path: Arc::new(|_| None),
        silence_notice: Arc::new(|| SILENCE_NOTICE),
        drivers: vec![Arc::new(driver(Arc::new(NoAntigravityHost)))],
    };
    let generic = json!({
        "driver": "acpRegistry",
        "config": { "source": "local", "commandPath": std::env::current_exe().unwrap() },
    });
    let driver =
        |entry: &Value| resolve_instance("agy", entry, &host).map(|(_, flavor)| flavor.driver());
    assert_eq!(driver(&generic).ok(), Some("acpRegistry"));
    assert_eq!(
        driver(&entry(dir.path(), "existing")).ok(),
        Some("antigravity")
    );
    assert_eq!(
        driver(&entry(dir.path(), "managed")).ok(),
        Some("antigravity")
    );
    let registry_agent = json!({
        "driver": "acpRegistry",
        "config": { "source": "registry", "agentId": "gemini" },
    });
    let Err(AdapterError::Unavailable(refused)) = driver(&registry_agent) else {
        panic!("a registry agent does not run");
    };
    assert!(
        refused.starts_with("tern runs only local ACP agents."),
        "{refused}"
    );
    let Err(AdapterError::Unavailable(refused)) = driver(&json!({ "driver": "cursor" })) else {
        panic!("another driver's instance does not run");
    };
    assert!(refused.contains("as an ACP agent"), "{refused}");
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
    let (_, flavor) = driver(registry)
        .instance("agy", &entry(dir, "managed"), &server_environment(dir))
        .unwrap();
    flavor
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
    let request = opening.agent.expect("initialize").await.unwrap();
    opening
        .agent
        .answer(&request, initialize("1.5.9"))
        .await
        .unwrap();
    let request = opening.agent.expect("authenticate").await.unwrap();
    assert_eq!(request["params"]["methodId"], "gemini-api-key");
    opening.agent.answer(&request, json!({})).await.unwrap();
    let request = opening.agent.expect("session/new").await.unwrap();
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
        .await
        .unwrap();
    let mut harness = opening.opened().await;
    harness
        .agent
        .update(
            "s1",
            json!({ "sessionUpdate": "available_commands_update", "availableCommands": [] }),
        )
        .await
        .unwrap();
    let cwd = dir.path().display().to_string();
    let heard = |call: &Value| registry.calls().contains(call);
    let event = json!({ "event": "agy", "tag": "AvailableCommandsUpdated" });
    tokio::time::timeout(crate::PATIENCE, async {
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
    tokio::time::timeout(crate::PATIENCE, async {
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
    let request = opening.agent.expect("initialize").await.unwrap();
    opening
        .agent
        .answer(&request, initialize("1.2.0"))
        .await
        .unwrap();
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
    let request = opening.agent.expect("initialize").await.unwrap();
    opening
        .agent
        .answer(&request, initialize("1.5.9"))
        .await
        .unwrap();
    let request = opening.agent.expect("authenticate").await.unwrap();
    opening
        .agent
        .fail(&request, -32000, "Authentication required")
        .await
        .unwrap();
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
    tern_server_stand_ins::write(
        &dir.path().join("bin"),
        "agy",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{record}.args'\nenv > '{record}.env'\n\
             printf '%s%s\\n' '{ANTIGRAVITY_AUTH_STDOUT_PREFIX}' '{LINK}' >&2\nexec sleep 600\n",
            record = record.display(),
        ),
    )
    .unwrap();
    let instances = HashMap::from([("agy".to_owned(), entry(dir.path(), "existing"))]);
    let host = AcpHost {
        models: Arc::new(|_| Vec::new()),
        instance: Arc::new(move |id| instances.get(id).cloned()),
        environment: fixed(server_environment(dir.path())),
        invocation: SelfInvocation::default(),
        mcp: Arc::new(NoMcpSessions),
        resolve_attachment_path: Arc::new(|_| None),
        silence_notice: Arc::new(|| SILENCE_NOTICE),
        drivers: vec![Arc::new(driver(Arc::new(NoAntigravityHost)))],
    };
    let (sink, _events): (EventSink, _) = mpsc::channel(1024);
    let adapter = AcpAdapter::new(host, sink);
    let opening = adapter.open_session("agy", open_input(dir.path()));
    let Err(error) = tokio::time::timeout(crate::PATIENCE, opening)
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
async fn an_antigravity_session_uses_the_model_option_announced_during_open() {
    let dir = agy_folder();
    let mut input = open_input(dir.path());
    input["modelSelection"]["model"] = json!("fixture-pro");
    let mut opening = Opening::start(input, flavor(dir.path()), host());
    let request = opening.agent.expect("initialize").await.unwrap();
    opening
        .agent
        .answer(&request, initialize("1.5.25"))
        .await
        .unwrap();
    let request = opening.agent.expect("session/new").await.unwrap();
    let mut model = json!({
        "id": "live-model", "category": "model", "type": "select", "name": "Model",
        "currentValue": "fixture-flash",
        "options": [
            { "value": "fixture-flash", "name": "Flash" },
            { "value": "fixture-pro", "name": "Pro" }
        ],
    });
    opening
        .agent
        .update(
            "s1",
            json!({
                "sessionUpdate": "config_option_update", "configOptions": [model]
            }),
        )
        .await
        .unwrap();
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
        .await
        .unwrap();
    let request = tokio::time::timeout(
        crate::PATIENCE,
        opening.agent.expect("session/set_config_option"),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(request["params"]["configId"], "live-model");
    assert_eq!(request["params"]["value"], "fixture-pro");
    model["currentValue"] = json!("fixture-pro");
    opening
        .agent
        .answer(&request, json!({ "configOptions": [model] }))
        .await
        .unwrap();
    tokio::time::timeout(crate::PATIENCE, opening.opened())
        .await
        .unwrap();
}

#[tokio::test]
async fn the_users_agy_without_a_sign_in_fails_the_open_without_starting_a_google_sign_in() {
    let dir = agy_folder();
    let flavor = flavor(dir.path());
    let mut opening = Opening::start(open_input(dir.path()), flavor.clone(), host());
    let request = opening.agent.expect("initialize").await.unwrap();
    opening
        .agent
        .answer(&request, initialize("1.5.25"))
        .await
        .unwrap();
    let request = opening.agent.next().await.unwrap();
    assert_eq!(request["method"], "session/new", "no authenticate first");
    opening
        .agent
        .fail(&request, -32000, "Authentication required")
        .await
        .unwrap();
    // An `authenticate` sent now would wait for an answer that never comes.
    let failure = tokio::time::timeout(crate::PATIENCE, opening.failure())
        .await
        .expect("the open fails at once, without asking agy to sign in");
    assert!(matches!(
        &failure,
        Failure::Acp(AcpError::Request { code: -32000, .. })
    ));
    assert!(flavor.requires_sign_in(&failure));
}

#[tokio::test]
async fn a_quota_that_refuses_the_session_is_the_turns_usage_limit() {
    let dir = agy_folder();
    let flavor = flavor(dir.path());
    let mut opening = Opening::start(open_input(dir.path()), flavor.clone(), host());
    let request = opening.agent.expect("initialize").await.unwrap();
    opening
        .agent
        .answer(&request, initialize("1.5.25"))
        .await
        .unwrap();
    let request = opening.agent.expect("session/new").await.unwrap();
    opening
        .agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": request["id"],
            "error": {
                "code": -32603,
                "message": "Internal error",
                "data": { "details": r#"{"error":{"code":429,"details":[{"quotaResetTimeStamp":"2099-01-01T00:00:00Z"}]}}"# },
            },
        }))
        .await.unwrap();
    let cause = opening.failure().await;
    let error = errors::open_session("antigravity", "ps1", false, &cause).into_adapter_error();
    let data = failure_data(with_usage_limit(&*flavor, &cause, error));
    assert_eq!(data["_tag"], "ProviderAdapterOpenSessionError");
    assert_eq!(data["providerFailure"]["class"], "usage_limit");
    assert_eq!(
        data["providerFailure"]["resetAt"],
        "2099-01-01T00:00:00.000Z"
    );
    // Another refusal keeps its own text.
    let cause = Failure::from(AcpError::code(-32000, "Authentication required"));
    let error = errors::open_session("antigravity", "ps1", true, &cause).into_adapter_error();
    let data = failure_data(with_usage_limit(&*flavor, &cause, error));
    assert_eq!(data.get("providerFailure"), None);
}

/// Starts a turn and returns the request of its prompt.
async fn prompted(harness: &mut Harness, dir: &Path) -> Value {
    let mut input = turn("go", "full-access");
    input["modelSelection"] = open_input(dir)["modelSelection"].clone();
    input["runtimePolicy"] = policy(dir);
    harness
        .runtime
        .run(Operation::StartTurn, input)
        .await
        .expect("the turn starts");
    harness.agent.expect("session/prompt").await.unwrap()
}

#[tokio::test]
async fn a_prompt_agy_fails_on_its_quota_ends_the_turn_as_limited() {
    let dir = agy_folder();
    let mut harness = opened(dir.path()).await;
    let request = prompted(&mut harness, dir.path()).await;
    let message = "You have exhausted your capacity on this model. Your quota will reset after 1h.";
    harness.agent.fail(&request, -32603, message).await.unwrap();
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["status"], "failed");
    assert_eq!(terminal["failure"]["class"], "usage_limit");
    assert!(terminal["failure"]["resetAt"].is_string(), "{terminal}");
}

#[tokio::test]
async fn a_quota_only_the_session_log_tells_ends_a_failed_prompt_as_limited() {
    let dir = agy_folder();
    std::fs::create_dir(dir.path().join("gemini")).unwrap();
    let mut harness = opened(dir.path()).await;
    let request = prompted(&mut harness, dir.path()).await;
    let conversations = dir.path().join("gemini/antigravity-cli/conversations");
    std::fs::create_dir_all(&conversations).unwrap();
    let log = rusqlite::Connection::open(conversations.join("s1.db")).unwrap();
    log.execute_batch(
        "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, step_payload BLOB)",
    )
    .unwrap();
    let error = "RESOURCE_EXHAUSTED (code 429): Individual quota reached. Resets in 4m42s.";
    log.execute(
        "INSERT INTO steps VALUES (0, 17, ?)",
        [error.as_bytes().to_vec()],
    )
    .unwrap();
    harness
        .agent
        .fail(&request, -32603, "Internal error")
        .await
        .unwrap();
    let terminal = harness.next("turn.terminal").await;
    assert_eq!(terminal["failure"]["class"], "usage_limit");
    assert!(terminal["failure"]["resetAt"].is_string(), "{terminal}");
}

#[tokio::test]
async fn a_sign_in_link_on_stdout_fails_the_open_as_sign_in_required() {
    let dir = agy_folder();
    let flavor = flavor(dir.path());
    let mut opening = Opening::start(open_input(dir.path()), flavor.clone(), host());
    opening.agent.expect("initialize").await.unwrap();
    opening
        .agent
        .send_line(&format!("{ANTIGRAVITY_AUTH_STDOUT_PREFIX}{LINK}"))
        .await
        .unwrap();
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
    harness.agent.expect("session/prompt").await.unwrap();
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
        .await
        .unwrap();
    harness
        .agent
        .send(json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "fs/read_text_file",
            "params": { "sessionId": "s1", "path": path },
        }))
        .await
        .unwrap();
    let answer = harness.agent.next().await.unwrap();
    assert_eq!(answer["id"], 7);
    assert_eq!(answer["result"]["content"], "hello");
    let completed = tokio::time::timeout(crate::PATIENCE, async {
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
    harness.agent.expect("session/prompt").await.unwrap();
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
        .await
        .unwrap();
    let edit = tokio::time::timeout(crate::PATIENCE, async {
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

#[tokio::test]
async fn an_agent_that_speaks_acp_v2_fails_to_open_with_why() {
    let dir = tempfile::tempdir().unwrap();
    let starts = dir.path().join("starts");
    // Answers `initialize` as a v2 agent does, with `info`.
    let agent = tern_server_stand_ins::write(
        dir.path(),
        "v2-agent",
        &format!(
            "#!/bin/sh\necho started >> '{starts}'\nread line\n\
             id=$(printf '%s' \"$line\" | sed 's/.*\"id\":\\([0-9]*\\).*/\\1/')\n\
             printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{{\"protocolVersion\":2,\"info\":{{\"name\":\"v2\"}},\"capabilities\":{{}}}}}}\\n' \"$id\"\n\
             exec sleep 600\n",
            starts = starts.display(),
        ),
    )
    .unwrap();
    let entry = json!({
        "driver": "acpRegistry",
        "config": { "source": "local", "commandPath": agent, "commandArgs": [] },
    });
    let host = AcpHost {
        instance: Arc::new(move |_| Some(entry.clone())),
        models: Arc::new(|_| Vec::new()),
        environment: fixed(HashMap::from([(
            "PATH".to_owned(),
            "/usr/bin:/bin".to_owned(),
        )])),
        invocation: SelfInvocation::default(),
        mcp: Arc::new(NoMcpSessions),
        resolve_attachment_path: Arc::new(|_| None),
        silence_notice: Arc::new(|| SILENCE_NOTICE),
        drivers: vec![Arc::new(driver(Arc::new(NoAntigravityHost)))],
    };
    let (sink, _events): (EventSink, _) = mpsc::channel(1024);
    let adapter = AcpAdapter::new(host, sink);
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
            tokio::time::timeout(crate::PATIENCE, opening)
                .await
                .expect("the open ends")
        }
    };
    for _ in 0..2 {
        let Err(error) = opened(&adapter).await else {
            panic!("a v2 agent opened");
        };
        assert!(
            error
                .explained()
                .contains("tern's ACP client speaks only v1"),
            "{}",
            error.explained()
        );
    }
    // Each open tries the agent again, so a v1 build put in its place runs.
    assert_eq!(
        std::fs::read_to_string(&starts).unwrap(),
        "started\nstarted\n"
    );
}

/// The skills written in tern reach agy as an additional directory, and only while the folder
/// holds one, since the folder shows in the agent's prompt.
#[tokio::test]
async fn the_custom_skills_folder_goes_to_a_session_only_while_it_holds_a_skill() {
    let dir = agy_folder();
    let root = dir.path().join("skills");
    let review = json!({ "review": { "description": "Reviews.", "instructions": "Read it." } });
    for (skills, handed) in [(json!({}), false), (review, true)] {
        tern_server_provider::custom_skills::write(&root, &skills).unwrap();
        let mut driver = driver(Arc::new(NoAntigravityHost));
        driver.custom_skills_root = Some(root.clone());
        let (_, flavor) = driver
            .instance(
                "agy",
                &entry(dir.path(), "existing"),
                &server_environment(dir.path()),
            )
            .unwrap();
        let mut opening = Opening::start(open_input(dir.path()), flavor, host());
        let request = opening.agent.expect("initialize").await.unwrap();
        let answer = json!({ "protocolVersion": 1, "agentCapabilities": {} });
        opening.agent.answer(&request, answer).await.unwrap();
        let request = opening.agent.next().await.unwrap();
        assert_eq!(request["method"], "session/new");
        let folder = json!(root.display().to_string());
        let directories = request["params"]["additionalDirectories"]
            .as_array()
            .cloned();
        assert_eq!(
            directories.is_some_and(|directories| directories.contains(&folder)),
            handed
        );
    }
}

/// The hooks written in tern reach agy as a workspace's hooks file in an additional directory,
/// only while it holds one of Antigravity's.
#[tokio::test]
async fn the_custom_hooks_folder_goes_to_a_session_only_while_it_holds_a_hook() {
    let dir = agy_folder();
    let root = dir.path().join("hooks");
    let stop = |agents: Value| json!({ "h": { "event": "stop", "command": "true", "timeout": 5, "agents": agents } });
    for (hooks, handed) in [
        (stop(json!(["claudeAgent"])), false),
        (stop(json!(["antigravity"])), true),
    ] {
        tern_server_provider::custom_hooks::write(&root, &hooks).unwrap();
        let mut driver = driver(Arc::new(NoAntigravityHost));
        driver.custom_hooks_root = Some(root.clone());
        let (_, flavor) = driver
            .instance(
                "agy",
                &entry(dir.path(), "existing"),
                &server_environment(dir.path()),
            )
            .unwrap();
        let mut opening = Opening::start(open_input(dir.path()), flavor, host());
        let request = opening.agent.expect("initialize").await.unwrap();
        let answer = json!({ "protocolVersion": 1, "agentCapabilities": {} });
        opening.agent.answer(&request, answer).await.unwrap();
        let request = opening.agent.next().await.unwrap();
        assert_eq!(request["method"], "session/new");
        let folder = json!(
            tern_server_provider::custom_hooks::antigravity_dir(&root)
                .display()
                .to_string()
        );
        let directories = request["params"]["additionalDirectories"]
            .as_array()
            .cloned();
        assert_eq!(
            directories.is_some_and(|directories| directories.contains(&folder)),
            handed
        );
    }
}
