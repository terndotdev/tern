use super::*;
use serde_json::json;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::Arc;
use tempfile::{TempDir, tempdir};

mod registration;

async fn setup() -> (TempDir, Arc<Settings>, String) {
    let root = tempdir().unwrap();
    let settings = Settings::open(root.path().join("settings.json"));
    let id = issue(&settings).await;
    (root, settings, id)
}

async fn issue(s: &Settings) -> String {
    s.create_codex_shadow("Work", &Uuid::new_v4().to_string())
        .await
        .unwrap()
}

#[tokio::test]
async fn legacy_reservations_need_explicit_login_before_open_and_survive_restart() {
    let (root, s, id) = setup().await;
    let ledger = root.path().join("codex-shadows/instances.bin");
    let legacy = fs::read_to_string(&ledger).unwrap();
    assert!(!legacy.contains("\"home\""));
    assert!(s.open_codex_shadow_home(&id).is_err());
    assert!(s.prepare_codex_shadow_home("../work").is_err());
    assert!(!root.path().join(HOMES).exists());
    let before = s.current();
    let mut notices = s.subscribe();
    let login = s.prepare_codex_shadow_home(&id).unwrap();
    let path = login.path().to_owned();
    assert_eq!(
        path.parent().unwrap(),
        root.path().canonicalize().unwrap().join(HOMES)
    );
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o700);
    assert!(!s.path().exists());
    drop(login);
    let restarted = Settings::open(s.path());
    assert_eq!(restarted.current(), before);
    assert!(notices.try_recv().is_err());
    assert_eq!(restarted.open_codex_shadow_home(&id).unwrap().path(), path);
    // An old, unbound backup cannot recover an orphan by guessing its path.
    fs::write(ledger, legacy).unwrap();
    assert!(s.open_codex_shadow_home(&id).is_err());
    assert_ne!(s.prepare_codex_shadow_home(&id).unwrap().path(), path);
    assert!(path.exists());
}

#[tokio::test]
async fn helpers_exclude_turns_only_on_the_same_home_and_deletion_revokes_handles() {
    let (_root, s, id) = setup().await;
    let helper = s.prepare_codex_shadow_home(&id).unwrap();
    let other = Settings::open(s.path());
    assert!(other.prepare_codex_shadow_home(&id).is_err());
    assert!(other.open_codex_shadow_home(&id).is_err());
    let second = issue(&s).await;
    let independent = other.prepare_codex_shadow_home(&second).unwrap();
    assert_ne!(helper.path(), independent.path());
    drop(helper);
    let first = s.open_codex_shadow_home(&id).unwrap();
    let next = other.open_codex_shadow_home(&id).unwrap();
    assert!(s.prepare_codex_shadow_home(&id).is_err());
    s.update(&json!({"providerInstanceMutation":{"operation":"remove","instanceId":id}}))
        .await
        .unwrap();
    assert!(first.revalidate().is_err());
    assert!(next.revalidate().is_err());
    assert!(first.path().exists());
    assert!(other.current()["providerInstances"].get(&id).is_some());
    drop((first, next));
    assert!(other.prepare_codex_shadow_home(&id).is_err());
    assert!(other.open_codex_shadow_home(&id).is_err());
    independent.revalidate().unwrap();
}

#[tokio::test]
async fn only_the_helper_finishes_the_recorded_rename_after_interruption() {
    for renamed in [false, true] {
        let (_root, s, id) = setup().await;
        let mut state = State::read(s.path(), &id).unwrap();
        state.stage().unwrap();
        let b = state.binding().unwrap();
        let final_path = state.path(b);
        let stage = final_path.with_file_name(format!(".pending-{}", b.generation));
        if renamed {
            fs::rename(stage, &final_path).unwrap();
        }
        drop(state);
        let reopened = Settings::open(s.path());
        assert!(reopened.open_codex_shadow_home(&id).is_err());
        assert_eq!(
            reopened.prepare_codex_shadow_home(&id).unwrap().path(),
            final_path
        );
        assert_eq!(s.open_codex_shadow_home(&id).unwrap().path(), final_path);
    }
}

