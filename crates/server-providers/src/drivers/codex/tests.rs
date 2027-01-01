//! The Codex driver against a fake `codex` (a shell script that answers the app-server's
//! requests from JSON files beside it) and a fake ChatGPT catalog on 127.0.0.1. Nothing here
//! reads the real `~/.codex`, runs a real Codex or reaches OpenAI.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_codex::provider::chatgpt::{REQUIRED_SCOPE, Record, Saved, Store};

use super::*;
use crate::driver::UsageAccess;
use crate::testing::PATIENCE;

const FAKE_CODEX: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
case "$1" in
  --version) echo "codex-cli 0.166.0"; exit 0 ;;
  app-server)
    if [ "$2" = "--help" ]; then exit 0; fi
    printf '%s\n' "$@" > "$dir/args.log"
    env > "$dir/env.log"
    while IFS= read -r line; do
      id=$(printf '%s' "$line" | sed -n 's/^{"id":\([0-9]*\),.*/\1/p')
      [ -z "$id" ] && continue
      method=$(printf '%s' "$line" | sed -n 's/.*"method":"\([^"]*\)".*/\1/p')
      file="$dir/$(printf '%s' "$method" | tr '/' '_').json"
      if [ "$method" = initialize ]; then
        home=$(printf '%s' "$CODEX_HOME" | sed 's/\\/\\\\/g')
        printf '{"id":%s,"result":{"userAgent":"codex_cli_rs/0.166.0 (fake)","codexHome":"%s"}}\n' "$id" "$home"
      elif [ -f "$file" ]; then
        printf '{"id":%s,"result":%s}\n' "$id" "$(cat "$file")"
      else
        printf '{"id":%s,"error":{"code":-32601,"message":"no %s"}}\n' "$id" "$method"
      fi
    done
    exit 0 ;;
esac
exit 1
"#;

struct Fixture {
    _scratch: tempfile::TempDir,
    root: PathBuf,
    /// The folder of the fake `codex`, and of the answers it reads.
    bin: PathBuf,
    codex: PathBuf,
    host: Arc<Host>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_settings(&json!({}))
    }

    fn with_settings(settings: &Value) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let root = tern_server_paths::canonicalize(scratch.path()).unwrap();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let codex = tern_server_stand_ins::write(&bin, "codex", FAKE_CODEX).unwrap();
        // A Codex that is no script has it beside it.
        tern_server_stand_ins::write(&bin, "codex-code-mode-host", "#!/bin/sh\n").unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let base = crate::testing::host(&root.join("base"), settings).unwrap();
        let mut environment = crate::testing::environment(&bin, &home).unwrap();
        // The fake starts several programs for each answer, which a busy computer can take
        // longer over than a probe waits for Codex.
        let limit = PATIENCE.as_millis().to_string();
        environment.insert("TERN_CODEX_PROBE_TIMEOUT_MS".into(), limit);
        let host = Arc::new(Host {
            base_dir: base.base_dir.clone(),
            state_dir: base.state_dir.clone(),
            settings: base.settings.clone(),
            background: base.background.clone(),
            environment: Arc::new(move || environment.clone()),
            reread_environment: base.reread_environment.clone(),
            server_version: "0.1.13".into(),
            manifest: base.manifest.clone(),
            check_every: Default::default(),
        });
        Self {
            _scratch: scratch,
            root,
            bin,
            codex,
            host,
        }
    }

    /// The home of the managed instance `work`.
    fn shadow_home(&self) -> PathBuf {
        let names = ["providers", "codex", "work", "shadow"];
        self.host.state_dir.join(PathBuf::from_iter(names))
    }

    /// What the fake answers `method` with.
    fn answer(&self, method: &str, result: Value) {
        let file = self.bin.join(format!("{}.json", method.replace('/', "_")));
        std::fs::write(file, result.to_string()).unwrap();
    }

    fn driver(&self, models_url: &str) -> Arc<CodexDriver> {
        CodexDriver::new(Services {
            cwd: self.root.clone(),
            program: self.root.join("tern-server"),
            environment_id: Arc::new(|| Ok("fixture-environment".to_owned())),
            models_url: models_url.to_owned(),
            // Nothing listens there: no test reaches OpenAI's sign-in.
            oauth: Endpoints {
                discovery_url: Some("http://127.0.0.1:1/.well-known/openid-configuration".into()),
                resource: "https://api.openai.com/v1".into(),
            },
            waits: Waits {
                config: PATIENCE,
                local: PATIENCE,
            },
        })
    }

    async fn create(&self, driver: &CodexDriver, id: &str, config: Value) -> Arc<dyn Instance> {
        let input = CreateInput {
            instance_id: id.into(),
            display_name: None,
            accent_color: None,
            environment: json!([]),
            enabled: true,
            usage_access: UsageAccess::new(false),
            config,
            host: self.host.clone(),
        };
        match driver.create(input).await {
            Ok(instance) => instance,
            Err(error) => panic!("the instance was not built: {error}"),
        }
    }

    fn log(&self, name: &str) -> String {
        std::fs::read_to_string(self.bin.join(name)).unwrap_or_default()
    }

    fn save(&self, instance: &str, record: Record) {
        let store = Store::new(
            tern_server_store::secrets::dir(&self.host.state_dir),
            instance,
        );
        let saved = Saved {
            active_client_id: Some(record.client_id.clone()),
            sessions: vec![record],
        };
        tern_server_store::secrets::set(
            &tern_server_store::secrets::dir(&self.host.state_dir),
            store.name(),
            &serde_json::to_vec(&saved).unwrap(),
        )
        .unwrap();
    }
}

