use super::*;

fn setup(root: &Path) -> ManagedHomes {
    ManagedHomes::new(root.join("state"), root.join("home"), root.join("cwd"))
}

#[tokio::test]
async fn default_and_secondary_instances_keep_the_expected_homes() {
    let scratch = tempfile::tempdir().unwrap();
    let homes = setup(scratch.path());
    let shared = homes.prepare("codex", "", "").await.unwrap();
    assert_eq!(shared, scratch.path().join("home/.codex"));
    fs::write(shared.join("auth.json"), b"fixture-auth").unwrap();
    fs::write(shared.join("config.toml"), b"# fixture config").unwrap();
    create_directory(&shared.join("memories")).unwrap();

    let shadow = homes.prepare("codex-work", "", "").await.unwrap();
    assert_eq!(
        shadow,
        scratch
            .path()
            .join("state/providers/codex/codex-work/shadow")
    );
    assert_eq!(
        fs::read(shadow.join("config.toml")).unwrap(),
        b"# fixture config"
    );
    assert!(shadow.join("sessions").is_dir());
    assert!(!shadow.join("auth.json").exists());
    assert!(!shadow.join("memories").exists());

    let target = tern_server_paths::canonicalize(shared.join("config.toml")).unwrap();
    assert!(links::leads_to(&shadow.join("config.toml"), &target).unwrap());
    assert_eq!(homes.prepare("codex-work", "", "").await.unwrap(), shadow);
}

#[tokio::test]
async fn keeps_shared_credentials_and_conflicting_files_untouched() {
    let scratch = tempfile::tempdir().unwrap();
    let homes = setup(scratch.path());
    let shared = scratch.path().join("home/shared");
    let shadow = scratch.path().join("cwd/shadow");
    create_directory(&shared).unwrap();
    create_directory(&shadow).unwrap();
    fs::write(shared.join("auth.json"), b"fixture-auth").unwrap();
    links::make(&shared.join("auth.json"), &shadow.join("auth.json")).unwrap();

    assert!(matches!(
        homes.prepare("codex", "~/shared", "shadow").await,
        Err(Error::Auth)
    ));
    assert_eq!(fs::read(shared.join("auth.json")).unwrap(), b"fixture-auth");
    fs::remove_file(shadow.join("auth.json")).unwrap();

    fs::write(shared.join("config.toml"), b"shared").unwrap();
    fs::write(shadow.join("config.toml"), b"local").unwrap();
    assert!(matches!(
        homes.prepare("codex", "~/shared", "shadow").await,
        Err(Error::Conflict)
    ));
    assert_eq!(fs::read(shadow.join("config.toml")).unwrap(), b"local");
    assert!(matches!(
        homes.prepare("../outside", "", "").await,
        Err(Error::Configuration)
    ));
}

#[tokio::test]
async fn rejects_shadow_aliases_and_preserves_existing_locks() {
    let scratch = tempfile::tempdir().unwrap();
    let homes = setup(scratch.path());
    let shared = homes.prepare("codex", "", "").await.unwrap();
    let alias = scratch.path().join("alias");
    links::make(&shared, &alias).unwrap();
    assert!(matches!(
        homes.prepare("codex", "", alias.to_str().unwrap()).await,
        Err(Error::Overlap)
    ));

    let shadow = scratch
        .path()
        .join("state/providers/codex/codex-work/shadow");
    let locks = shadow.join("thread-writer-locks");
    create_directory(&locks).unwrap();
    let lock = locks.join("live.lock");
    fs::write(&lock, b"fixture-lock").unwrap();
    // A held writer lock stays local until a later setup, rather than failing the home.
    assert_eq!(homes.prepare("codex-work", "", "").await.unwrap(), shadow);
    assert_eq!(fs::read(&lock).unwrap(), b"fixture-lock");
    assert!(!fs::symlink_metadata(&locks).unwrap().is_symlink());
    fs::remove_file(lock).unwrap();
    fs::write(locks.join(".coordination.lock"), b"").unwrap();
    fs::write(shadow.join(".sqlite-maintenance.lock"), b"").unwrap();
    fs::write(shared.join(".sqlite-maintenance.lock"), b"").unwrap();
    assert_eq!(homes.prepare("codex-work", "", "").await.unwrap(), shadow);
    assert!(fs::symlink_metadata(locks).unwrap().is_symlink());
    // On Windows the databases stay in the shared home, and with them this lock.
    assert_eq!(
        fs::symlink_metadata(shadow.join(".sqlite-maintenance.lock"))
            .unwrap()
            .is_symlink(),
        cfg!(unix)
    );
}

#[tokio::test]
async fn one_database_is_never_opened_by_two_names_on_windows() {
    let scratch = tempfile::tempdir().unwrap();
    let homes = setup(scratch.path());
    let shared = homes.prepare("codex", "", "").await.unwrap();
    for name in ["state_5.sqlite", "state_5.sqlite-wal"] {
        fs::write(shared.join(name), b"fixture").unwrap();
    }
    let shadow = homes.prepare("codex-work", "", "").await.unwrap();
    assert_eq!(shadow.join("state_5.sqlite").exists(), cfg!(unix));
    assert_eq!(shadow.join("state_5.sqlite-wal").exists(), cfg!(unix));
    assert_eq!(homes.shared(""), shared);
    assert_eq!(database_home(&shared, &shared), None);
    assert_eq!(
        database_home(&shared, &shadow),
        cfg!(windows).then_some(&*shared)
    );
}

#[tokio::test]
async fn nested_shadow_leaves_its_container_out_of_the_shared_links() {
    let scratch = tempfile::tempdir().unwrap();
    let homes = setup(scratch.path());
    let ready = homes
        .prepare("codex", "", "~/.codex/overlays/work")
        .await
        .unwrap();
    assert!(ready.join("sessions").is_dir());
    assert!(!ready.join("overlays").exists());
    assert!(matches!(
        homes.prepare("codex", "", "~/.codex/sessions/shadow").await,
        Err(Error::Overlap)
    ));
}
