use std::sync::atomic::Ordering;

use serde_json::json;

use super::*;
use crate::testing::{FakeDriver, host, ready};

async fn until(registry: &Registry, test: impl Fn(&Value) -> bool) -> Value {
    let mut changes = registry.changes();
    loop {
        let current = changes.borrow_and_update().clone();
        if test(&current) {
            return current;
        }
        tokio::time::timeout(std::time::Duration::from_secs(10), changes.changed())
            .await
            .expect("the list changed in time")
            .unwrap();
    }
}

fn row<'a>(list: &'a Value, id: &str) -> Option<&'a Value> {
    list.as_array()?.iter().find(|row| row["instanceId"] == id)
}

#[tokio::test]
async fn the_last_status_stands_in_until_the_first_check() {
    let dir = tempfile::tempdir().unwrap();
    let mut cached = ready("fake", "fake", "before");
    cached["status"] = json!("ready");
    cache::write(&dir.path().join("caches"), &cached);
    let (release, released) = tokio::sync::oneshot::channel::<()>();
    let released = std::sync::Mutex::new(Some(released));
    let driver = FakeDriver::new("fake", move |id, _| {
        if let Some(released) = released.lock().unwrap().take() {
            let _ = futures_util::FutureExt::now_or_never(released);
        }
        ready("fake", id, "after")
    });
    drop(release);
    let registry = Registry::new(
        host(dir.path(), &json!({})).unwrap(),
        vec![Arc::new(driver)],
    );
    registry.start().await;
    let list = until(&registry, |list| row(list, "fake").is_some()).await;
    let first = row(&list, "fake").unwrap()["checkedAt"].clone();
    assert!(first == "before" || first == "after");
    until(&registry, |list| {
        row(list, "fake").is_some_and(|row| row["checkedAt"] == "after")
    })
    .await;
    registry.close();
}

#[tokio::test]
async fn an_instance_of_a_driver_tern_does_not_run_is_listed_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let settings =
        json!({ "providerInstances": { "cursor": { "driver": "cursor", "enabled": true } } });
    let driver = FakeDriver::new("fake", |id, _| ready("fake", id, "t"));
    let registry = Registry::new(host(dir.path(), &settings).unwrap(), vec![Arc::new(driver)]);
    registry.start().await;
    let list = until(&registry, |list| row(list, "cursor").is_some()).await;
    let cursor = row(&list, "cursor").unwrap();
    assert_eq!(cursor["availability"], "unavailable");
    assert_eq!(
        cursor["message"],
        "Driver 'cursor' is not registered in this build."
    );
    registry.close();
}

#[tokio::test]
async fn a_rename_keeps_the_instance_and_a_new_config_builds_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let settings =
        json!({ "providerInstances": { "fake": { "driver": "fake", "displayName": "One" } } });
    let host = host(dir.path(), &settings).unwrap();
    let driver = Arc::new(FakeDriver::new("fake", |id, count| {
        ready("fake", id, &format!("t{count}"))
    }));
    let registry = Registry::new(host.clone(), vec![driver.clone()]);
    registry.start().await;
    until(&registry, |list| {
        row(list, "fake").is_some_and(|row| row["status"] == "ready")
    })
    .await;
    let renamed =
        json!({ "providerInstances": { "fake": { "driver": "fake", "displayName": "Two" } } });
    registry.reconcile(&renamed, false, &[]).await;
    let list = until(&registry, |list| {
        row(list, "fake").is_some_and(|row| row["displayName"] == "Two")
    })
    .await;
    assert_eq!(row(&list, "fake").unwrap()["status"], "ready");
    assert_eq!(driver.created.load(Ordering::SeqCst), 1);
    let reconfigured = json!({ "providerInstances": { "fake": { "driver": "fake", "config": { "binaryPath": "/x" } } } });
    registry.reconcile(&reconfigured, false, &[]).await;
    assert_eq!(driver.created.load(Ordering::SeqCst), 2);
    registry.close();
}

