use super::*;

#[tokio::test]
async fn failed_reload_keeps_the_last_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings::open(dir.path().join("settings.json"));
    let saved = settings
        .update(&json!({"patch":{"defaultRuntimeMode":"auto"}}))
        .await
        .unwrap();
    let mut changes = settings.subscribe();
    let backup = dir.path().join("saved");
    std::fs::rename(settings.path(), &backup).unwrap();
    std::fs::create_dir(settings.path()).unwrap();
    settings.reload();
    assert_eq!(settings.current(), saved);
    assert!(settings.update(&json!({"patch":{}})).await.is_err());
    assert_eq!(settings.current(), saved);
    assert!(matches!(
        changes.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    std::fs::remove_dir(settings.path()).unwrap();
    std::fs::rename(backup, settings.path()).unwrap();
    assert_eq!(Settings::open(settings.path()).current(), saved);
}

#[tokio::test]
async fn poisoned_commit_stops_writes_and_reloads_before_any_side_effect() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, r#"{"projectScriptOverrides":{"demo":true}}"#).unwrap();
    let settings = Settings::open(&path);
    let saved = settings.current();
    let before = std::fs::read(&path).unwrap();
    let mut changes = settings.subscribe();
    let writer = settings.clone();
    assert!(
        std::thread::spawn(move || {
            let _guard = writer.commit.lock().unwrap();
            panic!("interrupt commit");
        })
        .join()
        .is_err()
    );
    let error = settings
        .replace_github_session(None, Some("fake-new"))
        .await
        .unwrap_err();
    assert!(error["cause"].as_str().unwrap().contains("Restart"));
    assert!(settings.try_reload().is_err());
    tokio::time::timeout(
        Duration::from_secs(2),
        settings.clear_project_overrides("demo"),
    )
    .await
    .unwrap();
    assert!(settings.writing.try_lock().is_ok());
    assert_eq!(settings.current(), saved);
    assert!(matches!(
        changes.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    assert!(!settings.secrets_dir.exists());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(Settings::open(path).current(), saved);
}

#[cfg(unix)]
#[tokio::test]
async fn failed_file_write_restores_secrets_and_releases_the_writer() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let settings = Settings::open(&path);
    assert!(
        settings
            .replace_github_session(None, Some("fake-old"))
            .await
            .unwrap()
    );
    let saved = settings.current();
    let before = std::fs::read(&path).unwrap();
    let mut changes = settings.subscribe();
    // The secret subfolder stays writable. Creating the settings temp file fails.
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
    let result = settings
        .replace_github_session(Some("fake-old"), Some("fake-new"))
        .await;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(result.unwrap_err()["operation"], "write-file");
    assert!(matches!(
        changes.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let reopened = Settings::open(path);
    assert_eq!(reopened.current(), saved);
    assert_eq!(reopened.github_session().as_deref(), Some("fake-old"));
    assert!(
        tokio::time::timeout(
            Duration::from_secs(2),
            settings.replace_github_session(Some("fake-old"), None)
        )
        .await
        .unwrap()
        .unwrap()
    );
}