fn record(scope: &str) -> Record {
    Record {
        client_id: "oaiapp_fixture".into(),
        access_token: "fixture-token".into(),
        refresh_token: Some("fixture-refresh".into()),
        expires_at: (jiff::Timestamp::now().as_millisecond() + 3_600_000) as f64,
        earliest_refresh_at: None,
        scopes: vec![scope.into()],
        subject: "fixture-subject".into(),
        email: Some("me@example.test".into()),
        id_token: None,
        issuer: None,
    }
}

/// Answers every request with `body` once per connection, on 127.0.0.1.
fn serve(body: Value) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut buffer = [0_u8; 4096];
            let _ = stream.read(&mut buffer);
            let text = body.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    format!("http://{address}/v1/models")
}

fn signed_in(fixture: &Fixture) {
    fixture.answer(
        "account/read",
        json!({ "account": { "type": "chatgpt", "email": "me@example.test", "planType": "plus" },
                "requiresOpenaiAuth": true }),
    );
    fixture.answer(
        "model/list",
        json!({ "data": [{ "model": "gpt-6-astra", "displayName": "gpt-6-astra",
            "defaultReasoningEffort": "medium",
            "supportedReasoningEfforts": [{ "reasoningEffort": "medium" }],
            "serviceTiers": [{ "id": "priority", "name": "Fast", "description": "" }] }] }),
    );
    fixture.answer("skills/list", json!({ "data": [] }));
    fixture.answer("config/read", json!({ "config": {} }));
    fixture.answer(
        "account/rateLimits/read",
        json!({ "rateLimits": { "planType": "pro", "primary": { "usedPercent": 12 } },
                "accountId": "ws-1" }),
    );
}

