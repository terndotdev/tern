use serde_json::json;

use super::*;

const ID: &str = "ac0a3dfd6dddb20962cecff6ee5fe65e19d3923be20e52c5ab52ff877f7e4c32";

/// A program `name` in `folder` that does nothing.
fn script(folder: &Path, name: &str) -> PathBuf {
    std::fs::create_dir_all(folder).unwrap();
    tern_server_stand_ins::write(folder, name, "#!/bin/sh\n").unwrap()
}

/// A release `version` installed and active, with its record.
fn install(installation: &Installation, version: &str, name: &str) -> PathBuf {
    let directory = installation.versions().join(ID);
    let executable = script(&directory, name.trim_end_matches(".exe"));
    let name = executable.file_name().unwrap().to_str().unwrap();
    let bytes = std::fs::metadata(&executable).unwrap().len();
    let record = json!({ "releaseId": ID, "version": version, "executable": { "name": name, "bytes": bytes } });
    std::fs::write(directory.join(RELEASE_RECORD), record.to_string()).unwrap();
    std::fs::write(
        installation.active_path(),
        json!({ "releaseId": ID }).to_string(),
    )
    .unwrap();
    executable
}

fn setup() -> (
    tempfile::TempDir,
    Arc<Installation>,
    HashMap<String, String>,
) {
    let dir = tempfile::tempdir().unwrap();
    let host = crate::testing::host(dir.path(), &json!({})).unwrap();
    let installation = Installation::new(dir.path(), host.manifest.clone());
    let bin = dir.path().join("bin");
    let env = HashMap::from([("PATH".to_owned(), bin.display().to_string())]);
    (dir, installation, env)
}

#[tokio::test]
async fn an_instance_runs_its_own_executable_then_the_managed_release_then_agy_on_path() {
    let (dir, installation, env) = setup();
    let missing = installation.resolve("", &env).await.unwrap_err();
    assert!(
        missing
            .detail
            .starts_with("Antigravity ACP runtime is not installed.")
    );
    let on_path = script(&dir.path().join("bin"), "agy");
    let found = installation.resolve("", &env).await.unwrap();
    assert_eq!((found.source, found.version), (Source::Path, None));
    let managed = install(&installation, "1.5.12", installation.executable_name);
    let found = installation.resolve("", &env).await.unwrap();
    assert_eq!(found.path, managed);
    assert_eq!(found.version.as_deref(), Some("1.5.12"));
    let custom = script(&dir.path().join("tools"), "antigravity");
    let found = installation
        .resolve(&custom.display().to_string(), &env)
        .await
        .unwrap();
    assert_eq!((found.source, found.path), (Source::Override, custom));
    // Only agy's own names count as the CLI.
    let other = script(&dir.path().join("tools"), "other");
    let refused = installation
        .resolve(&other.display().to_string(), &env)
        .await
        .unwrap_err();
    assert!(refused.detail.contains("it is not the agy CLI"));
    // A link into the managed release is the release, by its record.
    let link = dir.path().join("links").join(on_path.file_name().unwrap());
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    tern_server_paths::testing::link(&managed, &link).unwrap();
    let found = installation
        .resolve(&link.display().to_string(), &env)
        .await
        .unwrap();
    assert_eq!(
        (found.source, found.version.as_deref()),
        (Source::Override, Some("1.5.12"))
    );
    assert!(!PathBuf::from(format!("{}.lock", installation.managed.display())).exists());
}

#[tokio::test]
async fn a_managed_release_that_changed_or_was_withdrawn_is_refused() {
    let (_dir, installation, env) = setup();
    let managed = install(&installation, "1.5.12", installation.executable_name);
    std::fs::write(&managed, "#!/bin/sh\n# grown\n").unwrap();
    let changed = installation.resolve("", &env).await.unwrap_err();
    assert_eq!(
        changed.detail,
        "The managed Antigravity runtime changed on disk. Reinstall it in Antigravity setup."
    );
    install(&installation, "1.4.0", installation.executable_name);
    let withdrawn = installation.resolve("", &env).await.unwrap_err();
    assert_eq!(
        withdrawn.detail,
        "Antigravity 1.4.0 no longer works with this tern release. Update it in Antigravity setup."
    );
    install(&installation, "1.3.0", "antigravity-acp");
    let old = installation.resolve("", &env).await.unwrap_err();
    assert!(
        old.detail
            .starts_with("Antigravity 1.3.0 predates the Antigravity CLI")
    );
    std::fs::write(installation.active_path(), "{}").unwrap();
    let invalid = installation.resolve("", &env).await.unwrap_err();
    assert_eq!(
        invalid.detail,
        "The managed runtime record is invalid. Reinstall Antigravity."
    );
}

#[tokio::test]
async fn a_session_leases_the_release_it_runs() {
    let (_dir, installation, env) = setup();
    install(&installation, "1.5.12", installation.executable_name);
    let (_, lease) = installation.acquire("", &env).await.unwrap();
    assert!(!installation.lock_leases().is_empty());
    drop(lease);
    assert!(installation.lock_leases().is_empty());
}