#[tokio::test]
async fn a_refresh_checks_every_instance_and_answers_the_list_after() {
    let dir = tempfile::tempdir().unwrap();
    let settings = json!({ "providerInstances": { "work": { "driver": "fake" } } });
    let driver = Arc::new(FakeDriver::new("fake", |id, count| {
        ready("fake", id, &format!("t{count}"))
    }));
    let registry = Registry::new(host(dir.path(), &settings).unwrap(), vec![driver.clone()]);
    registry.start().await;
    until(&registry, |list| {
        ["work", "fake"]
            .iter()
            .all(|id| row(list, id).is_some_and(|row| row["status"] == "ready"))
    })
    .await;
    let before = driver.checks_of("work").unwrap();
    let list = registry.refresh_all().await;
    assert_eq!(driver.checks_of("work").unwrap(), before + 1);
    assert_eq!(
        row(&list, "work").unwrap()["checkedAt"],
        format!("t{}", before + 1)
    );
    registry.close();
}

#[tokio::test]
async fn each_row_is_rated_against_the_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let driver = FakeDriver::new("codex", |id, _| {
        let mut row = ready("codex", id, "t");
        row["version"] = json!("0.140.0");
        row
    });
    let registry = Registry::new(
        host(dir.path(), &json!({})).unwrap(),
        vec![Arc::new(driver)],
    );
    registry.start().await;
    let list = until(&registry, |list| {
        row(list, "codex").is_some_and(|row| row["checkedAt"] == "t")
    })
    .await;
    let advisory = &row(&list, "codex").unwrap()["compatibilityAdvisory"];
    assert_eq!(advisory["status"], "broken");
    assert_eq!(advisory["recommendedRange"], ">=0.159.0");
    registry.close();
}

/// Homebrew adds its folder to the shell's profile while tern runs.
#[tokio::test]
async fn a_refresh_finds_a_cli_installed_where_the_login_shell_now_looks() {
    let dir = tempfile::tempdir().unwrap();
    let shell = Arc::new(Mutex::new("/usr/bin"));
    let seen = Arc::new(Mutex::new("/usr/bin"));
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let base = Arc::into_inner(host(dir.path(), &json!({})).unwrap()).unwrap();
    let host = Arc::new(Host {
        environment: {
            let seen = seen.clone();
            Arc::new(move || [("PATH".to_owned(), lock(&seen).to_string())].into())
        },
        reread_environment: {
            let (shell, seen, reads) = (shell.clone(), seen.clone(), reads.clone());
            Arc::new(move || {
                reads.fetch_add(1, Ordering::SeqCst);
                *lock(&seen) = *lock(&shell);
                Box::pin(async {})
            })
        },
        ..base
    });
    let found = seen.clone();
    let driver = Arc::new(FakeDriver::new("fake", move |id, _| {
        let mut row = ready("fake", id, "t");
        row["installed"] = json!(*lock(&found) == "/opt/homebrew/bin");
        row
    }));
    let registry = Registry::new(host, vec![driver.clone()]);
    registry.start().await;
    until(&registry, |list| {
        row(list, "fake").is_some_and(|row| row["checkedAt"] == "t")
    })
    .await;
    assert_eq!(reads.load(Ordering::SeqCst), 0);

    *lock(&shell) = "/opt/homebrew/bin";
    let list = registry.refresh_instance("fake").await;
    assert_eq!(row(&list, "fake").unwrap()["installed"], true);
    assert_eq!(driver.created.load(Ordering::SeqCst), 2);

    // Nothing is missing any more, so the shell is left alone.
    registry.refresh_all().await;
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    registry.close();
}

