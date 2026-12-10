use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::*;

const VERSION: &str = "0.166.0";

fn fixture(root: &Path, target: Target) {
    let managed = root.join("tools/codex");
    let release = managed.join(VERSION);
    fs::create_dir_all(release.join("bin")).unwrap();
    fs::create_dir(release.join("codex-path")).unwrap();
    fs::write(
        managed.join("active.json"),
        json!({"version": VERSION}).to_string(),
    )
    .unwrap();
    fs::write(
        release.join(".install-complete.json"),
        json!({"version": VERSION, "target": target.as_str(), "sha256": "0".repeat(64)})
            .to_string(),
    )
    .unwrap();
    fs::write(
        release.join("codex-package.json"),
        json!({"layoutVersion": 1, "version": VERSION, "target": target.as_str(), "entrypoint": "bin/codex"}).to_string(),
    ).unwrap();
    for name in ["bin/codex", "bin/codex-code-mode-host", "codex-path/rg"] {
        let path = release.join(name);
        fs::write(&path, b"fixture executable").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[tokio::test]
async fn managed_process_holds_its_lease_after_the_bridge_exits() {
    let scratch = tempfile::tempdir().unwrap();
    let native = NativeInstallation::new(scratch.path(), &HashMap::new()).unwrap();
    fixture(scratch.path(), native.target);
    let release = native
        .call(
            "acquire",
            json!({"scope": "old-bridge", "version": VERSION}),
        )
        .await
        .unwrap();
    let path = release["executablePath"].as_str().unwrap();
    let lease = native.lease(path, VERSION).await.unwrap();
    let remove = || native.call("remove", json!({"protectedPaths":[]}));
    assert!(remove().await.is_err());

    native.bridge_exited();
    assert!(remove().await.is_err());
    assert!(Path::new(path).exists());

    drop(lease);
    assert_eq!(remove().await.unwrap()["phase"], "idle");
    assert!(!Path::new(path).exists());
}

#[tokio::test]
async fn state_watch_reports_changes_and_rejects_decisions_for_unknown_releases() {
    let scratch = tempfile::tempdir().unwrap();
    let native = NativeInstallation::new(scratch.path(), &HashMap::new()).unwrap();
    fixture(scratch.path(), native.target);
    let old = native.call("state", json!({})).await.unwrap();
    assert_eq!(old["state"]["installedVersion"], VERSION);
    assert!(
        native
            .call("start", json!({"version": "0.0.1"}))
            .await
            .is_err()
    );

    let waiter = native.call("state", json!({"previous": old}));
    let remove = native.call("remove", json!({"protectedPaths":[]}));
    let (next, result) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(waiter, remove)
    })
    .await
    .unwrap();
    assert!(result.is_ok());
    assert_eq!(next.unwrap()["state"]["installedVersion"], Value::Null);
}