#[tokio::test]
async fn pending_reservation_rejects_missing_or_ambiguous_sources() {
    for damage in ["missing", "collision", "link", "marker"] {
        let (root, s, id) = setup().await;
        let mut state = State::read(s.path(), &id).unwrap();
        state.stage().unwrap();
        let b = state.binding().unwrap();
        let final_path = state.path(b);
        let stage = final_path.with_file_name(format!(".pending-{}", b.generation));
        drop(state);
        match damage {
            "missing" => fs::rename(&stage, root.path().join("lost")).unwrap(),
            "collision" => fs::create_dir(&final_path).unwrap(),
            "link" => {
                fs::rename(&stage, &final_path).unwrap();
                symlink(&final_path, &stage).unwrap();
            }
            _ => fs::remove_file(stage.join(MARKER)).unwrap(),
        }
        assert!(s.prepare_codex_shadow_home(&id).is_err());
        assert!(s.open_codex_shadow_home(&id).is_err());
        if damage == "collision" {
            assert!(stage.exists() && final_path.read_dir().unwrap().next().is_none());
        }
    }
}

#[tokio::test]
async fn changed_paths_and_replaced_markers_never_rebind_a_ready_home() {
    for damage in [
        "lost",
        "replaced",
        "marker",
        "marker-link",
        "home-link",
        "root-link",
        "ledger-link",
        "ledger-file",
        "mode",
        "parent-mode",
        "hardlink",
    ] {
        let (root, s, id) = setup().await;
        let lease = s.prepare_codex_shadow_home(&id).unwrap();
        let path = lease.path();
        let moved = root.path().join("moved");
        let marker = path.join(MARKER);
        let redirect = |p: &Path| {
            fs::rename(p, &moved).unwrap();
            symlink(&moved, p).unwrap();
        };
        match damage {
            "lost" => fs::rename(path, &moved).unwrap(),
            "replaced" => {
                fs::rename(path, &moved).unwrap();
                fs::create_dir(path).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
                fs::rename(moved.join(MARKER), &marker).unwrap();
            }
            "marker" => fs::write(marker, [0; 16]).unwrap(),
            "marker-link" => redirect(&marker),
            "home-link" => redirect(path),
            "root-link" => redirect(path.parent().unwrap()),
            "ledger-link" => redirect(&root.path().join("codex-shadows")),
            "ledger-file" => redirect(&root.path().join("codex-shadows/instances.bin")),
            "mode" => fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap(),
            "parent-mode" => {
                fs::set_permissions(root.path(), fs::Permissions::from_mode(0o777)).unwrap()
            }
            _ => fs::hard_link(marker, &moved).unwrap(),
        }
        assert!(lease.revalidate().is_err(), "{damage}");
        drop(lease);
        assert!(s.prepare_codex_shadow_home(&id).is_err(), "{damage}");
        assert!(s.open_codex_shadow_home(&id).is_err(), "{damage}");
    }
}

