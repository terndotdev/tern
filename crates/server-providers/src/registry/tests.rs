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