/// Anthropic's installer puts Claude Code in `~/.local/bin`, which the login shell may leave off
/// `PATH`.
#[tokio::test]
async fn a_refresh_finds_a_cli_installed_off_path_without_a_new_path() {
    let dir = tempfile::tempdir().unwrap();
    let installed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let found = installed.clone();
    let mut driver = FakeDriver::new("fake", move |id, _| {
        let mut row = ready("fake", id, "t");
        row["installed"] = json!(found.load(Ordering::SeqCst));
        row
    });
    driver.installed_off_path = installed.clone();
    let driver = Arc::new(driver);
    let registry = Registry::new(host(dir.path(), &json!({})).unwrap(), vec![driver.clone()]);
    registry.start().await;
    until(&registry, |list| {
        row(list, "fake").is_some_and(|row| row["checkedAt"] == "t")
    })
    .await;
    let list = registry.refresh_instance("fake").await;
    assert_eq!(row(&list, "fake").unwrap()["installed"], false);
    assert_eq!(driver.created.load(Ordering::SeqCst), 1);

    installed.store(true, Ordering::SeqCst);
    let list = registry.refresh_instance("fake").await;
    assert_eq!(row(&list, "fake").unwrap()["installed"], true);
    assert_eq!(driver.created.load(Ordering::SeqCst), 2);

    // Found, so it is not built again.
    registry.refresh_instance("fake").await;
    assert_eq!(driver.created.load(Ordering::SeqCst), 2);
    registry.close();
}

#[tokio::test]
async fn only_a_driver_that_receives_the_custom_skills_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let settings = json!({ "providerInstances": {
        "reader": { "driver": "reader" }, "other": { "driver": "other" },
    } });
    let mut reader = FakeDriver::new("reader", |id, _| ready("reader", id, "t"));
    reader.metadata.receives_custom_skills = true;
    let other = FakeDriver::new("other", |id, _| ready("other", id, "t"));
    let registry = Registry::new(
        host(dir.path(), &settings).unwrap(),
        vec![Arc::new(reader), Arc::new(other)],
    );
    registry.start().await;
    let list = until(&registry, |list| {
        ["reader", "other"]
            .iter()
            .all(|id| row(list, id).is_some_and(|row| row["status"] == "ready"))
    })
    .await;
    assert_eq!(row(&list, "reader").unwrap()["receivesCustomSkills"], true);
    assert!(
        row(&list, "other")
            .unwrap()
            .get("receivesCustomSkills")
            .is_none()
    );
    registry.close();
}

#[tokio::test]
async fn only_a_driver_that_runs_terns_hooks_says_it_receives_them() {
    let dir = tempfile::tempdir().unwrap();
    let settings = json!({ "providerInstances": {
        "codex": { "driver": "codex" }, "other": { "driver": "other" },
    } });
    let codex = FakeDriver::new("codex", |id, _| ready("codex", id, "t"));
    let other = FakeDriver::new("other", |id, _| ready("other", id, "t"));
    let registry = Registry::new(
        host(dir.path(), &settings).unwrap(),
        vec![Arc::new(codex), Arc::new(other)],
    );
    registry.start().await;
    let list = until(&registry, |list| {
        ["codex", "other"]
            .iter()
            .all(|id| row(list, id).is_some_and(|row| row["status"] == "ready"))
    })
    .await;
    assert_eq!(row(&list, "codex").unwrap()["receivesCustomHooks"], true);
    assert!(
        row(&list, "other")
            .unwrap()
            .get("receivesCustomHooks")
            .is_none()
    );
    registry.close();
}