#[tokio::test]
async fn an_existing_check_reads_the_login_its_models_and_usage() {
    let fixture = Fixture::new();
    signed_in(&fixture);
    let home = fixture.root.join("codex-home");
    std::fs::create_dir_all(&home).unwrap();
    // A catalog Codex refreshed after the probe started, so the check does not wait for one.
    std::fs::write(
        home.join("models_cache.json"),
        json!({ "fetched_at": "2099-01-01T00:00:00Z" }).to_string(),
    )
    .unwrap();
    let driver = fixture.driver("http://127.0.0.1:1/v1/models");
    let codex = fixture.codex.display().to_string();
    let instance = fixture
        .create(
            &driver,
            "codex",
            json!({ "binaryPath": codex, "homePath": home.display().to_string() }),
        )
        .await;
    let pending = instance.snapshot().get();
    assert_eq!(
        pending["message"],
        "Codex provider status has not been checked in this session yet."
    );
    let row = instance.snapshot().refresh().await;
    assert_eq!(row["status"], "ready", "{row:#}");
    assert_eq!(row["version"], "0.166.0");
    assert_eq!(row["instanceId"], "codex");
    assert_eq!(
        row["continuation"]["groupKey"],
        format!("codex:home:{}", home.display())
    );
    assert_eq!(
        row["auth"],
        json!({ "status": "authenticated", "type": "chatgpt",
                "label": "ChatGPT Pro 200 Subscription", "email": "me@example.test",
                "workspaceId": "ws-1" })
    );
    assert_eq!(row["models"][0]["isDefault"], true);
    assert_eq!(row["usageLimits"]["windows"][0]["usedPercent"], 12);
    let environment = fixture.log("env.log");
    assert!(environment.contains("CODEX_INTERNAL_ORIGINATOR_OVERRIDE=tern"));
    assert!(environment.contains("MISE_OFFLINE=1"));
    assert!(environment.contains(&format!("CODEX_HOME={}", home.display())));
    assert_eq!(
        fixture.log("args.log"),
        "app-server\n-c\nthread_unload_delay_secs=0\n"
    );

    // A usage read between checks takes the new reading on the warm app-server.
    fixture.answer(
        "account/rateLimits/read",
        json!({ "rateLimits": { "planType": "pro", "primary": { "usedPercent": 40 } },
                "accountId": "ws-1" }),
    );
    instance.snapshot().refresh_usage().await;
    assert_eq!(
        instance.snapshot().get()["usageLimits"]["windows"][0]["usedPercent"],
        40
    );
    instance.close();
}

#[tokio::test]
async fn an_existing_check_says_why_codex_cannot_be_used() {
    let fixture = Fixture::new();
    let driver = fixture.driver("http://127.0.0.1:1/v1/models");
    let missing = fixture
        .create(
            &driver,
            "codex",
            json!({ "binaryPath": fixture.root.join("nowhere").display().to_string() }),
        )
        .await;
    let row = missing.snapshot().refresh().await;
    assert_eq!(row["installed"], false);
    assert!(
        row["message"]
            .as_str()
            .unwrap()
            .ends_with("Make sure the configured executable exists and can be run.")
    );

    fixture.answer(
        "account/read",
        json!({ "account": null, "requiresOpenaiAuth": true }),
    );
    let home = fixture.root.join("signed-out");
    let codex = fixture.codex.display().to_string();
    let signed_out = fixture
        .create(
            &driver,
            "work",
            json!({ "binaryPath": codex, "homePath": home.display().to_string() }),
        )
        .await;
    let row = signed_out.snapshot().refresh().await;
    assert_eq!(row["status"], "error");
    assert_eq!(row["auth"], json!({ "status": "unauthenticated" }));
    assert_eq!(
        row["message"],
        format!(
            "Codex CLI is not authenticated. Run `codex login` with CODEX_HOME set to \"{}\" and try again.",
            home.display()
        )
    );
}

#[test]
fn a_sessions_reading_keeps_what_it_does_not_carry() {
    let mut row = json!({
        "auth": { "status": "authenticated", "type": "chatgpt", "email": "me@example.test",
                  "label": "ChatGPT Plus Subscription", "workspaceId": "ws-1" },
        "usageLimits": { "checkedAt": "a", "windows": [], "resetCredits": { "availableCount": 1 } },
    });
    let patch = json!({
        "auth": { "status": "authenticated", "type": "chatgpt", "email": "me@example.test" },
        "usageLimits": { "checkedAt": "b", "windows": [{ "id": "primary" }] },
    });
    assert!(apply_account_patch(&mut row, &patch));
    assert_eq!(row["auth"]["label"], "ChatGPT Plus Subscription");
    assert_eq!(row["usageLimits"]["resetCredits"]["availableCount"], 1);
    assert!(!apply_account_patch(
        &mut row,
        &json!({ "auth": patch["auth"].clone() })
    ));

    let other = json!({ "auth": { "status": "authenticated", "type": "apiKey" } });
    assert!(apply_account_patch(&mut row, &other));
    assert_eq!(row["auth"], other["auth"]);
    assert!(row.get("usageLimits").is_none());

    let mut managed = json!({ "auth": { "subscriptionSharing": true } });
    assert!(!apply_account_patch(&mut managed, &patch));
}

