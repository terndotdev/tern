use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use tern_server_claude::pipe::fake::FakeSdk;
use tern_server_claude::pipe::{Probe as SdkProbe, SdkError};

use super::*;
use crate::testing::PATIENCE;

#[test]
fn a_usage_read_lists_windows_spend_and_the_overage_bucket() {
    let response = json!({ "rate_limits_available": true, "rate_limits": {
        "five_hour": { "utilization": 12.5, "resets_at": "2099-01-01T00:00:00Z" },
        "seven_day": { "utilization": 140, "resets_at": null },
        "model_scoped": [
            { "display_name": "Opus 5.5", "utilization": 80, "resets_at": "2099-01-02T00:00:00Z" },
            { "display_name": "Sonnet", "utilization": null },
        ],
        "extra_usage": { "is_enabled": true, "used_credits": 25, "monthly_limit": 100 },
    } });
    let (limits, names) = usage::limits(&response, "2026-12-10T00:00:00.000Z");
    assert_eq!(
        limits,
        json!({ "checkedAt": "2026-12-10T00:00:00.000Z", "windows": [
            { "id": "five_hour", "kind": "session", "label": "Session", "windowDurationMins": 300,
              "usedPercent": 12.5, "resetsAt": "2099-01-01T00:00:00.000Z" },
            { "id": "seven_day", "kind": "weekly", "label": "Weekly", "windowDurationMins": 10080,
              "usedPercent": 100 },
            { "id": "seven_day_opus_5_5", "kind": "weekly", "label": "Weekly · Opus 5.5",
              "windowDurationMins": 10080, "usedPercent": 80, "resetsAt": "2099-01-02T00:00:00.000Z" },
            { "id": "monthly_spend", "kind": "monthly", "label": "Monthly spend", "usedPercent": 25 },
        ] })
    );
    assert_eq!(names.overage_included.as_deref(), Some("Opus 5.5"));

    let capped = json!({ "rate_limits_available": true, "rate_limits": {
        "extra_usage": { "is_enabled": true, "monthly_limit": 0, "utilization": 3 },
    } });
    let (limits, _) = usage::limits(&capped, "t");
    assert_eq!(limits["zeroSpendCap"], true);
    assert_eq!(limits["windows"][0]["usedPercent"], 3);

    let reason = |response: Value| usage::limits(&response, "t").0["unavailable"]["reason"].clone();
    assert_eq!(reason(json!({})), "unsupported");
    assert_eq!(
        reason(json!({ "rate_limits_available": true })),
        "probeFailed"
    );
}

#[test]
fn the_auth_label_names_the_way_in_and_the_plan() {
    let label = status::subscription_auth_label;
    assert_eq!(label("max"), "Claude Max Subscription");
    assert_eq!(
        label("claude_max20x_subscription"),
        "Claude Ultra Subscription"
    );
    assert_eq!(label("claude_enterprise"), "Claude Enterprise Subscription");
    assert_eq!(label("some new-plan"), "Claude Some New Plan Subscription");

    let metadata = |capabilities: Capabilities, endpoint: Option<&str>| {
        Value::Object(status::auth_metadata(&capabilities, endpoint))
    };
    let plan = Capabilities {
        subscription_type: Some("pro".into()),
        ..Capabilities::default()
    };
    assert_eq!(
        metadata(plan.clone(), None),
        json!({ "type": "pro", "label": "Claude Pro Subscription" })
    );
    let key = Capabilities {
        token_source: Some("ANTHROPIC_API_KEY".into()),
        ..plan.clone()
    };
    assert_eq!(metadata(key, None)["type"], "apiKey");
    let endpoint = status::custom_endpoint(Some(" https://proxy.example.com/v1 "));
    assert_eq!(
        metadata(plan.clone(), endpoint.as_deref()),
        json!({ "type": "customEndpoint", "label": "Custom API endpoint", "endpoint": "https://proxy.example.com" })
    );
    assert_eq!(
        status::custom_endpoint(Some("https://api.anthropic.com")),
        None
    );
    let bedrock = Capabilities {
        api_provider: Some("bedrock".into()),
        token_source: Some("none".into()),
        ..Capabilities::default()
    };
    assert_eq!(
        metadata(bedrock.clone(), endpoint.as_deref())["type"],
        "bedrock"
    );

    // Only a token source of `none` with nothing else says the CLI is signed out.
    assert!(status::signed_in(&Capabilities::default()));
    assert!(status::signed_in(&bedrock));
    let none = Capabilities {
        token_source: Some("none".into()),
        ..Capabilities::default()
    };
    assert!(!status::signed_in(&none));
    assert!(status::signed_in(&Capabilities {
        email: Some("me@example.com".into()),
        ..none
    }));
}