#[tokio::test]
async fn probes_an_omp_style_stdio_agent_with_its_saved_arguments_and_environment() {
    let dir = tempfile::tempdir().unwrap();
    let agent = tern_server_stand_ins::write(
        dir.path(),
        "omp",
        r#"#!/usr/bin/env python3
import json, os, sys
assert sys.argv[1:] == ["acp"]
assert os.environ["ACP_PROFILE"] == "test profile"
open("started", "a").close()
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    if request["method"] == "initialize":
        result = {"protocolVersion": 1, "agentInfo": {"name": "stand-in", "version": "1.2.3"},
                  "agentCapabilities": {"sessionCapabilities": {"resume": {}}}}
    elif request["method"] == "session/new":
        result = {"sessionId": "test", "models": {"currentModelId": "fast",
                  "availableModels": [{"modelId": "fast", "name": "Fast"},
                                      {"modelId": "deep", "name": "Deep"}]}}
    else:
        raise AssertionError(request["method"])
    print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
"#,
    )
    .unwrap();
    let entry = json!({
        "driver":"acpRegistry", "displayName":"Oh My Pi", "enabled":false,
        "config":{"source":"local", "commandPath":agent, "commandArgs":["acp"]},
        "environment":[{"name":"ACP_PROFILE","value":"test profile"}]
    });

    let offline = dir.path().join("offline");
    std::fs::rename(&agent, &offline).unwrap();
    let mut settings = json!({"providerInstances":{"acp_test":entry}});
    let mut host = host(dir.path(), &settings).unwrap();
    Arc::get_mut(&mut host).unwrap().environment =
        Arc::new(|| HashMap::from([("PATH".into(), std::env::var("PATH").unwrap())]));
    let driver = crate::drivers::acp_registry::AcpRegistryDriver {
        cwd: dir.path().into(),
    };
    let registry = Registry::new(host, vec![Arc::new(driver)]);
    registry.start().await;
    assert!(registry.instance("acp_test").is_none());
    std::fs::rename(&offline, &agent).unwrap();
    let list = registry.refresh_instance("acp_test").await;
    assert_eq!(row(&list, "acp_test").unwrap()["installed"], true);
    assert_eq!(row(&list, "acp_test").unwrap()["status"], "disabled");
    assert!(!dir.path().join("started").exists());
    settings["providerInstances"]["acp_test"]["enabled"] = json!(true);
    registry.reconcile(&settings, false, &[]).await;
    let list = registry.refresh_instance("acp_test").await;
    let snapshot = row(&list, "acp_test").unwrap();
    assert_eq!(snapshot["status"], "ready");
    assert_eq!(snapshot["displayName"], "Oh My Pi");
    assert_eq!(snapshot["version"], "1.2.3");
    assert_eq!(snapshot["nativeSessions"]["canResume"], true);
    assert_eq!(snapshot["models"][0]["slug"], "fast");
    assert_eq!(snapshot["models"][0]["isDefault"], true);
    assert_eq!(snapshot["models"][1]["slug"], "deep");
    registry.reconcile(&json!({}), false, &[]).await;
    assert!(row(&registry.current(), "acp_test").is_none());
    registry.close();
}

#[tokio::test]
async fn local_acp_edits_keep_replace_and_remove_a_secret_without_returning_it() {
    let dir = tempfile::tempdir().unwrap();
    let host = host(dir.path(), &json!({})).unwrap();
    let store = &host.settings;
    let change = |operation: &str, entry: &Value| {
        json!({
            "patch": {}, "providerInstanceMutation": {
                "operation": operation, "instanceId":"acp_demo", "instance":entry
            }
        })
    };
    let variable = |value: &str| json!([{"name":"PROFILE","value":value,"sensitive":true}]);
    let mut entry = json!({
        "driver":"acpRegistry","enabled":false,
        "config":{"source":"local","commandPath":std::env::current_exe().unwrap(),"commandArgs":["acp"]},
        "environment":variable("FAKE_ACP_ONLY_1")
    });
    let check = |expected: &str| {
        let saved = store.current();
        let client = store.for_client(&saved);
        assert!(
            !std::fs::read_to_string(store.path())
                .unwrap()
                .contains("FAKE_ACP_ONLY")
        );
        assert!(!client.to_string().contains("FAKE_ACP_ONLY"));
        let shown = &client["providerInstances"]["acp_demo"];
        assert_eq!(shown["environment"][0]["valueRedacted"], true);
        assert!(
            host.settings()["providerInstances"]["acp_demo"]["environment"][0]["value"] == expected
        );
        shown.clone()
    };
    store.update(&change("create", &entry)).await.unwrap();
    let error = store.update(&change("create", &entry)).await.unwrap_err();
    assert!(!error.to_string().contains("FAKE_ACP_ONLY"));
    entry = check("FAKE_ACP_ONLY_1");
    entry["displayName"] = json!("Renamed");
    store.update(&change("upsert", &entry)).await.unwrap();
    entry = check("FAKE_ACP_ONLY_1");
    entry["environment"] = variable("FAKE_ACP_ONLY_2");
    store.update(&change("upsert", &entry)).await.unwrap();
    entry = check("FAKE_ACP_ONLY_2");
    entry["environment"] = json!([]);
    store.update(&change("upsert", &entry)).await.unwrap();
    assert!(
        std::fs::read_dir(dir.path().join("userdata/secrets"))
            .unwrap()
            .next()
            .is_none()
    );
    assert_eq!(
        host.settings()["providerInstances"]["acp_demo"]["environment"],
        json!([])
    );
}

