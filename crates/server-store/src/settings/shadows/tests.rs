use crate::settings::Settings;
use serde_json::json;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, symlink};
use tempfile::tempdir;
use uuid::Uuid;

#[tokio::test]
async fn ordinary_mutations_cannot_claim_a_shadow() {
    let root = tempdir().unwrap();
    let settings = Settings::open(root.path().join("settings.json"));
    for operation in ["create", "upsert"] {
        let input = json!({"providerInstanceMutation":{
            "operation":operation,"instanceId":"work",
            "instance":{"driver":"codex","config":{"setupMode":"shadow"}}
        }});
        assert!(settings.update_rpc(&input.to_string()).await.is_err());
    }
    assert!(!settings.path().exists());
}

#[cfg(unix)]
fn key() -> String {
    Uuid::new_v4().to_string()
}

#[cfg(unix)]
fn remove(id: &str) -> serde_json::Value {
    json!({"providerInstanceMutation":{"operation":"remove","instanceId":id}})
}

// Shadows rest on Unix owners and modes; Windows refuses them (below).
#[cfg(unix)]
#[tokio::test]
async fn concurrent_creates_and_retries_publish_one_row_across_restarts() {
    let root = tempdir().unwrap();
    let path = root.path().join("settings.json");
    let settings = Settings::open(&path);
    let mut changes = settings.subscribe();
    let intent = key();
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let settings = settings.clone();
        let intent = intent.clone();
        tasks.spawn(async move { settings.create_codex_shadow("Work", &intent).await.unwrap() });
    }
    let id = tasks.join_next().await.unwrap().unwrap();
    while let Some(next) = tasks.join_next().await {
        assert_eq!(next.unwrap(), id);
    }
    assert!(super::reserved(&id));
    assert_ne!(id, intent);
    let shown = changes.try_recv().unwrap();
    assert!(changes.try_recv().is_err());
    assert_eq!(
        shown["providerInstances"],
        json!({&id:{
            "driver":"codex","displayName":"Work","enabled":true,"config":{"setupMode":"shadow"}
        }})
    );
    assert!(!path.exists());
    for value in [
        settings.current(),
        settings.for_client(&shown),
        settings.for_bridge(&shown),
    ] {
        assert!(!value.to_string().contains(&intent));
        assert!(
            !value
                .to_string()
                .contains(&super::sha256_hex(intent.as_bytes()))
        );
    }
    let reopened = Settings::open(path);
    assert_eq!(reopened.current(), shown);
    assert_eq!(
        reopened.create_codex_shadow("Work", &intent).await.unwrap(),
        id
    );
    let err = reopened
        .create_codex_shadow("Different", &intent)
        .await
        .unwrap_err();
    assert_eq!(err, super::conflict());
    assert_ne!(
        reopened.create_codex_shadow("Work", &key()).await.unwrap(),
        id
    );
    assert_eq!(
        reopened.current()["providerInstances"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
}

// Shadows rest on Unix owners and modes; Windows refuses them (below).
#[cfg(unix)]
#[tokio::test]
async fn normal_settings_never_persist_or_reassign_virtual_rows() {
    let root = tempdir().unwrap();
    let path = root.path().join("settings.json");
    let original = json!({"providerInstances":{
        "codex":{"driver":"codex","config":{"setupMode":"existing"}},
        "other":{"driver":"codex","config":{"setupMode":"managed"}}
    },"unknownPreference":42});
    fs::write(&path, original.to_string()).unwrap();
    let settings = Settings::open(&path);
    let intent = key();
    let id = settings.create_codex_shadow("Work", &intent).await.unwrap();
    let active = settings.current()["providerInstances"][&id].clone();
    for operation in ["create", "upsert", "allowUsageAccessIfUnchanged"] {
        let request = json!({"providerInstanceMutation":{
            "operation":operation,"instanceId":id,"instance":original["providerInstances"]["codex"],
            "expected":active,"driver":"codex"
        }});
        assert!(settings.update(&request).await.is_err());
    }
    for patch in [
        json!({"promptSuggestionsEnabled":false}),
        json!({"usagePriceOverrides":{}}),
    ] {
        let mut mixed = remove(&id);
        mixed["patch"] = patch;
        assert!(settings.update(&mixed).await.is_err());
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), original.to_string());
    let saved = settings
        .update(&json!({"patch":{"promptSuggestionsEnabled":false}}))
        .await
        .unwrap();
    assert_eq!(saved["providerInstances"][&id], active);
    let disk = fs::read_to_string(&path).unwrap();
    assert!(!disk.contains(&id) && !disk.contains(&intent));
    let ordinary: serde_json::Value = serde_json::from_str(&disk).unwrap();
    assert_eq!(ordinary["providerInstances"], original["providerInstances"]);
    assert_eq!(ordinary["unknownPreference"], 42);
    assert!(!root.path().join("secrets").exists());
    settings.reload();
    assert_eq!(settings.current(), saved);
}