#[test]
fn models_follow_the_cli_version_its_reports_and_its_effort_caps() {
    let dir = tempfile::tempdir().unwrap();
    let host = crate::testing::host(dir.path(), &json!({})).unwrap();
    let catalog = models::resolve(&host.manifest);
    assert!(catalog.models_for_version(None).iter().all(|model| {
        let slug = model["slug"].as_str().unwrap();
        catalog
            .models
            .iter()
            .any(|entry| entry.model["slug"] == slug && entry.min_version.is_none())
    }));
    assert!(catalog.update_required(None).is_empty());
    assert_eq!(
        catalog.upgrade_message(None).unwrap(),
        "Claude Code the installed version is too old for Claude Opus 4.7. Upgrade to v2.1.111 or newer to access it."
    );

    // Ultracode becomes a toggle beside the effort it ran at.
    let opus = &catalog.models[0].model;
    let descriptors = opus["capabilities"]["optionDescriptors"]
        .as_array()
        .unwrap();
    assert_eq!(
        descriptors[1],
        json!({ "id": "ultracode", "label": "Ultracode", "type": "boolean" })
    );
    assert!(
        !descriptors[0]["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|option| option["id"] == "ultracode")
    );

    let custom =
        models::custom_models(&json!([" gateway-x ", { "slug": "gateway-x" }, { "slug": "" }]));
    assert_eq!(custom.len(), 1);
    let reported = [
        json!({ "value": "opus", "displayName": "Opus", "resolvedModel": "claude-opus-5-5" }),
        json!({ "value": "gateway-x", "displayName": "X" }),
        json!({ "value": "gateway-y", "displayName": " ", "supportsEffort": true, "supportedEffortLevels": ["low", "max"] }),
    ];
    let found = models::reported_models(&catalog, &custom, Some(&reported));
    assert!(found.has_non_catalog_models);
    assert_eq!(found.models.len(), 1);
    assert_eq!(found.models[0]["name"], "gateway-y");
    assert_eq!(
        found.models[0]["capabilities"]["optionDescriptors"][0]["options"][2],
        json!({ "id": "max", "label": "Max" })
    );

    let caps = models::effort_caps(&json!({ "sources": [
        { "settings": { "maxEffortLevel": "max" } },
        { "settings": { "modelSettings": { "opus": { "maxEffortLevel": "high" } } } },
    ] }))
    .unwrap();
    let capped = models::cap_effort(&catalog, vec![opus.clone()], &caps);
    let labels: Vec<&str> = capped[0]["capabilities"]["optionDescriptors"][0]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["label"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        [
            "Low",
            "Medium",
            "High",
            "Extra High (capped to High)",
            "Max (capped to High)",
            "Ultrathink"
        ]
    );
}

/// A host on a scratch folder whose agents start with a scratch `HOME`.
pub(super) struct Scratch {
    pub dir: tempfile::TempDir,
    pub host: Arc<Host>,
    pub sdk: FakeSdk,
    pub homes: Arc<Homes>,
}

pub(super) fn scratch() -> Scratch {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let base = Arc::into_inner(crate::testing::host(dir.path(), &json!({})).unwrap()).unwrap();
    let home = home.display().to_string();
    let host = Arc::new(Host {
        environment: Arc::new(move || {
            HashMap::from([
                ("HOME".to_owned(), home.clone()),
                ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ])
        }),
        ..base
    });
    Scratch {
        dir,
        host,
        sdk: FakeSdk::new(),
        homes: Arc::default(),
    }
}

impl Scratch {
    /// A `claude` that writes `says` and exits with `code`: a script, as npm's launcher is.
    fn cli(&self, says: &str, code: i32) -> String {
        let (name, script) = if cfg!(windows) {
            let script = format!("@echo {says}\r\n@exit /B {code}\r\n");
            ("claude.cmd", script)
        } else {
            ("claude", format!("#!/bin/sh\necho '{says}'; exit {code}\n"))
        };
        let path = self.dir.path().join(name);
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path.display().to_string()
    }

    fn released(&self) -> String {
        self.cli("2.1.281 (Claude Code)", 0)
    }

    pub async fn instance(&self, config: Value) -> Arc<dyn Instance> {
        let input = CreateInput {
            instance_id: "claudeAgent".into(),
            display_name: None,
            accent_color: None,
            environment: json!([]),
            enabled: config["enabled"] != false,
            usage_access: UsageAccess::new(false),
            config,
            host: self.host.clone(),
        };
        let driver = ClaudeDriver::new(Arc::new(self.sdk.clone()), self.homes.clone());
        driver.create(input).await.unwrap()
    }
}

pub(super) fn answer(account: Value, used: f64) -> Value {
    json!({
        "init": { "commands": [], "models": [{ "value": "default", "displayName": "Default" }], "account": account },
        "usage": { "ok": { "rate_limits_available": true, "rate_limits": {
            "five_hour": { "utilization": used, "resets_at": "2099-01-01T00:00:00Z" },
        } } },
        "settings": { "ok": { "effective": {} } },
    })
}

fn slugs(models: &Value) -> Vec<&str> {
    models
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["slug"].as_str().unwrap())
        .collect()
}