#[tokio::test]
async fn a_managed_check_says_what_is_missing_before_it_probes() {
    let fixture = Fixture::new();
    let driver = fixture.driver("http://127.0.0.1:1/v1/models");
    // No Codex on PATH and none installed.
    let no_codex = Fixture::new();
    std::fs::remove_file(&no_codex.codex).unwrap();
    let not_installed = no_codex
        .create(
            &no_codex.driver("http://127.0.0.1:1"),
            "work",
            json!({ "setupMode": "managed" }),
        )
        .await;
    let row = not_installed.snapshot().refresh().await;
    assert_eq!(row["installed"], false);
    assert_eq!(row["message"], "Set up Codex to get started.");
    assert_eq!(row["setup"]["canAuthenticate"], true);

    let instance = fixture
        .create(&driver, "work", json!({ "setupMode": "managed" }))
        .await;
    let row = instance.snapshot().refresh().await;
    assert_eq!(row["version"], "0.166.0");
    assert_eq!(row["message"], "Sign in with ChatGPT to use Codex.");
    assert_eq!(
        row["runtimePaths"]["shadowHomePath"],
        fixture.shadow_home().display().to_string()
    );

    fixture.save("work", record("openid"));
    let row = instance.snapshot().refresh().await;
    assert_eq!(
        row["message"],
        "Signed in with ChatGPT, but token sharing is disabled. Sign in again and enable token sharing, or use another provider."
    );
    assert_eq!(
        row["auth"],
        json!({ "status": "unauthenticated", "label": "ChatGPT", "email": "me@example.test" })
    );

    // Signed in, but the account's catalog cannot be read: the check fails plainly and keeps
    // the sign-in.
    fixture.save("work", record(REQUIRED_SCOPE));
    signed_in(&fixture);
    let row = instance.snapshot().refresh().await;
    assert_eq!(
        row["message"],
        "Could not check Codex right now. Retry, or reconnect in provider settings."
    );
    assert_eq!(row["auth"]["status"], "authenticated");
    assert_eq!(row["auth"]["subscriptionSharing"], true);
    assert_eq!(row["usageLimits"]["unavailable"]["reason"], "unsupported");
}

#[tokio::test]
async fn a_managed_check_lists_the_accounts_chatgpt_catalog() {
    let fixture = Fixture::new();
    signed_in(&fixture);
    fixture.save("work", record(REQUIRED_SCOPE));
    let url = serve(json!({ "models": [
        { "slug": "gpt-6-astra", "display_name": "GPT-6 Astra", "visibility": "list" },
        { "slug": "hidden", "display_name": "Hidden", "visibility": "hide" },
    ] }));
    let driver = fixture.driver(&url);
    let instance = fixture
        .create(&driver, "work", json!({ "setupMode": "managed" }))
        .await;
    let row = instance.snapshot().refresh().await;
    assert_eq!(row["status"], "ready", "{row:#}");
    assert_eq!(row["models"].as_array().unwrap().len(), 1);
    assert_eq!(row["models"][0]["name"], "GPT-6 Astra");
    // Subscription sharing has no service tier, and no feedback to OpenAI.
    let descriptors = row["models"][0]["capabilities"]["optionDescriptors"]
        .as_array()
        .unwrap();
    assert!(
        descriptors
            .iter()
            .all(|descriptor| descriptor["id"] != "serviceTier")
    );
    assert!(
        row["slashCommands"]
            .as_array()
            .unwrap()
            .iter()
            .all(|command| command["name"] != "feedback")
    );
    assert_eq!(row["auth"]["profileId"], "oaiapp_fixture");
    assert_eq!(
        row["usageLimits"]["externalUsage"]["url"],
        "https://chatgpt.com/#settings/Usage"
    );
    // The probe ran on the token-sharing provider, in the instance's own shadow home.
    let args = fixture.log("args.log");
    assert!(args.contains("model_provider=\"openai_token_sharing\""));
    let home = format!("CODEX_HOME={}", fixture.shadow_home().display());
    assert!(fixture.log("env.log").contains(&home));

    let codex = codex_instance(&instance).unwrap();
    let spawn = codex.prepare_managed("codex-1").await.unwrap();
    assert_eq!(PathBuf::from(&spawn.command), fixture.codex);
    assert_eq!(spawn.args[0], "app-server");
    assert_eq!(
        codex.prepare_managed("codex-1").await.unwrap_err(),
        "Invalid managed Codex lease."
    );
    codex.release_managed("codex-1");
    assert_eq!(
        codex.prepare_existing().await.unwrap_err(),
        "This Codex instance is managed."
    );
}

