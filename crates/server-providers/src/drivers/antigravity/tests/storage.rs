use super::*;
use tern_server_acp_antigravity::profile::{AuthConfig, Profile};
use tern_server_acp_antigravity::setup::{NoClient, SetupLaunch, setup_runtime_options};
use tern_server_acp_core::runtime::AcpRuntime;

const KEY: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";

fn conflicts() -> HashMap<String, String> {
    HashMap::from([
        (KEY.into(), "false".into()),
        (KEY.to_lowercase(), "0".into()),
        ("GEMINI_HOME".into(), "/wrong".into()),
        ("AGY_ACP_FORCE_FILE_STORAGE".into(), "0".into()),
    ])
}

#[test]
fn personal_overrides_inherited_storage() {
    let profile = profile();
    let env = profile.environment(&conflicts(), &auth("oauth-personal"), None);
    assert_eq!(env["GEMINI_HOME"], "/managed");
    assert_eq!(env["AGY_ACP_FORCE_FILE_STORAGE"], "1");
    assert_eq!(
        env.get(KEY),
        usage::managed_environment(&conflicts()).get(KEY)
    );
    assert!(!env.contains_key(&KEY.to_lowercase()));
}

fn profile() -> Profile {
    Profile {
        gemini_home: "/managed".into(),
        acp_directory: "/managed/acp".into(),
        temp_directory: "/managed/tmp".into(),
        browser_command: "fake".into(),
        ca_bundle: None,
    }
}

fn auth(method: &str) -> AuthConfig {
    AuthConfig {
        method: method.into(),
        ..Default::default()
    }
}

#[test]
fn existing_and_other_methods_keep_their_storage_choice() {
    let base = conflicts();
    let local = tern_server_acp_antigravity::local::local_agy_environment(&base);
    assert_eq!(local[KEY], "false");
    assert_eq!(local["GEMINI_HOME"], "/wrong");
    for method in ["oauth-business", "gemini-api-key", "agent-platform"] {
        let profile = profile();
        assert_eq!(
            profile.environment(&base, &auth(method), None)[KEY],
            "false"
        );
        assert!(
            !profile
                .environment(&HashMap::new(), &auth(method), None)
                .contains_key(KEY)
        );
    }
}

fn fixture() -> Fixture {
    let fixture = Fixture::new();
    write_executable(&fixture.agy(), include_str!("storage.py"));
    std::fs::write(fixture.dir.path().join("bin/system"), SYSTEM).unwrap();
    fixture
}

const SYSTEM: &str = r#"{"id_token_email":"K@example.invalid"}"#;

fn system_untouched(fixture: &Fixture) {
    assert_eq!(
        std::fs::read_to_string(fixture.dir.path().join("bin/system")).unwrap(),
        SYSTEM
    );
}

async fn open(fixture: &Fixture, id: &str) -> Arc<dyn Instance> {
    fixture
        .named_instance(
            id,
            json!({"setupMode":"managed","binaryPath":fixture.agy()}),
        )
        .await
}

fn no_sessions() -> StopSessions {
    Box::pin(async { Ok(()) })
}

async fn login(instance: &Arc<dyn Instance>, name: &str) {
    let flow = instance.auth().unwrap();
    flow.start("me", no_sessions(), None).await.unwrap();
    let waiting = until_phase(&flow, "waiting").await;
    let id = &waiting["flowId"];
    let answer = json!({"flowId":id,"interactionId":id,
        "response":{"type":"credentials","values":{"code":format!("4/fixture-{name}")}}});
    flow.respond("me", &answer).await.unwrap();
    until_phase(&flow, "succeeded").await;
}