/// tern showed an installed agent as not installed for minutes after it started: the agent's
/// check had ended before the list followed it.
#[tokio::test(start_paused = true)]
async fn a_check_that_ends_before_the_list_follows_the_instance_is_listed() {
    let dir = tempfile::tempdir().unwrap();
    let driver = FakeDriver::new("fake", |id, _| ready("fake", id, "checked"));
    let registry = Registry::new(
        host(dir.path(), &json!({})).unwrap(),
        vec![Arc::new(driver)],
    );
    // Nothing here waits, so on this test's one thread no task `build` spawned has run yet.
    let Built::Live(live) = registry.build("fake", &json!({ "driver": "fake" })).await else {
        panic!("the fake driver runs");
    };
    live.instance.snapshot().refresh().await;
    // Nor will its own checks, which would hide that this one was missed.
    live.instance.snapshot().close();
    let list = until(&registry, |list| row(list, "fake").is_some()).await;
    assert_eq!(row(&list, "fake").unwrap()["checkedAt"], "checked");
    close(&live);
    registry.close();
}

/// The same agent, when its check ended while the list was made: the list then put what it had
/// read before the check over what the check found.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_that_ends_while_the_list_is_made_stays_listed_and_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let caches = dir.path().join("caches");
    let mut cached = ready("fake", "fake", "before");
    cached["models"] = json!([{ "slug": "fast" }]);
    cache::write(&caches, &cached);
    let (check, ended) = std::sync::mpsc::channel::<()>();
    let ended = Mutex::new(ended);
    let driver = FakeDriver::new("fake", move |id, _| {
        lock(&ended).recv().unwrap();
        let mut row = ready("fake", id, "checked");
        row["status"] = json!("error");
        row
    });
    let registry = Registry::new(
        host(dir.path(), &json!({})).unwrap(),
        vec![Arc::new(driver)],
    );
    // Holding the version of the instances stops the start after it has made the instances live
    // and before it publishes their rows. It runs on a thread of its own, so the workers stay free.
    let versions = registry.instance_changes();
    let paused = versions.borrow();
    let starting = tokio::task::spawn_blocking({
        let registry = registry.clone();
        move || tokio::runtime::Handle::current().block_on(registry.start())
    });
    while registry.instance("fake").is_none() {
        tokio::task::yield_now().await;
    }
    check.send(()).unwrap();
    until(&registry, |list| {
        row(list, "fake").is_some_and(|row| row["checkedAt"] == "checked")
    })
    .await;
    drop(paused);
    starting.await.unwrap();
    let list = registry.current();
    let listed = row(&list, "fake").unwrap();
    assert_eq!(listed["checkedAt"], "checked");
    // A check that failed keeps the models known from before, whenever it ends.
    assert_eq!(listed["models"], cached["models"]);
    let saved = async {
        while cache::read(&caches, "fake").is_none_or(|saved| saved != *listed) {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), saved)
        .await
        .expect("the row was saved as it is listed");
    registry.close();
}

#[tokio::test]
async fn an_instance_that_was_closed_lists_nothing_more() {
    let dir = tempfile::tempdir().unwrap();
    let driver = FakeDriver::new("fake", |id, _| ready("fake", id, "checked"));
    let registry = Registry::new(
        host(dir.path(), &json!({})).unwrap(),
        vec![Arc::new(driver)],
    );
    let Built::Live(live) = registry.build("fake", &json!({ "driver": "fake" })).await else {
        panic!("the fake driver runs");
    };
    // Stands in for the instance's own task, already past the point where it can be aborted.
    let late = follow_instance(
        Arc::downgrade(&registry),
        live.instance.snapshot().subscribe(),
        live.instance.clone(),
        live.presentation.clone(),
    );
    close(&live);
    live.instance.snapshot().refresh().await;
    assert!(futures_util::FutureExt::now_or_never(late).is_none());
    assert_eq!(registry.current(), json!([]));
    registry.close();
}