// Shadows rest on Unix owners and modes; Windows refuses them (below).
#[cfg(unix)]
#[tokio::test]
async fn deletion_retires_both_identifiers_and_never_touches_a_home() {
    let root = tempdir().unwrap();
    let path = root.path().join("settings.json");
    let settings = Settings::open(&path);
    let intent = key();
    let id = settings.create_codex_shadow("Work", &intent).await.unwrap();
    let home = root.path().join("codex-shadow-homes").join(&id);
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("fixture"), "unchanged").unwrap();
    let deletion = remove(&id);
    let (deleted, retried) = tokio::join!(
        settings.update(&deletion),
        settings.create_codex_shadow("Work", &intent)
    );
    assert!(deleted.unwrap()["providerInstances"].get(&id).is_none());
    assert!(retried.is_err() || retried.unwrap() == id);
    let reopened = Settings::open(&path);
    assert!(reopened.create_codex_shadow("Work", &intent).await.is_err());
    assert!(
        reopened
            .update(&json!({"providerInstanceMutation":{
                "operation":"create","instanceId":id,"instance":{"driver":"codex"}
            }}))
            .await
            .is_err()
    );
    assert_ne!(
        reopened.create_codex_shadow("Work", &key()).await.unwrap(),
        id
    );
    assert_eq!(
        fs::read_to_string(home.join("fixture")).unwrap(),
        "unchanged"
    );
    assert!(!path.exists());
}

// Shadows rest on Unix owners and modes; Windows refuses them (below).
#[cfg(unix)]
#[tokio::test]
async fn damaged_or_missing_records_never_restore_a_direct_instance() {
    for damage in ["missing", "damaged", "link", "orphan"] {
        let root = tempdir().unwrap();
        let path = root.path().join("settings.json");
        let settings = Settings::open(&path);
        let intent = key();
        let id = settings.create_codex_shadow("Work", &intent).await.unwrap();
        let dir = root.path().join("codex-shadows");
        let ledger = dir.join("instances.bin");
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&ledger).unwrap().mode() & 0o777, 0o600);
        match damage {
            "missing" => fs::remove_file(&ledger).unwrap(),
            "damaged" => fs::write(&ledger, "broken").unwrap(),
            "link" => {
                fs::rename(&ledger, root.path().join("original")).unwrap();
                symlink(root.path().join("original"), &ledger).unwrap();
            }
            _ => {
                fs::create_dir_all(root.path().join("codex-shadow-homes").join(&id)).unwrap();
                fs::rename(&dir, root.path().join("lost")).unwrap();
            }
        }
        let selection = json!({"instanceId":id,"model":"fixture"});
        fs::write(
            &path,
            json!({"textGenerationModelSelection":selection}).to_string(),
        )
        .unwrap();
        let reopened = Settings::open(&path);
        assert_eq!(
            reopened.current()["textGenerationModelSelection"],
            selection
        );
        assert!(reopened.current()["providerInstances"].get(&id).is_none());
        let mut changes = reopened.subscribe();
        assert!(reopened.create_codex_shadow("Work", &intent).await.is_err());
        assert!(reopened.create_codex_shadow("New", &key()).await.is_err());
        assert!(changes.try_recv().is_err());
        fs::write(&path,json!({"providerInstances":{&id:{"driver":"codex"},"other":{"driver":"codex","config":{"setupMode":"shadow"}}}}).to_string()).unwrap();
        reopened.reload();
        assert_eq!(reopened.current()["providerInstances"], json!({}));
    }
}

// Shadows rest on Unix owners and modes; Windows refuses them (below).
#[cfg(unix)]
#[tokio::test]
async fn invalid_requests_and_interrupted_initialization_do_not_publish() {
    let root = tempdir().unwrap();
    let settings = Settings::open(root.path().join("settings.json"));
    let mut changes = settings.subscribe();
    for (name, intent) in [
        ("", key()),
        ("name\nnext", key()),
        ("Work", "not-a-uuid".into()),
        ("Work", "00000000-0000-4000-0000-000000000000".into()),
    ] {
        assert!(settings.create_codex_shadow(name, &intent).await.is_err());
    }
    // A crash before the first rename leaves only a private staging directory.
    fs::create_dir(root.path().join(".codex-shadows-interrupted")).unwrap();
    let id = settings.create_codex_shadow("Work", &key()).await.unwrap();
    assert!(changes.try_recv().is_ok());
    let dir = root.path().join("codex-shadows");
    let lock = fs::File::open(&dir).unwrap();
    lock.try_lock().unwrap();
    assert!(settings.update(&remove(&id)).await.is_err());
    assert!(changes.try_recv().is_err());
    assert_eq!(
        Settings::open(settings.path()).current(),
        settings.current()
    );
}

