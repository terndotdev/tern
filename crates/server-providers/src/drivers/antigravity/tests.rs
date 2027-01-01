use std::sync::Arc;

use futures_util::FutureExt as _;
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use tern_server_acp_antigravity::profile::BrowserHelper;

use super::status::SIGN_IN_MESSAGE;
use super::*;
use crate::auth::flow::StopSessions;
use crate::driver::UsageAccess;
use crate::testing::PATIENCE;

mod accounts;
mod existing;
mod storage;

/// A stand-in for `agy`: its version, its usage, the code sign-in of `acp --login`, and an ACP
/// agent with two models that needs the sign-in and can forget it. A stored sign-in that says
/// "expired" is one it refuses. It notes each run and each ACP request in `acp.log` beside it.
const FAKE_AGY: &str = r#"#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
home = os.environ.get("GEMINI_HOME") or os.path.join(os.environ["HOME"], ".gemini")
directory = args[args.index("--app-data-dir") + 1] if "--app-data-dir" in args else "antigravity-cli"
token = os.path.join(home, directory, "antigravity-oauth-token")
log = os.path.join(os.path.dirname(os.path.abspath(__file__)), "acp.log")
def note(text):
    append_line(log, text)
note(" ".join(args))
def signed_in():
    try:
        with open(token) as file:
            return "expired" not in file.read()
    except OSError:
        return False
if args == ["--version"]:
    print("1.5.30 (fake)")
    sys.exit(0)
if args == ["usage", "--json"]:
    print(json.dumps({"groups": [{"name": "Gemini Models", "buckets": [
        {"id": "gemini_5h", "window": "5 hours", "remaining_fraction": 0.5}]}]}))
    sys.exit(0)
if args[:1] != ["acp"]:
    sys.exit(2)
if "--login" in args:
    print("Open this link to sign in:", flush=True)
    print("https://accounts.google.com/o/oauth2/auth?client_id=x&redirect_uri="
          "https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code&state=s1", flush=True)
    code = sys.stdin.readline().strip()
    if code not in ("4/the-code", "4/other-code"):
        sys.exit(1)
    email = "me@example.com" if code == "4/the-code" else "other@example.com"
    os.makedirs(os.path.dirname(token), exist_ok=True)
    with open(token, "w") as file:
        record = {"token": {"refresh_token": os.path.basename(home)},
                  "tier_display_name": "Obsolete stored tier"}
        if not os.path.exists(os.path.join(home, "no-email")):
            record["id_token_email"] = email
        file.write(json.dumps(record))
    if os.path.exists(os.path.join(home, "mixed-store")):
        with open(token + "-unified", "w") as file:
            file.write("synthetic")
    sys.exit(0)
model = "flash"
def config():
    return [{"id": "model", "name": "Model", "category": "model", "type": "select",
             "currentValue": model,
             "options": [{"value": "flash", "name": "Gemini Flash"},
                         {"value": "pro", "name": "Gemini Pro"}]}]
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message or "method" not in message:
        continue
    method = message["method"]
    note("acp:" + method)
    result = {}
    if method in ("authenticate", "session/new") and not signed_in():
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"],
            "error": {"code": -32000, "message": "Authentication required"}}) + "\n")
        sys.stdout.flush()
        continue
    if method == "initialize":
        result = {"protocolVersion": 1, "agentInfo": {"name": "agy", "version": "1.5.30"},
                  "agentCapabilities": {"loadSession": True, "auth": {"logout": True}}}
    elif method == "logout":
        if os.path.exists(os.path.join(home, "refuse-logout")):
            print(json.dumps({"jsonrpc": "2.0", "id": message["id"],
                              "error": {"code": -32603, "message": "fake refusal"}}), flush=True)
            continue
        if os.path.exists(os.path.join(home, "keep-logout-token")):
            pass
        elif os.path.exists(os.path.join(home, "truncate-logout-token")):
            with open(token, "w"):
                pass
        else:
            os.remove(token)
            if os.path.exists(os.path.join(home, "link-after-logout")):
                os.symlink("missing", token)
    elif method == "session/new":
        if os.path.exists(os.path.join(home, "replace-on-session")):
            with open(token) as original, open(token + ".new", "w") as replacement:
                replacement.write(original.read())
            os.replace(token + ".new", token)
        result = {"sessionId": "6f1c2a52-8a1e-4d7a-9c2b-1d2e3f4a5b6c", "configOptions": config(),
                  "modes": {"currentModeId": "default",
                            "availableModes": [{"id": "default", "name": "Default"}]}}
        if not os.path.exists(os.path.join(home, "no-tier")):
            with open(token) as file:
                email = json.load(file).get("id_token_email")
            result["_meta"] = {"antigravity": {"tier": {
                "name": "Google AI Pro" if email == "me@example.com" else "Google AI Ultra"}}}
    elif method == "session/set_config_option":
        model = message["params"]["value"]
        result = {"configOptions": config()}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}) + "\n")
    sys.stdout.flush()