/// A home of the server's own links its skills to the user's, so a change is made there.
#[tokio::test]
async fn an_instances_global_skills_are_in_the_users_home() {
    let fixture = Fixture::new();
    let driver = fixture.driver("http://127.0.0.1:1");
    let home = fixture.root.join("home");
    let agents = home.join(".agents").join("skills");
    let shared = fixture.root.join("codex-home");
    for (config, first) in [
        (json!({}), home.join(".codex")),
        (
            json!({ "homePath": shared.display().to_string() }),
            shared.clone(),
        ),
        (json!({ "setupMode": "managed" }), home.join(".codex")),
    ] {
        let instance = fixture.create(&driver, "work", config).await;
        assert_eq!(
            instance.skill_folders(),
            [first.join("skills"), agents.clone()]
        );
        instance.close();
    }
}

#[tokio::test]
async fn a_sign_in_change_stops_the_managed_app_servers() {
    let fixture = Fixture::new();
    signed_in(&fixture);
    // Without a refresh token there is nothing to revoke, so the sign-out stays on this Mac.
    fixture.save(
        "work",
        Record {
            refresh_token: None,
            ..record(REQUIRED_SCOPE)
        },
    );
    let driver = fixture.driver("http://127.0.0.1:1/v1/models");
    let stopped = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = stopped.clone();
    driver.stop_managed_processes_with(Arc::new(move |id| {
        seen.lock().unwrap().push(id);
        Box::pin(async {})
    }));
    let instance = fixture
        .create(&driver, "work", json!({ "setupMode": "managed" }))
        .await;
    let codex = codex_instance(&instance).unwrap();
    codex.prepare_managed("codex-1").await.unwrap();
    assert!(stopped.lock().unwrap().is_empty());

    let flow = instance.auth().unwrap();
    let state = flow.logout(Box::pin(async { Ok(()) })).await.unwrap();
    assert_eq!(state["message"], "Signed out.");
    assert_eq!(*stopped.lock().unwrap(), ["work"]);
    assert_eq!(
        codex.prepare_managed("codex-2").await.unwrap_err(),
        "Sign in with ChatGPT to use managed Codex."
    );
}

#[tokio::test]
async fn a_login_outside_tern_and_a_redeemed_reset_show_on_the_row() {
    let fixture = Fixture::new();
    signed_in(&fixture);
    let home = fixture.root.join("codex-home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("models_cache.json"),
        json!({ "fetched_at": "2099-01-01T00:00:00Z" }).to_string(),
    )
    .unwrap();
    let driver = fixture.driver("http://127.0.0.1:1/v1/models");
    let codex = fixture.codex.display().to_string();
    let instance = fixture
        .create(
            &driver,
            "codex",
            json!({ "binaryPath": codex, "homePath": home.display().to_string() }),
        )
        .await;
    assert_eq!(instance.snapshot().refresh().await["status"], "ready");

    fixture.answer(
        "account/rateLimitResetCredit/consume",
        json!({ "outcome": "noCredit" }),
    );
    let codex_instance = codex_instance(&instance).unwrap();
    assert_eq!(
        codex_instance.consume_reset_credit().await.unwrap(),
        json!({ "outcome": "noCredit" })
    );

    // `codex logout` in a terminal rewrites auth.json: the row follows.
    fixture.answer(
        "account/read",
        json!({ "account": null, "requiresOpenaiAuth": true }),
    );
    std::fs::write(home.join("auth.json"), "{}").unwrap();
    let signed_out = async {
        let mut changes = instance.snapshot().subscribe();
        while changes.borrow_and_update()["auth"]["status"] != "unauthenticated" {
            changes.changed().await.unwrap();
        }
    };
    tokio::time::timeout(PATIENCE, signed_out)
        .await
        .unwrap_or_else(|_| panic!("still signed in: {:#}", instance.snapshot().get()));
    instance.close();
}