async fn first_request(fixture: &Fixture, id: &str) -> Value {
    let sessions = fixture.driver.sessions();
    let spawn = sessions
        .prepare_spawn(id, ".", Some(conflicts()))
        .await
        .unwrap();
    let options = setup_runtime_options(
        SetupLaunch {
            command: spawn.command,
            args: spawn.args,
            env: spawn.env,
            cwd: fixture.dir.path().into(),
            auth_method: Some(spawn.auth_method),
            client_version: "0.1.13".into(),
        },
        None,
    );
    let (runtime, _events) = AcpRuntime::spawn(options, Arc::new(NoClient)).unwrap();
    let started = runtime.start().await.unwrap();
    sessions.session_started(
        id,
        json!({
            "initializeResult": started.initialize_result,
            "sessionSetupResult": started.session_setup_result,
        }),
        ".",
        false,
    );
    let response = runtime
        .request(
            "session/prompt",
            json!({"sessionId":started.session_id,
        "prompt":[{"type":"text","text":"fixture"}]}),
        )
        .await
        .unwrap();
    runtime.close().await;
    sessions.release(&spawn.lease_id);
    response["account"].clone()
}

#[tokio::test]
async fn two_managed_profiles_use_their_own_sign_in() {
    lifecycle(fixture()).await;
}

#[tokio::test]
async fn legacy_file_storage_control() {
    let fixture = fixture();
    std::fs::write(fixture.dir.path().join("bin/legacy"), "").unwrap();
    lifecycle(fixture).await;
}

async fn lifecycle(mut fixture: Fixture) {
    let a = open(&fixture, "A").await;
    let b = open(&fixture, "B").await;
    login(&a, "A").await;
    login(&b, "B").await;
    for (id, instance) in [("A", a), ("B", b)] {
        assert_eq!(first_request(&fixture, id).await, id);
        let snapshot = instance.snapshot().get();
        assert_eq!(snapshot["auth"]["email"], format!("{id}@example.invalid"));
        let tier = if id == "A" {
            "Google AI Pro"
        } else {
            "Google AI Ultra"
        };
        assert_eq!(snapshot["auth"]["label"], tier);
        system_untouched(&fixture);
        instance.close();
        instance.snapshot().close();
    }
    fixture.driver = AntigravityDriver::new(
        &fixture.host,
        Options {
            browser_helper: fixture.driver.shared.options.browser_helper.clone(),
            keychain: None,
            client_version: "0.1.13".into(),
        },
    );
    let a = open(&fixture, "A").await;
    let b = open(&fixture, "B").await;
    for (id, instance, used) in [("A", &a, 20), ("B", &b, 40)] {
        let profile = antigravity_instance(instance).unwrap().profile_directory();
        let record = profile.join("model-account");
        std::fs::remove_file(&record).unwrap();
        instance.refresh_models().unwrap().await.unwrap();
        assert_eq!(std::fs::read_to_string(record).unwrap(), id);
        assert_eq!(first_request(&fixture, id).await, id);
        instance.snapshot().refresh_usage().await;
        assert_eq!(
            instance.snapshot().get()["usageLimits"]["windows"][0]["usedPercent"],
            used
        );
    }
    let marker = antigravity_instance(&a)
        .unwrap()
        .profile_directory()
        .join("refuse-logout");
    std::fs::write(&marker, "").unwrap();
    let flow = a.auth().unwrap();
    assert!(flow.logout(no_sessions()).await.is_err());
    assert_eq!(first_request(&fixture, "A").await, "A");
    assert_eq!(first_request(&fixture, "B").await, "B");
    system_untouched(&fixture);
    std::fs::remove_file(marker).unwrap();
    flow.logout(no_sessions()).await.unwrap();
    assert!(a.refresh_models().unwrap().await.is_err());
    assert_eq!(first_request(&fixture, "B").await, "B");
    system_untouched(&fixture);
    for instance in [a, b] {
        instance.close();
        instance.snapshot().close();
    }
}

#[tokio::test]
async fn missing_profile_must_not_succeed_on_the_system_account() {
    let fixture = fixture();
    std::fs::write(fixture.dir.path().join("bin/unsupported"), "").unwrap();
    let a = open(&fixture, "A").await;
    let result = a.refresh_models().unwrap().await;
    system_untouched(&fixture);
    a.close();
    a.snapshot().close();
    assert!(result.is_err(), "the CLI ignored the flag and used K");
}