#[tokio::test]
async fn simultaneous_helpers_cannot_issue_two_homes() {
    let (root, s, id) = setup().await;
    let barrier = std::sync::Barrier::new(2);
    let homes = std::thread::scope(|scope| {
        let login = || {
            barrier.wait();
            s.prepare_codex_shadow_home(&id)
        };
        let first = scope.spawn(login);
        let second = scope.spawn(login);
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(homes.iter().filter(|home| home.is_ok()).count(), 1);
    assert_eq!(root.path().join(HOMES).read_dir().unwrap().count(), 1);
    drop(homes);
    s.open_codex_shadow_home(&id).unwrap().revalidate().unwrap();
}

#[tokio::test]
async fn stale_cache_cannot_authorize_a_replaced_ledger_directory() {
    let (root, s, id) = setup().await;
    let lease = s.prepare_codex_shadow_home(&id).unwrap();
    let ledger = root.path().join("codex-shadows");
    let moved = root.path().join("moved");
    fs::rename(&ledger, &moved).unwrap();
    fs::create_dir(&ledger).unwrap();
    fs::set_permissions(&ledger, fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(moved.join("instances.bin"), ledger.join("instances.bin")).unwrap();
    assert!(lease.revalidate().is_err());
    drop(lease);
    assert!(s.prepare_codex_shadow_home(&id).is_err());
    assert!(s.open_codex_shadow_home(&id).is_err());
}

#[tokio::test]
async fn login_entry_never_migrates_inline_settings_even_on_rejection() {
    let root = tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let data = base.join("userdata");
    let path = data.join("settings.json");
    let s = Settings::open(&path);
    let id = issue(&s).await;
    let secrets = crate::secrets::dir(&data);
    fs::create_dir(&secrets).unwrap();
    fs::write(secrets.join("fixture"), "unchanged").unwrap();
    let inline = r#"{"providerInstances":{"fixture":{"driver":"antigravity","config":{"apiKey":"fixture-only"}}}}"#;
    fs::write(&path, inline).unwrap();
    let missing = format!("codex_shadow_{}", Uuid::new_v4());
    for requested in [&missing, &id] {
        let login = CodexShadowHome::prepare_for_login(&base, requested);
        assert_eq!(login.is_ok(), requested == &id);
        assert_eq!(fs::read_to_string(&path).unwrap(), inline);
        assert_eq!(fs::read_dir(&secrets).unwrap().count(), 1);
        assert_eq!(
            fs::read_to_string(secrets.join("fixture")).unwrap(),
            "unchanged"
        );
    }
}

#[tokio::test]
async fn login_needs_an_existing_absolute_server_base_and_its_own_reservation() {
    let root = tempdir().unwrap();
    let parent = root.path().canonicalize().unwrap();
    let base = parent.join("server");
    let other = parent.join("other");
    let s = Settings::open(base.join("userdata/settings.json"));
    let id = issue(&s).await;
    let missing = parent.join("absent");
    let alias = parent.join("alias");
    symlink(&base, &alias).unwrap();
    let via_link = parent.join("via-link");
    symlink(&parent, &via_link).unwrap();
    let foreign = Settings::open(other.join("userdata/settings.json"));
    issue(&foreign).await;
    let empty = parent.join("empty");
    fs::create_dir(&empty).unwrap();
    let linked_data = parent.join("linked-data");
    fs::create_dir(&linked_data).unwrap();
    symlink(base.join("userdata"), linked_data.join("userdata")).unwrap();
    for bad in [
        missing.clone(),
        empty.clone(),
        alias,
        via_link.join("server"),
        linked_data,
        other.clone(),
        PathBuf::from("server"),
        other.join("../server"),
    ] {
        assert!(CodexShadowHome::prepare_for_login(&bad, &id).is_err());
    }
    assert!(!missing.exists());
    assert!(!empty.join("userdata").exists());
    for dir in [&base, &other] {
        assert!(!dir.join("userdata").join(HOMES).exists());
    }
    for dir in [base.clone(), base.join("userdata")] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(CodexShadowHome::prepare_for_login(&base, &id).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let login = CodexShadowHome::prepare_for_login(&base, &id).unwrap();
    login.revalidate().unwrap();
    assert!(s.open_codex_shadow_home(&id).is_err());
    assert!(CodexShadowHome::prepare_for_login(&base, &id).is_err());
    drop(login);
    let turn = s.open_codex_shadow_home(&id).unwrap();
    assert!(CodexShadowHome::prepare_for_login(&base, &id).is_err());
    drop(turn);
    s.update(&json!({"providerInstanceMutation":{"operation":"remove","instanceId":id}}))
        .await
        .unwrap();
    assert!(CodexShadowHome::prepare_for_login(&base, &id).is_err());
}

#[tokio::test]
async fn login_detects_a_replaced_server_base_even_if_userdata_is_moved_back() {
    let root = tempdir().unwrap();
    let parent = root.path().canonicalize().unwrap();
    let base = parent.join("server");
    let moved = parent.join("moved");
    let s = Settings::open(base.join("userdata/settings.json"));
    let id = issue(&s).await;
    let login = CodexShadowHome::prepare_for_login(&base, &id).unwrap();
    fs::rename(&base, &moved).unwrap();
    fs::create_dir(&base).unwrap();
    fs::rename(moved.join("userdata"), base.join("userdata")).unwrap();
    assert!(login.revalidate().is_err());
}