#[tokio::test]
async fn managed_installation_belongs_to_managed_instances() {
    let fixture = Fixture::new();
    let driver = fixture.driver("http://127.0.0.1:1/v1/models");
    let installer = driver.installer(&fixture.host);
    assert_eq!(
        installer.admit(&json!({})).unwrap_err(),
        "Choose managed setup to install Codex in tern."
    );
    assert!(installer.admit(&json!({ "setupMode": "managed" })).is_ok());
    assert!(!installer.custom_executable(&json!({ "binaryPath": " codex " })));
    assert!(installer.custom_executable(&json!({ "binaryPath": "/opt/codex" })));
    // A supported Codex on PATH is adopted instead of downloading one.
    let started = installer.start().await.unwrap();
    assert_eq!(started["source"], "local");
    assert_eq!(started["phase"], "succeeded");
    assert_eq!(started["installedVersion"], "0.166.0");
    assert_eq!(installer.state()["source"], "local");
}

#[test]
fn installer_publishes_coupled_services_only_after_initialization() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut fixture = Fixture::new();
    let driver = fixture.driver("http://127.0.0.1:1/models");
    assert!(driver.installs().is_none());

    let host = Arc::get_mut(&mut fixture.host).unwrap();
    let environment = host.environment.clone();
    let weak = Arc::downgrade(&driver);
    let reads = Arc::new(AtomicUsize::new(0));
    let environment_reads = reads.clone();
    host.environment = Arc::new(move || {
        environment_reads.fetch_add(1, Ordering::Relaxed);
        assert!(
            weak.upgrade().unwrap().installs().is_none(),
            "installs became visible before the managed runtime was initialized"
        );
        environment()
    });

    driver.installer(&fixture.host);
    let first = driver.installs().unwrap();
    assert!(reads.load(Ordering::Relaxed) > 0);
    let initialized_reads = reads.load(Ordering::Relaxed);
    driver.installer(&fixture.host);
    assert!(Arc::ptr_eq(&first, &driver.installs().unwrap()));
    assert_eq!(reads.load(Ordering::Relaxed), initialized_reads);
}

mod selection;

#[tokio::test]
async fn shadow_configuration_is_an_exact_server_owned_mode() {
    let fixture = Fixture::new();
    let driver = fixture.driver("http://127.0.0.1:1");
    assert!(driver.check_config(&json!({"setupMode":"shadow"})).is_ok());
    for field in ["homePath", "shadowHomePath", "binaryPath", "launchArgs"] {
        assert!(
            driver
                .check_config(&json!({"setupMode":"shadow",field:"override"}))
                .is_err()
        );
    }
}

#[tokio::test]
async fn shadow_requires_a_server_row_and_never_uses_a_personal_launch() {
    let fixture = Fixture::new();
    let driver = fixture.driver("http://127.0.0.1:1");
    let config = json!({"setupMode":"shadow"});
    let unowned = CreateInput {
        instance_id: "personal".into(),
        display_name: None,
        accent_color: None,
        environment: json!([]),
        enabled: true,
        usage_access: UsageAccess::new(false),
        config: config.clone(),
        host: fixture.host.clone(),
    };
    assert!(driver.create(unowned).await.is_err());
    let id = fixture
        .host
        .settings
        .create_codex_shadow("Work", "00000000-0000-4000-8000-000000000001")
        .await
        .unwrap();
    let instance = fixture.create(&driver, &id, config).await;
    let codex = codex_instance(&instance).unwrap();
    assert!(instance.auth().is_none());
    assert!(codex.prepare_existing().await.is_err());
    assert!(codex.prepare_managed("lease").await.is_err());
    assert!(codex.text_generation(&json!({})).await.is_err());
    assert!(instance.skill_folders().is_empty());
    let row = instance.snapshot().refresh().await;
    assert_eq!(row["status"], "error");
    assert_eq!(
        row["continuation"]["groupKey"],
        format!("codex:shadow:{id}")
    );
    assert!(
        !row.to_string()
            .contains(&fixture.root.display().to_string())
    );
    assert!(fixture.log("args.log").is_empty());
    instance.close();
}