#[tokio::test]
async fn losing_storage_support_must_not_log_out_the_system_account() {
    let fixture = fixture();
    let bin = fixture.dir.path().join("bin");
    std::fs::write(bin.join("legacy"), "").unwrap();
    let a = open(&fixture, "A").await;
    let b = open(&fixture, "B").await;
    login(&a, "A").await;
    login(&b, "B").await;
    system_untouched(&fixture);
    // Replace the executable after sign-in. The old CLI would use the
    // system account even though both profile files still exist.
    let old = include_str!("storage.py").replace("1.5.30", "1.5.29");
    write_executable(&bin.join("old"), &old);
    std::fs::rename(bin.join("old"), fixture.agy()).unwrap();
    std::fs::write(bin.join("unsupported"), "").unwrap();
    let result = a.auth().unwrap().logout(no_sessions()).await;
    std::fs::remove_file(bin.join("unsupported")).unwrap();
    write_executable(&bin.join("new"), include_str!("storage.py"));
    std::fs::rename(bin.join("new"), fixture.agy()).unwrap();
    assert_eq!(first_request(&fixture, "A").await, "A");
    assert_eq!(first_request(&fixture, "B").await, "B");
    b.close();
    b.snapshot().close();
    a.close();
    a.snapshot().close();
    assert!(bin.join("system").exists(), "logout removed K");
    system_untouched(&fixture);
    assert!(result.is_err());
}

#[tokio::test]
async fn a_downgrade_or_unknown_version_cannot_use_or_forget_a_stored_sign_in() {
    let fixture = fixture();
    let a = open(&fixture, "A").await;
    let b = open(&fixture, "B").await;
    login(&a, "A").await;
    login(&b, "B").await;
    let bin = fixture.dir.path().join("bin");
    std::fs::write(bin.join("unsupported"), "").unwrap();
    let core = fixture.driver.shared.core("A").unwrap();
    for version in ["1.5.29", "1.5.30-rc.1", "", "unknown"] {
        std::fs::write(bin.join("version"), version).unwrap();
        assert!(
            core.prepare_profile_spawn(&core.settings.environment)
                .await
                .is_err()
        );
        assert!(a.refresh_models().unwrap().await.is_err());
        assert!(a.auth().unwrap().logout(no_sessions()).await.is_err());
        system_untouched(&fixture);
    }
    std::fs::remove_file(bin.join("unsupported")).unwrap();
    std::fs::write(bin.join("version"), "1.6.1").unwrap();
    assert_eq!(first_request(&fixture, "A").await, "A");
    assert_eq!(first_request(&fixture, "B").await, "B");
    b.close();
    b.snapshot().close();
    a.close();
    a.snapshot().close();
}

#[tokio::test]
async fn mixed_stores_and_an_old_cli_copy_cannot_supply_usage() {
    let fixture = fixture();
    let a = open(&fixture, "A").await;
    login(&a, "A").await;
    let profile = antigravity_instance(&a).unwrap().profile_directory();
    let cli = profile.join("antigravity-cli");
    std::fs::create_dir_all(&cli).unwrap();
    std::fs::write(
        cli.join("antigravity-oauth-token"),
        r#"{"token":{"refresh_token":"fixture-B"},"id_token_email":"B@example.invalid"}"#,
    )
    .unwrap();
    let snapshot = a.snapshot();
    snapshot.refresh_usage().await;
    assert_eq!(
        snapshot.get()["usageLimits"]["windows"][0]["usedPercent"],
        20
    );
    let acp = profile.join("antigravity-acp");
    for name in [
        "antigravity-oauth-token-unified",
        "antigravity-oauth-token-unified-session",
    ] {
        std::fs::write(acp.join(name), "synthetic").unwrap();
        snapshot.refresh_usage().await;
        assert!(snapshot.get().get("usageLimits").is_none());
        std::fs::remove_file(acp.join(name)).unwrap();
    }
    std::fs::remove_file(acp.join("antigravity-oauth-token")).unwrap();
    snapshot.refresh_usage().await;
    assert!(snapshot.get().get("usageLimits").is_none());
    assert!(a.refresh_models().unwrap().await.is_err());
    assert!(a.auth().unwrap().logout(no_sessions()).await.is_err());
    system_untouched(&fixture);
    a.close();
    snapshot.close();
}