fn used(snapshot: &Value) -> Option<f64> {
    snapshot["usageLimits"]["windows"][0]["usedPercent"].as_f64()
}

#[tokio::test]
async fn a_check_says_why_the_cli_does_not_run() {
    let scratch = scratch();
    let missing = scratch.dir.path().join("nowhere/claude");
    let snapshot = scratch
        .instance(json!({ "binaryPath": missing }))
        .await
        .snapshot()
        .refresh()
        .await;
    assert_eq!(snapshot["status"], "error");
    assert_eq!(snapshot["installed"], false);
    assert_eq!(
        snapshot["message"],
        "Claude Agent CLI (`claude`) was not found on PATH."
    );

    let failing = scratch.cli("v9.9.9", 3);
    let snapshot = scratch
        .instance(json!({ "binaryPath": failing }))
        .await
        .snapshot()
        .refresh()
        .await;
    assert_eq!(
        (&snapshot["installed"], &snapshot["version"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!(
        snapshot["message"],
        "Claude Agent CLI is installed but failed to run."
    );

    let off = scratch.instance(json!({ "enabled": false })).await;
    assert_eq!(off.snapshot().get()["status"], "disabled");
    let snapshot = off.snapshot().refresh().await;
    assert_eq!(snapshot["message"], "Claude is disabled in tern settings.");
    assert!(scratch.sdk.probes().unwrap().is_empty());
}

#[tokio::test]
async fn a_ready_check_gates_models_by_version_and_reads_the_limits() {
    let scratch = scratch();
    scratch
        .sdk
        .answer_probes(|_| Ok(answer(json!({}), 42.0)))
        .unwrap();
    let config = json!({
        "binaryPath": scratch.released(),
        "customModels": ["my-model", { "slug": "claude-opus-5-5", "name": "Opus Mine" }],
    });
    let snapshot = scratch.instance(config).await.snapshot().refresh().await;
    assert_eq!(snapshot["status"], "ready");
    assert_eq!(snapshot["version"], "2.1.281");
    assert_eq!(snapshot["auth"], json!({ "status": "authenticated" }));
    let listed = slugs(&snapshot["models"]);
    assert!(listed.contains(&"claude-opus-5-5") && listed.contains(&"my-model"));
    assert!(!listed.contains(&"claude-sonnet-5-5"));
    assert_eq!(snapshot["models"][0]["name"], "Opus Mine");
    assert_eq!(
        slugs(&snapshot["updateRequiredModels"]),
        ["claude-sonnet-5-5", "claude-fable-5-2", "claude-haiku-5-5"]
    );
    assert_eq!(
        snapshot["message"],
        "Claude Code v2.1.281 is too old for Claude Sonnet 5.5. Upgrade to v2.1.284 or newer to access it."
    );
    assert_eq!(snapshot["modelsIncomplete"], true);
    assert_eq!(snapshot["slashCommands"], json!([probe::compact()]));
    assert_eq!(used(&snapshot), Some(42.0));
    assert_eq!(
        snapshot["continuation"]["groupKey"]
            .as_str()
            .map(|key| key.starts_with("claude:home:")),
        Some(true)
    );

    let probes: Vec<SdkProbe> = scratch.sdk.probes().unwrap();
    assert_eq!(probes.len(), 1);
    assert!(probes[0].usage && probes[0].settings);
    let state = scratch.host.state_dir.display().to_string();
    assert_eq!(probes[0].options["cwd"], json!(state));
    assert_eq!(probes[0].options["env"]["MISE_OFFLINE"], "1");
}

/// Checked every minute, Claude showed limits that were up to five minutes old.
#[tokio::test]
async fn what_a_check_read_is_kept_no_longer_than_until_the_next_one() {
    let scratch = scratch();
    let sdk = &scratch.sdk;
    sdk.answer_probes(|_| Ok(answer(json!({}), 42.0))).unwrap();
    let config = json!({ "binaryPath": scratch.released() });
    let instance = scratch.instance(config).await;
    for _ in 0..2 {
        instance.snapshot().refresh().await;
    }
    assert_eq!(sdk.probes().unwrap().len(), 1);
    // The user sets less time between the checks, which holds for what was read before too.
    let every = Duration::from_millis(1);
    scratch.host.check_every.set(every).unwrap();
    for read in [2, 3] {
        tokio::time::sleep(every).await;
        instance.snapshot().refresh().await;
        assert_eq!(sdk.probes().unwrap().len(), read);
    }
}

/// Anthropic may refuse a read, the sooner the more often it is asked.
#[tokio::test]
async fn limits_stay_while_reading_them_again_is_refused() {
    let scratch = scratch();
    let refused = Arc::new(Mutex::new(false));
    let script = refused.clone();
    scratch
        .sdk
        .answer_probes(move |_| {
            let mut answer = answer(json!({}), 42.0);
            if *lock(&script) {
                answer["usage"] = json!({ "error": "429 rate_limit_error" });
            }
            Ok(answer)
        })
        .unwrap();
    let every = Duration::from_millis(1);
    scratch.host.check_every.set(every).unwrap();
    let config = json!({ "binaryPath": scratch.released() });
    let instance = scratch.instance(config).await;
    let read = instance.snapshot().refresh().await["usageLimits"].clone();
    *lock(&refused) = true;
    for _ in 0..3 {
        tokio::time::sleep(every).await;
        let snapshot = instance.snapshot().refresh().await;
        assert_eq!(snapshot["status"], "ready");
        assert_eq!(snapshot["usageLimits"], read);
    }
    assert_eq!(scratch.sdk.probes().unwrap().len(), 4);
}

#[tokio::test]
async fn a_signed_out_or_failed_probe_says_what_to_do() {
    let scratch = scratch();
    let account = Arc::new(Mutex::new(Some(json!({ "tokenSource": "none" }))));
    let script = account.clone();
    scratch
        .sdk
        .answer_probes(move |_| match lock(&script).clone() {
            Some(account) => Ok(answer(account, 0.0)),
            None => Err(SdkError::Closed),
        })
        .unwrap();
    let binary = scratch.released();
    let snapshot = scratch
        .instance(json!({ "binaryPath": binary }))
        .await
        .snapshot()
        .refresh()
        .await;
    assert_eq!(
        (&snapshot["status"], &snapshot["auth"]["status"]),
        (&json!("error"), &json!("unauthenticated"))
    );
    assert_eq!(
        snapshot["message"],
        "Claude Code is not authenticated. Run `claude auth login` and try again."
    );
    assert!(snapshot.get("usageLimits").is_none());

    let home = scratch.dir.path().join("work-claude").display().to_string();
    let instance = scratch
        .instance(json!({ "binaryPath": binary, "homePath": home }))
        .await;
    let snapshot = instance.snapshot().refresh().await;
    let state = scratch.host.state_dir.display();
    assert_eq!(
        snapshot["message"],
        format!(
            "Claude could not authenticate. For subscription login, run `claude auth login` on this environment's machine from \"{state}\", with CLAUDE_CONFIG_DIR set to \"{home}\", then start a new thread. For API-key authentication, check this instance's configured credentials."
        )
    );

    // A failed probe stands in the last answer once; the next failure shows.
    *lock(&account) = None;
    let snapshot = instance.snapshot().refresh().await;
    assert_eq!(snapshot["auth"]["status"], "unauthenticated");
    let snapshot = instance.snapshot().refresh().await;
    assert_eq!(snapshot["status"], "warning");
    assert_eq!(
        snapshot["message"],
        "Claude Agent CLI failed while checking account status."
    );
}

#[tokio::test]
async fn without_the_sdk_a_check_says_to_install_it_and_nothing_stands_in() {
    let scratch = scratch();
    let installed = Arc::new(Mutex::new(true));
    let script = installed.clone();
    scratch
        .sdk
        .answer_probes(move |_| {
            if *lock(&script) {
                Ok(answer(json!({}), 0.0))
            } else {
                Err(SdkError::Missing)
            }
        })
        .unwrap();
    let binary = scratch.released();
    let instance = scratch.instance(json!({ "binaryPath": binary })).await;
    let snapshot = instance.snapshot().refresh().await;
    assert_eq!(snapshot["status"], "ready");
    assert_eq!(snapshot["setup"]["canInstall"], true);

    // The SDK removed, which drops what the instance kept: the answer before it is not shown
    // in its place.
    *lock(&installed) = false;
    instance.invalidate_caches().await;
    let snapshot = instance.snapshot().refresh().await;
    assert_eq!(snapshot["status"], "error");
    assert_eq!(
        snapshot["message"],
        tern_server_claude::pipe::SDK_MISSING_MESSAGE
    );
    assert_eq!(snapshot["setup"]["canInstall"], true);
}

fn sign_in(home: &Path, account: &str) {
    let config = json!({ "numStartups": 3, "oauthAccount": { "accountUuid": account, "organizationUuid": "org" } });
    std::fs::write(home.join(".claude.json"), config.to_string()).unwrap();
}

#[tokio::test]
async fn limits_read_for_the_account_before_a_sign_in_change_are_never_shown() {
    let scratch = scratch();
    let home = scratch.dir.path().join("claude-home");
    std::fs::create_dir_all(&home).unwrap();
    sign_in(&home, "a");
    let calls = Arc::new(AtomicUsize::new(0));
    let (script_calls, script_home) = (calls.clone(), home.clone());
    // Claude answers for the account signed in when the probe starts; the second and fourth
    // probes see the user switch accounts while they run.
    scratch
        .sdk
        .answer_probes(move |_| {
            let call = script_calls.fetch_add(1, Ordering::SeqCst) + 1;
            let used = match call {
                1 => 10.0,
                2 | 4 => {
                    sign_in(&script_home, if call == 2 { "b" } else { "c" });
                    33.0
                }
                _ => 70.0 + call as f64,
            };
            Ok(answer(json!({}), used))
        })
        .unwrap();
    let config =
        json!({ "binaryPath": scratch.released(), "homePath": home.display().to_string() });
    let instance = scratch.instance(config).await;
    let snapshot = instance.snapshot();
    assert_eq!(used(&snapshot.refresh().await), Some(10.0));

    // A full check probes again rather than show what it read for the old account.
    instance.invalidate_caches().await;
    assert_eq!(used(&snapshot.refresh().await), Some(73.0));

    // A usage read drops its answer and the limits shown, and the check it queues reads the
    // new account's.
    snapshot.refresh_usage().await;
    assert_eq!(used(&snapshot.get()), None);
    let fresh = tokio::time::timeout(PATIENCE, async {
        let mut changes = snapshot.subscribe();
        loop {
            if let Some(used) = used(&changes.borrow_and_update()) {
                return used;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!(fresh, 75.0);
}

#[test]
fn the_sign_in_watch_counts_only_account_changes() {
    let dir = tempfile::tempdir().unwrap();
    sign_in(dir.path(), "a");
    let path = account::config_path(Some(&dir.path().display().to_string()), "/none");
    let watch = SignInWatch::new(path.clone());
    std::fs::write(
        &path,
        json!({ "numStartups": 30, "oauthAccount": { "accountUuid": "a", "organizationUuid": "org" } })
            .to_string(),
    )
    .unwrap();
    assert!(!watch.look());
    // The CLI writes the file in place; a half-written one keeps what was seen.
    std::fs::write(&path, "{ \"oauthAccount\": ").unwrap();
    assert!(!watch.look());
    sign_in(dir.path(), "b");
    assert!(watch.look());
    assert_eq!(watch.generation(), 1);
    std::fs::write(&path, "{}").unwrap();
    assert!(watch.look());
    std::fs::remove_file(&path).unwrap();
    assert!(!watch.look());
    assert_eq!(watch.generation(), 2);
}

#[tokio::test]
async fn the_adapter_reads_the_scoped_catalog_and_the_bucket_names_a_check_recorded() {
    let scratch = scratch();
    scratch
        .sdk
        .answer_probes(|_| {
            let mut answer = answer(json!({ "subscriptionType": "max" }), 5.0);
            answer["usage"]["ok"]["rate_limits"]["model_scoped"] =
                json!([{ "display_name": "Opus 5.5", "utilization": 1 }]);
            Ok(answer)
        })
        .unwrap();
    let config = json!({
        "binaryPath": scratch.released(),
        "customModels": [{ "slug": "opus", "name": "Mine", "capabilities": { "optionDescriptors": [] } }],
    });
    let instance = scratch.instance(config).await;
    instance.snapshot().refresh().await;
    let claude = instance.as_any().downcast_ref::<ClaudeInstance>().unwrap();
    assert_eq!(
        claude.scoped_limit_names().overage_included.as_deref(),
        Some("Opus 5.5")
    );
    let catalog = claude.model_catalog();
    assert_eq!(catalog.model(Some("opus")).unwrap().model.slug, "opus");
    assert!(
        catalog
            .model(Some("claude-opus-5-5"))
            .unwrap()
            .runtime
            .effort_map
            .is_some()
    );

    claude.apply_usage_limits(&json!({
        "windows": [{ "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 60 }],
        "checkedAt": "2099-01-01T00:00:00.000Z",
    }));
    let windows = instance.snapshot().get()["usageLimits"]["windows"].clone();
    assert_eq!(windows[0]["usedPercent"], 60);
    assert_eq!(windows[0]["windowDurationMins"], 300);
}