// Shadows rest on Unix owners and modes; Windows refuses them (below).
#[cfg(unix)]
#[tokio::test]
async fn total_loss_never_recovers_an_old_id_from_the_retry_key() {
    let root = tempdir().unwrap();
    let path = root.path().join("settings.json");
    let settings = Settings::open(&path);
    let intent = key();
    let id = settings.create_codex_shadow("Work", &intent).await.unwrap();
    fs::rename(root.path().join("codex-shadows"), root.path().join("lost")).unwrap();
    assert!(settings.create_codex_shadow("Work", &intent).await.is_err());
    // After restart without either directory there is no evidence of an
    // earlier installation. A new reservation must still use a fresh ID.
    let reopened = Settings::open(&path);
    let fresh = reopened.create_codex_shadow("Work", &intent).await.unwrap();
    assert_ne!(fresh, id);
    assert!(reopened.current()["providerInstances"].get(&id).is_none());
    assert!(reopened.update(&remove(&id)).await.is_err());
}

// Shadows rest on Unix owners and modes; Windows refuses them (below).
#[cfg(unix)]
#[tokio::test]
async fn failed_commit_does_not_publish_or_retire_an_instance() {
    let root = tempdir().unwrap();
    let path = root.path().join("settings.json");
    let settings = Settings::open(&path);
    let intent = key();
    let id = settings.create_codex_shadow("Work", &intent).await.unwrap();
    let mut changes = settings.subscribe();
    let dir = root.path().join("codex-shadows");
    let moved = root.path().join("moved");
    let result = settings.change_shadows(&Default::default(), false, |rows| {
        rows[0].name = None;
        fs::rename(&dir, &moved).unwrap();
        fs::create_dir(&dir).unwrap();
        Ok(((), true))
    });
    assert_eq!(result.unwrap_err(), super::conflict());
    assert!(changes.try_recv().is_err());
    fs::remove_dir(&dir).unwrap();
    fs::rename(&moved, &dir).unwrap();
    let reopened = Settings::open(path);
    assert_eq!(reopened.current(), settings.current());
    assert_eq!(
        reopened.create_codex_shadow("Work", &intent).await.unwrap(),
        id
    );
}

// Shadows rest on Unix owners and modes; Windows refuses them (below).
#[cfg(unix)]
#[tokio::test]
async fn unknown_ledger_fields_fail_closed_without_overwriting_settings_or_reservations() {
    let root = tempdir().unwrap();
    let path = root.path().join("settings.json");
    let settings = Settings::open(&path);
    let id = settings.create_codex_shadow("Work", &key()).await.unwrap();
    let second = settings.create_codex_shadow("Other", &key()).await.unwrap();
    let ledger = root.path().join("codex-shadows/instances.bin");
    let text = fs::read_to_string(&ledger).unwrap();
    let mut rows: serde_json::Value =
        serde_json::from_str(text.split_once('\n').unwrap().1).unwrap();
    rows[0]["futureBinding"] = json!({"version":2});
    let data = format!("{}\n{rows}", super::sha256_hex(rows.to_string().as_bytes()));
    fs::write(&ledger, &data).unwrap();
    let direct = json!({"codex":{"driver":"codex","config":{"setupMode":"existing"}}});
    fs::write(
        &path,
        json!({"providerInstances":direct,"unknownPreference":42}).to_string(),
    )
    .unwrap();
    let old = Settings::open(&path);
    assert_eq!(old.current()["providerInstances"], direct);
    assert!(old.create_codex_shadow("New", &key()).await.is_err());
    for invalid in [id, second] {
        assert!(old.update(&remove(&invalid)).await.is_err());
    }
    let saved = old
        .update(&json!({"patch":{"promptSuggestionsEnabled":false}}))
        .await
        .unwrap();
    assert_eq!(saved["providerInstances"], direct);
    let disk: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(disk["unknownPreference"], 42);
    assert_eq!(disk["providerInstances"], direct);
    assert_eq!(fs::read_to_string(ledger).unwrap(), data);
}

#[cfg(windows)]
#[tokio::test]
async fn windows_refuses_a_shadow_and_lists_none() {
    let root = tempdir().unwrap();
    let settings = Settings::open(root.path().join("settings.json"));
    let key = Uuid::new_v4().to_string();
    assert!(settings.create_codex_shadow("Work", &key).await.is_err());
    assert!(
        settings
            .open_codex_shadow_home("codex_shadow_00000000-0000-4000-8000-000000000001")
            .is_err()
    );
    assert!(!root.path().join("codex-shadows").exists());
    assert!(!settings.path().exists());
}