"#;

/// What tern-server's browser helper prints, which the profile's preflight checks.
const FAKE_HELPER: &str = "#!/bin/sh\nprintf '__TERN_ANTIGRAVITY_AUTH_URL__\"%s\"\\n' \"$1\" >&2\n";

/// A scratch folder with a fake `agy` and browser helper, and a host on it.
struct Fixture {
    dir: tempfile::TempDir,
    agy: PathBuf,
    host: Arc<Host>,
    driver: Arc<AntigravityDriver>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_settings(&json!({}))
    }

    fn with_settings(settings: &Value) -> Self {
        Self::running(FAKE_AGY, settings)
    }

    /// One whose `agy` runs `script`.
    fn running(script: &str, settings: &Value) -> Self {
        Self::with_store(script, settings, None)
    }

    fn with_store(script: &str, settings: &Value, keychain: Option<KeychainReader>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let host = crate::testing::host(dir.path(), settings).unwrap();
        let [bin, helper] = ["bin", "helper"].map(|name| dir.path().join(name));
        for folder in [&bin, &helper] {
            std::fs::create_dir(folder).unwrap();
        }
        let agy = tern_server_stand_ins::write(&bin, "agy", script).unwrap();
        let helper = tern_server_stand_ins::write(&helper, "browser", FAKE_HELPER).unwrap();
        let driver = AntigravityDriver::new(
            &host,
            Options {
                browser_helper: BrowserHelper {
                    program: helper,
                    args: Vec::new(),
                },
                keychain,
                client_version: "0.1.13".into(),
            },
        );
        Self {
            dir,
            agy,
            host,
            driver,
        }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// Puts an `agy` that runs `script` in place of the one there, as its updater does. Windows
    /// lets go of a program only once it has ended.
    async fn replace_agy(&self, script: &str) {
        let next = tern_server_stand_ins::write(self.dir.path(), "next", script).unwrap();
        tokio::time::timeout(PATIENCE, async {
            while std::fs::rename(&next, &self.agy).is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("agy is replaced once it has ended");
    }

    /// Has the instances made from now on checked every `interval`.
    fn check_every(&self, interval: Duration) {
        self.host.check_every.set(interval).unwrap();
    }

    /// Has a client look at the providers' statuses until the test ends, however long it takes.
    fn show_statuses(&self) {
        let report = json!({
            "clientId": "fixture", "visible": true, "focused": true, "recentlyInteracted": false,
            "scopes": [{ "type": "provider-status" }],
        });
        let later = Timestamp::now() + SignedDuration::from_hours(1);
        let leases = &self.host.background;
        leases.report_at("fixture", 1, &report, later).unwrap();
    }

    /// The user's own stored sign-in, as `agy acp --login` writes it.
    fn sign_in(&self, refresh_token: &str) {
        let token = self
            .home()
            .join(".gemini/antigravity-cli/antigravity-oauth-token");
        std::fs::create_dir_all(token.parent().unwrap()).unwrap();
        let stored = json!({ "token": { "refresh_token": refresh_token },
                             "id_token_email": "me@example.com" });
        std::fs::write(&token, stored.to_string()).unwrap();
    }

    /// What the fake agy noted: each run's arguments and each ACP request (`acp:<method>`).
    fn agy_log(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("bin/acp.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn count(&self, line: &str) -> usize {
        self.agy_log().iter().filter(|noted| *noted == line).count()
    }

    async fn instance(&self, config: Value) -> Arc<dyn Instance> {
        self.named_instance("antigravity", config).await
    }

    async fn named_instance(&self, id: &str, config: Value) -> Arc<dyn Instance> {
        let bin = self.dir.path().join("bin");
        let mut environment = crate::testing::environment(&bin, &self.home()).unwrap();
        if self.driver.shared.options.keychain.is_none() {
            environment.insert("TERN_KEYCHAIN".to_owned(), "off".to_owned());
        } else {
            // Only the injected stand-in can be reached. The process keeps TERN_KEYCHAIN=off.
            environment.remove("TERN_KEYCHAIN");
        }
        let environment: Vec<Value> = environment
            .iter()
            .map(|(name, value)| json!({ "name": name, "value": value }))
            .collect();
        self.driver
            .create(CreateInput {
                instance_id: id.into(),
                display_name: None,
                accent_color: None,
                environment: json!(environment),
                enabled: true,
                usage_access: UsageAccess::new(true),
                config,
                host: self.host.clone(),
            })
            .await
            .unwrap()
    }
}

async fn until(snapshot: &ManagedSnapshot, ready: impl Fn(&Value) -> bool) -> Value {
    let mut changes = snapshot.subscribe();
    tokio::time::timeout(PATIENCE, async {
        loop {
            let current = changes.borrow_and_update().clone();
            if ready(&current) {
                return current;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the snapshot never got there: {}", snapshot.get()))
}

async fn until_phase(flow: &AuthFlow, phase: &str) -> Value {
    tokio::time::timeout(PATIENCE, async {
        loop {
            let current = flow.current();
            if current["phase"] == phase {
                return current;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the sign-in never got to {phase}: {}", flow.current()))
}

fn model_slugs(snapshot: &Value) -> Vec<String> {
    snapshot["models"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|model| model["slug"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[tokio::test]
async fn existing_mode_distinguishes_old_unknown_and_absent_version_reports() {
    for (output, rejection) in [
        ("v1.5.0", Some("only serves allowlisted editors")),
        ("agy_acp_server_1.5.12 (fixture)", None),
        (
            "unrecognized",
            Some("Could not verify the Antigravity version"),
        ),
        ("", None),
    ] {
        let script = FAKE_AGY.replace("\"1.5.30 (fake)\"", &json!(output).to_string());
        let fixture = Fixture::running(&script, &json!({}));
        let instance = fixture.instance(json!({ "setupMode": "existing" })).await;
        let snapshot = instance.snapshot().clone();
        let checked = snapshot.refresh().await;
        if let Some(rejection) = rejection {
            assert!(checked["message"].as_str().unwrap().contains(rejection));
            // A sign-in would only end on a runtime this server refuses.
            let flow = instance.auth().unwrap();
            let no_sessions: StopSessions = Box::pin(async { Ok(()) });
            flow.start("me", no_sessions, None).await.unwrap();
            let failed = until_phase(&flow, "failed").await;
            assert!(failed["message"].as_str().unwrap().contains(rejection));
            assert_eq!(fixture.count("acp --login"), 0);
        } else {
            assert_eq!(checked["auth"]["status"], "unauthenticated");
            assert_eq!(checked["message"], SIGN_IN_MESSAGE);
        }
        assert_eq!(fixture.count("acp:authenticate"), 0);
        instance.close();
        snapshot.close();
    }
}

#[tokio::test]
async fn an_instance_without_settings_runs_the_users_agy_and_lists_its_models_and_limits() {
    let fixture = Fixture::new();
    let token = fixture
        .home()
        .join(".gemini/antigravity-cli/antigravity-oauth-token");
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(
        &token,
        r#"{"token":{"refresh_token":"r"},"id_token_email":"me@example.com"}"#,
    )
    .unwrap();
    let instance = fixture.instance(json!({ "setupMode": "existing" })).await;
    let snapshot = instance.snapshot().clone();
    snapshot.start();
    let loaded = until(&snapshot, |current| {
        !model_slugs(current).is_empty() && current["usageLimits"]["windows"].is_array()
    })
    .await;
    assert_eq!(loaded["status"], "ready");
    assert_eq!(loaded["version"], "1.5.30");
    assert_eq!(loaded["auth"]["status"], "authenticated");
    assert_eq!(loaded["auth"]["email"], "me@example.com");
    assert_eq!(
        loaded["setup"],
        json!({ "canAuthenticate": true, "canInstall": false })
    );
    assert_eq!(model_slugs(&loaded), ["flash", "pro"]);
    assert_eq!(loaded["usageLimits"]["windows"][0]["usedPercent"], 50);
    // Signing out in a terminal shows at the next check.
    std::fs::remove_file(&token).unwrap();
    let signed_out = snapshot.refresh().await;
    assert_eq!(signed_out["auth"]["status"], "unauthenticated");
    assert!(signed_out.get("usageLimits").is_none());
    assert_eq!(signed_out["message"], SIGN_IN_MESSAGE);
    // The models go with the next refresh, which finds no sign-in.
    instance.refresh_models().unwrap().await.unwrap();
    assert_eq!(snapshot.get()["models"], json!([]));
    instance.close();
    snapshot.close();
}

#[tokio::test]
async fn periodic_status_checks_keep_the_signed_in_accounts_limits() {
    let fixture = Fixture::new();
    fixture.check_every(Duration::from_millis(250));
    let token = fixture
        .home()
        .join(".gemini/antigravity-cli/antigravity-oauth-token");
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(
        &token,
        r#"{"token":{"refresh_token":"r"},"id_token_email":"fixture@example.invalid"}"#,
    )
    .unwrap();
    fixture.show_statuses();

    let instance = fixture.instance(json!({ "setupMode": "existing" })).await;
    let snapshot = instance.snapshot();
    snapshot.start();
    let loaded = until(snapshot, |current| {
        current["usageLimits"]["windows"][0]["usedPercent"] == 50
    })
    .await;

    let script = FAKE_AGY.replace("1.5.30", "1.5.31");
    fixture.replace_agy(&script).await;
    let checked = until(snapshot, |current| current["version"] == "1.5.31").await;
    assert_eq!(checked["usageLimits"], loaded["usageLimits"]);
    instance.close();
    snapshot.close();
}

#[tokio::test]
async fn a_throwaway_agent_whose_work_is_dropped_is_still_stopped() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    // The agent stays connected for as long as it runs.
    let connect = format!(
        "args = sys.argv[1:]\nif args[:1] == ['acp']:\n    import socket\n    \
         held = socket.create_connection(('127.0.0.1', {}))\n",
        listener.local_addr().unwrap().port()
    );
    let script = FAKE_AGY.replace("args = sys.argv[1:]\n", &connect);
    let fixture = Fixture::running(&script, &json!({}));
    fixture.sign_in("r");
    let instance = fixture.instance(json!({ "setupMode": "existing" })).await;
    let core = fixture.driver.shared.core("antigravity").unwrap();
    let mut disposable = catalog::disposable(&core, None).await.unwrap();
    disposable.start().await.unwrap();
    let (mut agent, _) = listener.accept().await.unwrap();
    let mut sink = tokio::io::sink();
    let ended = tokio::io::copy(&mut agent, &mut sink);
    tokio::pin!(ended);
    assert!((&mut ended).now_or_never().is_none());
    // Work that timed out or was stopped drops its runtime without closing it.
    drop(disposable);
    // Windows says so of a connection whose program was stopped as an error.
    let _ = tokio::time::timeout(PATIENCE, ended)
        .await
        .expect("the dropped agent kept running");
    instance.close();
}

#[tokio::test]
async fn a_managed_google_sign_in_takes_the_pasted_code_and_a_sign_out_forgets_it() {
    let fixture = Fixture::new();
    let agy = fixture.agy.display().to_string();
    let instance = fixture.instance(json!({ "binaryPath": agy })).await;
    let snapshot = instance.snapshot().clone();
    let flow = instance.auth().expect("a managed profile signs in here");
    let no_sessions = || -> StopSessions { Box::pin(async { Ok(()) }) };
    let started = flow.start("me", no_sessions(), None).await.unwrap();
    assert_eq!(started["message"], "Starting Google sign-in.");
    let waiting = until_phase(&flow, "waiting").await;
    let id = waiting["flowId"].as_str().unwrap().to_owned();
    assert_eq!(waiting["interaction"]["type"], "credentials");
    assert!(
        waiting["authorizationUrl"]
            .as_str()
            .unwrap()
            .starts_with("https://accounts.google.com/o/oauth2/auth?")
    );
    assert_eq!(
        waiting["message"],
        "Open the Google sign-in link, then paste the code from the Antigravity page here."
    );
    let answer = |code: &str| {
        json!({ "flowId": id, "interactionId": id,
                "response": { "type": "credentials", "values": { "code": code } } })
    };
    let refused = flow.respond("me", &answer("not a code")).await.unwrap_err();
    assert_eq!(
        refused.detail,
        "Paste the code from the Antigravity page, or that page's full URL."
    );
    flow.respond("me", &answer(" 4/the-code ")).await.unwrap();
    let done = until_phase(&flow, "succeeded").await;
    assert_eq!(done["message"], "Signed in with Google.");
    let signed_in = snapshot.get();
    assert_eq!(signed_in["auth"]["status"], "authenticated");
    assert_eq!(model_slugs(&signed_in), ["flash", "pro"]);
    let profile = instance
        .as_any()
        .downcast_ref::<AntigravityInstance>()
        .unwrap()
        .profile_directory();
    let token = profile.join("antigravity-acp/antigravity-oauth-token");
    assert!(token.exists());
    let signed_out = flow.logout(no_sessions()).await.unwrap();
    assert_eq!(signed_out["phase"], "idle");
    assert_eq!(signed_out["message"], "Signed out of Google.");
    assert!(!token.exists());
    let after = snapshot.get();
    assert_eq!(after["auth"]["status"], "unauthenticated");
    assert_eq!(after["models"], json!([]));
    instance.close();
    snapshot.close();
}

#[tokio::test]
async fn a_token_file_read_while_agy_rewrites_it_keeps_the_sign_in_and_its_limits() {
    let fixture = Fixture::new();
    let token = fixture
        .home()
        .join(".gemini/antigravity-cli/antigravity-oauth-token");
    let signed_in = r#"{"token":{"refresh_token":"r"},"id_token_email":"me@example.com"}"#;
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(&token, signed_in).unwrap();
    let instance = fixture.instance(json!({ "setupMode": "existing" })).await;
    let snapshot = instance.snapshot().clone();
    snapshot.start();
    until(&snapshot, |current| {
        current["usageLimits"]["windows"][0]["usedPercent"] == 50
    })
    .await;
    // agy is halfway through writing the file when the read starts, and done a moment later.
    std::fs::write(&token, r#"{"token":{"refre"#).unwrap();
    let rewrite = {
        let token = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            std::fs::write(&token, signed_in).unwrap();
        })
    };
    // Every snapshot published meanwhile; the instance keeps the snapshot, so the watch only
    // ends when it is stopped.
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut changes = snapshot.subscribe();
    let watched = {
        let seen = seen.clone();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                let current = changes.borrow_and_update().clone();
                seen.lock().unwrap().push(current);
            }
        })
    };
    snapshot.refresh_usage().await;
    rewrite.await.unwrap();
    let after = snapshot.get();
    assert_eq!(after["auth"]["status"], "authenticated");
    assert_eq!(after["usageLimits"]["windows"][0]["usedPercent"], 50);
    watched.abort();
    instance.close();
    snapshot.close();
    for published in seen.lock().unwrap().iter() {
        assert_eq!(published["auth"]["status"], "authenticated");
        assert!(
            published["usageLimits"]["windows"].is_array(),
            "the limits went for a moment: {published}"
        );
    }
}

#[tokio::test]
async fn a_publish_while_the_managed_token_file_is_rewritten_keeps_the_limits() {
    let fixture = Fixture::new();
    let agy = fixture.agy.display().to_string();
    let instance = fixture.instance(json!({ "binaryPath": agy })).await;
    let snapshot = instance.snapshot().clone();
    let flow = instance.auth().expect("a managed profile signs in here");
    let no_sessions = || -> StopSessions { Box::pin(async { Ok(()) }) };
    flow.start("me", no_sessions(), None).await.unwrap();
    let waiting = until_phase(&flow, "waiting").await;
    let id = waiting["flowId"].as_str().unwrap().to_owned();
    let answer = json!({ "flowId": id, "interactionId": id,
        "response": { "type": "credentials", "values": { "code": "4/the-code" } } });
    flow.respond("me", &answer).await.unwrap();
    until_phase(&flow, "succeeded").await;
    until(&snapshot, |current| {
        current["usageLimits"]["windows"][0]["usedPercent"] == 50
    })
    .await;
    let core = fixture.driver.shared.core("antigravity").unwrap();
    let token = core
        .settings
        .profile
        .join("antigravity-acp/antigravity-oauth-token");
    let signed_in = std::fs::read(&token).unwrap();
    // A routine publish, such as a session's new options, while agy rewrites the file.
    std::fs::write(&token, b"{\"token\":").unwrap();
    core.publish();
    assert_eq!(
        snapshot.get()["usageLimits"]["windows"][0]["usedPercent"],
        50
    );
    std::fs::write(&token, &signed_in).unwrap();
    // A sign-in that is gone for good still takes the limits with it.
    std::fs::remove_file(&token).unwrap();
    core.publish();
    assert!(snapshot.get().get("usageLimits").is_none());
    instance.close();
    snapshot.close();
}

#[tokio::test]
async fn the_users_agy_is_never_asked_to_sign_in_by_background_work() {
    let fixture = Fixture::new();
    fixture.sign_in("r");
    let instance = fixture.instance(json!({ "setupMode": "existing" })).await;
    let snapshot = instance.snapshot().clone();
    snapshot.start();
    let loaded = until(&snapshot, |current| !model_slugs(current).is_empty()).await;
    assert_eq!(loaded["auth"]["status"], "authenticated");
    // A text generation's throwaway session runs on the same sign-in.
    let core = fixture.driver.shared.core("antigravity").unwrap();
    let mut text = catalog::disposable_with(
        &core,
        None,
        catalog::Purpose::Text,
        Arc::new(tern_server_acp_antigravity::setup::NoClient),
    )
    .await
    .unwrap();
    text.start().await.unwrap();
    text.close().await;
    assert_eq!(
        fixture.count("acp:session/new"),
        2,
        "{:?}",
        fixture.agy_log()
    );
    // `authenticate` is agy's interactive Google sign-in, which opens the browser.
    assert_eq!(
        fixture.count("acp:authenticate"),
        0,
        "{:?}",
        fixture.agy_log()
    );
    instance.close();
    snapshot.close();
}

#[tokio::test]
async fn a_sign_in_agy_refuses_is_not_tried_again_until_the_user_signs_in_again() {
    let fixture = Fixture::new();
    fixture.check_every(Duration::from_millis(100));
    fixture.sign_in("expired");
    fixture.show_statuses();
    let instance = fixture.instance(json!({ "setupMode": "existing" })).await;
    let snapshot = instance.snapshot().clone();
    snapshot.start();
    until(&snapshot, |current| {
        current["auth"]["status"] == "unauthenticated" && fixture.count("acp:session/new") == 1
    })
    .await;
    // Checks go on, and none of them starts agy on the refused sign-in again.
    let checks = fixture.count("--version");
    tokio::time::timeout(PATIENCE, async {
        while fixture.count("--version") < checks + 5 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the checks go on");
    let refused = snapshot.get();
    assert_eq!(refused["auth"]["status"], "unauthenticated");
    assert_eq!(refused["message"], SIGN_IN_MESSAGE);
    assert_eq!(
        fixture.count("acp:session/new"),
        1,
        "{:?}",
        fixture.agy_log()
    );
    // A refresh the user asks for tries it once more, and says what to do: once, however
    // many refreshes ask at the same time.
    let (first, second) = tokio::join!(
        instance.refresh_models().unwrap(),
        instance.refresh_models().unwrap()
    );
    let sign_in_first = "Sign in to Antigravity in provider settings before refreshing models.";
    assert_eq!(first.unwrap_err(), sign_in_first);
    assert_eq!(second.unwrap_err(), sign_in_first);
    assert_eq!(
        fixture.count("acp:session/new"),
        2,
        "{:?}",
        fixture.agy_log()
    );
    // `agy acp --login` in a terminal stores a new sign-in, which the next check loads.
    fixture.sign_in("r");
    let loaded = until(&snapshot, |current| !model_slugs(current).is_empty()).await;
    assert_eq!(loaded["auth"]["status"], "authenticated");
    assert_eq!(
        fixture.count("acp:authenticate"),
        0,
        "{:?}",
        fixture.agy_log()
    );
    instance.close();
    snapshot.close();
}
