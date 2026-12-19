use super::*;

#[tokio::test]
async fn a_previously_issued_home_without_registration_cannot_restart_login() {
    let root = tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let settings = Settings::open(base.join("userdata/settings.json"));
    let id = issue(&settings).await;
    let home = settings.prepare_codex_shadow_home(&id).unwrap();
    let record = registration_path(&base, &home);
    drop(home);
    fs::remove_file(&record).unwrap();
    assert!(CodexShadowHome::prepare_for_login(&base, &id).is_err());
    assert!(!record.exists());
}

fn registration_path(base: &Path, home: &CodexShadowHome) -> PathBuf {
    let generation = home.path().file_name().unwrap().to_str().unwrap();
    base.join("userdata/codex-shadows")
        .join(format!("account-{generation}"))
}

#[tokio::test]
async fn only_an_exclusive_login_can_confirm_the_first_verified_account() {
    let root = tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let settings = Settings::open(base.join("userdata/settings.json"));
    let id = issue(&settings).await;
    let email = "a@example.test";
    let workspace = "fixture-workspace";
    let ordinary = settings.prepare_codex_shadow_home(&id).unwrap();
    let record = registration_path(&base, &ordinary);
    let initial = fs::read(&record).unwrap();
    assert_eq!(fs::metadata(&record).unwrap().mode() & 0o777, 0o600);
    assert!(!initial.is_empty());
    assert!(ordinary.confirm_account(email, workspace).is_err());
    drop(ordinary);
    let shared = settings.open_codex_shadow_home(&id).unwrap();
    assert!(shared.confirm_account(email, workspace).is_err());
    assert!(CodexShadowHome::prepare_for_login(&base, &id).is_err());
    drop(shared);
    // A failed or interrupted login leaves the durable pending state intact.
    let login = CodexShadowHome::prepare_for_login(&base, &id).unwrap();
    for (e, w) in [
        ("", workspace),
        (email, ""),
        (" ", workspace),
        (email, "ws\n"),
        ("a b", workspace),
    ] {
        assert!(login.confirm_account(e, w).is_err());
    }
    assert_eq!(fs::read(&record).unwrap(), initial);
    drop(login);
    let login = CodexShadowHome::prepare_for_login(&base, &id).unwrap();
    let directory = fs::File::open(record.parent().unwrap()).unwrap();
    directory.try_lock().unwrap();
    assert!(login.confirm_account(email, workspace).is_err());
    drop(directory);
    assert_eq!(fs::read(&record).unwrap(), initial);
    login.confirm_account(email, workspace).unwrap();
    let bound = fs::read_to_string(&record).unwrap();
    assert_ne!(bound.as_bytes(), initial);
    assert!(!bound.contains(email) && !bound.contains(workspace));
    let inode = fs::metadata(&record).unwrap().ino();
    drop(login);
    let retry = CodexShadowHome::prepare_for_login(&base, &id).unwrap();
    retry.confirm_account(email, workspace).unwrap();
    assert!(retry.confirm_account(email, "other-workspace").is_err());
    assert!(retry.confirm_account("b@example.test", workspace).is_err());
    drop(retry);
    assert_eq!(fs::metadata(&record).unwrap().ino(), inode);
    assert_eq!(fs::read_to_string(&record).unwrap(), bound);
    let restarted = Settings::open(settings.path());
    let lease = restarted.open_codex_shadow_home(&id).unwrap();
    lease.confirm_account(email, workspace).unwrap();
    assert!(lease.confirm_account(email, "other-workspace").is_err());
    for part in bound.lines() {
        assert!(!restarted.current().to_string().contains(part));
    }
    restarted
        .update(&json!({"providerInstanceMutation":{"operation":"remove","instanceId":id}}))
        .await
        .unwrap();
    assert!(lease.confirm_account(email, workspace).is_err());
}

#[tokio::test]
async fn registration_cannot_be_copied_truncated_or_linked() {
    let root = tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let settings = Settings::open(base.join("userdata/settings.json"));
    let other_id = issue(&settings).await;
    let other = CodexShadowHome::prepare_for_login(&base, &other_id).unwrap();
    let foreign = registration_path(&base, &other);
    for damage in [
        "foreign",
        "empty",
        "broken",
        "link",
        "hardlink",
        "permissions",
        "missing",
    ] {
        let id = issue(&settings).await;
        let home = CodexShadowHome::prepare_for_login(&base, &id).unwrap();
        let file = registration_path(&base, &home);
        home.confirm_account("a@example.test", "workspace").unwrap();
        match damage {
            "foreign" => {
                fs::copy(&foreign, &file).unwrap();
            }
            "empty" => fs::write(&file, []).unwrap(),
            "broken" => fs::write(&file, "pending\ninvalid").unwrap(),
            "link" => {
                fs::remove_file(&file).unwrap();
                symlink(&foreign, &file).unwrap();
            }
            "hardlink" => fs::hard_link(&file, base.join("linked-record")).unwrap(),
            "permissions" => fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap(),
            _ => fs::remove_file(&file).unwrap(),
        }
        assert!(
            home.confirm_account("a@example.test", "workspace").is_err(),
            "{damage}"
        );
        drop(home);
        assert!(
            CodexShadowHome::prepare_for_login(&base, &id).is_err(),
            "{damage}"
        );
        let shared = settings.open_codex_shadow_home(&id).unwrap();
        assert!(
            shared
                .confirm_account("a@example.test", "workspace")
                .is_err(),
            "{damage}"
        );
    }
}

#[tokio::test]
async fn an_interrupted_home_cannot_publish_without_its_original_pending_record() {
    let (root, settings, id) = setup().await;
    let mut state = State::read(settings.path(), &id).unwrap();
    state.stage().unwrap();
    let binding = state.binding().unwrap();
    let path = state.path(binding);
    let record = root
        .path()
        .join("codex-shadows")
        .join(format!("account-{}", binding.generation));
    fs::remove_file(&record).unwrap();
    drop(state);
    assert!(settings.prepare_codex_shadow_home(&id).is_err());
    assert!(!record.exists() && !path.exists());
}

#[tokio::test]
async fn concurrent_confirmations_of_distinct_accounts_have_one_winner() {
    let root = tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let settings = Settings::open(base.join("userdata/settings.json"));
    let id = issue(&settings).await;
    let home = CodexShadowHome::prepare_for_login(&base, &id).unwrap();
    let record = registration_path(&base, &home);
    // An interrupted write before rename leaves only a temporary file.
    fs::write(record.with_file_name(".register-interrupted"), "partial").unwrap();
    drop(home);
    let home = CodexShadowHome::prepare_for_login(&base, &id).unwrap();
    let barrier = &std::sync::Barrier::new(2);
    let accounts = [("a@example.test", "xy"), ("a@example.testx", "y")];
    let reference = &home;
    let confirmed = std::thread::scope(|scope| {
        accounts
            .map(|(email, workspace)| {
                scope.spawn(move || {
                    barrier.wait();
                    reference.confirm_account(email, workspace).is_ok()
                })
            })
            .map(|thread| thread.join().unwrap())
    });
    assert_ne!(confirmed[0], confirmed[1]);
    drop(home);
    let shared = settings.open_codex_shadow_home(&id).unwrap();
    assert_eq!(
        accounts.map(|(email, workspace)| shared.confirm_account(email, workspace).is_ok()),
        confirmed
    );
}
