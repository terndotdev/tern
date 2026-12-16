use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;

#[test]
fn bundled_manifest_matches_the_schema() {
    let value = serde_json::from_str(BUNDLED_JSON).unwrap();
    assert!(validate::manifest(&value));
    assert_eq!(bundled().as_ref(), &value);
}

/// A published manifest edited at `updated_at`, with one more Codex model than the bundled one.
fn published(updated_at: &str) -> Value {
    let mut manifest = (**bundled()).clone();
    manifest["updatedAt"] = json!(updated_at);
    manifest["providers"]["codex"]["models"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "slug": "gpt-next", "name": "GPT Next", "status": "current" }));
    manifest
}

struct Fake {
    answer: Mutex<Option<Value>>,
    fetches: AtomicUsize,
    allowed: AtomicBool,
}

fn manifest(dir: &std::path::Path, answer: Option<Value>) -> (Arc<Manifest>, Arc<Fake>) {
    let fake = Arc::new(Fake {
        answer: Mutex::new(answer),
        fetches: AtomicUsize::new(0),
        allowed: AtomicBool::new(true),
    });
    let fetched = fake.clone();
    let allowed = fake.clone();
    let manifest = Manifest::new(
        dir.to_owned(),
        Arc::new(move || {
            fetched.fetches.fetch_add(1, Ordering::SeqCst);
            let answer = fetched.answer.lock().unwrap().clone();
            Box::pin(async move { answer })
        }),
        Arc::new(move || allowed.allowed.load(Ordering::SeqCst)),
    );
    (manifest, fake)
}

fn has_next(manifest: &Value) -> bool {
    manifest["providers"]["codex"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|model| model["slug"] == "gpt-next")
}

#[tokio::test]
async fn a_newer_published_manifest_is_taken_saved_and_not_fetched_again_within_the_hour() {
    let dir = tempfile::tempdir().unwrap();
    let (service, fake) = manifest(dir.path(), Some(published("2099-01-01T00:00:00Z")));
    assert!(!has_next(&service.current()));
    assert!(has_next(&*service.refresh(Refresh::Hourly).await));
    assert!(has_next(&*service.refresh(Refresh::OnDemand).await));
    assert_eq!(fake.fetches.load(Ordering::SeqCst), 1);
    service.refresh(Refresh::Force).await;
    assert_eq!(fake.fetches.load(Ordering::SeqCst), 2);
    assert!(
        service
            .catalog("codex")
            .unwrap()
            .models
            .iter()
            .any(|model| model.slug == "gpt-next")
    );

    // A restarted server reads it from disk without the network.
    let (restarted, fake) = manifest(dir.path(), None);
    assert!(has_next(&restarted.current()));
    restarted.refresh(Refresh::Hourly).await;
    assert_eq!(fake.fetches.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_older_or_broken_manifest_never_replaces_the_one_held() {
    let dir = tempfile::tempdir().unwrap();
    let (service, fake) = manifest(dir.path(), Some(published("2020-01-01T00:00:00Z")));
    assert!(!has_next(&*service.refresh(Refresh::Force).await));
    let mut broken = published("2099-01-01T00:00:00Z");
    broken["providers"]["codex"]["defaults"] = json!({ "chat": "missing" });
    *fake.answer.lock().unwrap() = Some(broken);
    assert!(!has_next(&*service.refresh(Refresh::Force).await));
    // A failed attempt is not retried for five minutes.
    *fake.answer.lock().unwrap() = None;
    service.refresh(Refresh::Hourly).await;
    assert_eq!(fake.fetches.load(Ordering::SeqCst), 2);
    assert!(!dir.path().join("model-manifest.json").exists());
}

#[tokio::test]
async fn no_fetch_runs_with_update_checks_off_and_an_old_saved_copy_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("model-manifest.json"),
        json!({ "fetchedAtMs": 1, "manifest": published("2001-01-01T00:00:00Z") }).to_string(),
    )
    .unwrap();
    let (service, fake) = manifest(dir.path(), Some(published("2099-01-01T00:00:00Z")));
    fake.allowed.store(false, Ordering::SeqCst);
    assert!(!has_next(&service.current()));
    assert!(!has_next(&*service.refresh(Refresh::Force).await));
    assert_eq!(fake.fetches.load(Ordering::SeqCst), 0);
}

#[test]
fn the_bundled_manifest_rates_versions_when_the_current_one_has_no_policy() {
    let dir = tempfile::tempdir().unwrap();
    let (service, _) = manifest(dir.path(), None);
    let rated = service
        .compatibility("claudeAgent", Some("2.1.200"))
        .unwrap();
    assert_eq!(rated["status"], "graceful");
}
