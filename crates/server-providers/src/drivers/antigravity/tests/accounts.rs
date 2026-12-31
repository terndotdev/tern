use super::*;
use tern_server_paths::links;
use tern_server_paths::testing::link;
use tern_server_store::settings::Settings as Store;

pub(super) fn no_sessions() -> StopSessions {
    Box::pin(async { Ok(()) })
}

async fn sign_in(instance: &Arc<dyn Instance>) {
    sign_in_with(instance, "4/the-code", "succeeded").await;
}

pub(super) async fn answer(flow: &AuthFlow, waiting: &Value, code: &str) {
    let id = &waiting["flowId"];
    let answer = json!({ "flowId": id, "interactionId": id,
        "response": { "type": "credentials", "values": { "code": code } } });
    flow.respond("me", &answer).await.unwrap();
}

pub(super) async fn sign_in_with(instance: &Arc<dyn Instance>, code: &str, phase: &str) -> Value {
    let flow = instance.auth().unwrap();
    flow.start("me", no_sessions(), None).await.unwrap();
    let waiting = until_phase(&flow, "waiting").await;
    answer(&flow, &waiting, code).await;
    until_phase(&flow, phase).await
}

#[tokio::test]
async fn reopening_the_server_keeps_added_profiles_managed_and_leaves_old_modes_alone() {
    for local in [true, false] {
        let fixture = Fixture::with_settings(&json!({"providerInstances": {
            "antigravity": {"driver": "antigravity"},
            "older": {"driver": "antigravity", "config": {"setupMode": "existing"}},
            "codex": {"driver": "codex"}
        }}));
        let path = fixture.host.state_dir.join("settings.json");
        let store = Store::open_with_local_provider_defaults(&path, local);
        let before = store.current()["providerInstances"].clone();
        let added = json!({"driver": "antigravity", "displayName": "Google - Work",
            "enabled": true, "config": {"setupMode": "managed"}});
        store
            .update(&json!({"patch": {}, "providerInstanceMutation": {
                "operation": "upsert", "instanceId": "antigravity_work", "instance": added
            }}))
            .await
            .unwrap();
        drop(store);
        let reopened = Store::open_with_local_provider_defaults(&path, local);
        let mut saved = reopened.current()["providerInstances"].clone();
        assert_eq!(
            saved.as_object_mut().unwrap().remove("antigravity_work"),
            Some(added.clone())
        );
        assert_eq!(saved, before);
        for (id, mut entry, managed) in [
            ("antigravity", saved["antigravity"].clone(), !local),
            ("older", saved["older"].clone(), false),
            ("antigravity_work", added, true),
        ] {
            reopened.apply_provider_defaults(&mut entry);
            let instance = fixture.named_instance(id, entry["config"].clone()).await;
            assert_eq!(antigravity_instance(&instance).unwrap().managed(), managed);
            instance.close();
            instance.snapshot().close();
        }
    }
}

#[tokio::test]
async fn a_failed_sign_out_keeps_both_profiles_and_a_retry_only_signs_out_its_own() {
    let fixture = Fixture::new();
    let config = json!({"setupMode": "managed", "binaryPath": fixture.agy});
    let work = fixture
        .named_instance("antigravity_work", config.clone())
        .await;
    let other = fixture.named_instance("antigravity_other", config).await;
    sign_in(&work).await;
    sign_in_with(&other, "4/other-code", "succeeded").await;
    let profile = |i: &Arc<dyn Instance>| antigravity_instance(i).unwrap().profile_directory();
    assert_ne!(profile(&work), profile(&other));
    let marker = profile(&work).join("refuse-logout");
    std::fs::write(&marker, "").unwrap();
    let flow = work.auth().unwrap();
    let error = flow.logout(no_sessions()).await.unwrap_err();
    assert_eq!(error.detail, "Antigravity sign-out failed. Try again.");
    assert_eq!(flow.current()["phase"], "failed");
    for instance in [&work, &other] {
        assert_eq!(instance.snapshot().get()["auth"]["status"], "authenticated");
    }
    std::fs::remove_file(marker).unwrap();
    flow.logout(no_sessions()).await.unwrap();
    assert_eq!(work.snapshot().get()["auth"]["status"], "unauthenticated");
    assert_eq!(other.snapshot().get()["auth"]["status"], "authenticated");
    other.auth().unwrap().logout(no_sessions()).await.unwrap();
    assert!(!fixture.home().join(".gemini").exists());
    for instance in [work, other] {
        instance.close();
        instance.snapshot().close();
    }
}

#[tokio::test]
async fn a_successful_acp_logout_requires_all_google_stores_to_be_absent() {
    what_a_logout_leaves_refuses_it(&[
        ("keep-logout-token", "antigravity-oauth-token", "original"),
        ("truncate-logout-token", "antigravity-oauth-token", "empty"),
        ("", "antigravity-oauth-token-unified", "synthetic"),
        ("", "antigravity-oauth-token-unified-session", "synthetic"),
    ])
    .await;
}

#[tokio::test]
async fn a_successful_acp_logout_requires_that_no_link_is_left() {
    // The agy of the test makes such a link too, and cannot say why it may not.
    let scratch = tempfile::tempdir().unwrap();
    link(Path::new("missing"), &scratch.path().join("link")).unwrap();
    what_a_logout_leaves_refuses_it(&[("link-after-logout", "antigravity-oauth-token", "link")])
        .await;
}

/// Each `cases` entry has the file that tells the test's agy what to leave, the name of what is
/// left and what it holds.
async fn what_a_logout_leaves_refuses_it(cases: &[(&str, &str, &str)]) {
    for &(marker, name, remaining) in cases {
        let fixture = Fixture::new();
        let instance = fixture.instance(json!({ "binaryPath": fixture.agy })).await;
        sign_in(&instance).await;
        let snapshot = instance.snapshot();
        let before = snapshot.get();
        let profile = antigravity_instance(&instance).unwrap().profile_directory();
        let directory = profile.join("antigravity-acp");
        let token = directory.join("antigravity-oauth-token");
        let original = std::fs::read(&token).unwrap();
        let leftover = directory.join(name);
        if marker.is_empty() {
            std::fs::write(&leftover, remaining).unwrap();
        } else {
            std::fs::write(profile.join(marker), "").unwrap();
        }

        let flow = instance.auth().unwrap();
        let error = flow.logout(no_sessions()).await.unwrap_err();
        assert!(error.detail.contains("could not confirm Google sign-out"));
        assert_eq!(fixture.count("acp:logout"), 1);
        assert_eq!(flow.current()["phase"], "failed");
        assert_eq!(snapshot.get()["auth"], before["auth"]);
        assert_eq!(snapshot.get()["models"], before["models"]);
        match remaining {
            "link" => assert_eq!(std::fs::read_link(&leftover).unwrap(), Path::new("missing")),
            "original" => assert_eq!(std::fs::read(&leftover).unwrap(), original),
            "empty" => assert!(std::fs::read(&leftover).unwrap().is_empty()),
            text => {
                assert_eq!(std::fs::read_to_string(&leftover).unwrap(), text);
                assert!(!token.exists());
            }
        }
        instance.close();
        snapshot.close();
    }
}

#[tokio::test]
async fn a_linked_token_cannot_send_acp_logout() {
    let fixture = Fixture::new();
    let instance = fixture.instance(json!({ "binaryPath": fixture.agy })).await;
    sign_in(&instance).await;
    let profile = antigravity_instance(&instance).unwrap().profile_directory();
    let token = profile.join("antigravity-acp/antigravity-oauth-token");
    let target = fixture.dir.path().join("preserved");
    std::fs::rename(&token, &target).unwrap();
    link(&target, &token).unwrap();
    let before = std::fs::read(&target).unwrap();
    assert!(
        instance
            .auth()
            .unwrap()
            .logout(no_sessions())
            .await
            .is_err()
    );
    assert_eq!(fixture.count("acp:logout"), 0);
    assert_eq!(std::fs::read(&target).unwrap(), before);
    assert!(links::leads_to(&token, &target).unwrap());
    instance.close();
    instance.snapshot().close();
}

#[tokio::test]
async fn a_linked_managed_profile_cannot_send_acp_logout() {
    let fixture = Fixture::new();
    let instance = fixture.instance(json!({ "binaryPath": fixture.agy })).await;
    sign_in(&instance).await;
    let profile = antigravity_instance(&instance).unwrap().profile_directory();
    let target = fixture.dir.path().join("linked-profile");
    std::fs::rename(&profile, &target).unwrap();
    link(&target, &profile).unwrap();
    let token = target.join("antigravity-acp/antigravity-oauth-token");
    let before = std::fs::read(&token).unwrap();

    let flow = instance.auth().unwrap();
    let error = flow.logout(no_sessions()).await.unwrap_err();
    assert!(error.detail.contains("could not confirm Google sign-out"));
    assert_eq!(fixture.count("acp:logout"), 0);
    assert_eq!(std::fs::read(&token).unwrap(), before);
    assert_eq!(instance.snapshot().get()["auth"]["status"], "authenticated");
    instance.close();
    instance.snapshot().close();
}

#[tokio::test]
async fn an_instance_retired_while_sessions_stop_cannot_sign_out_its_successor() {
    let fixture = Arc::new(Fixture::new());
    let config = json!({"setupMode": "managed", "binaryPath": fixture.agy});
    let old = fixture.instance(config.clone()).await;
    sign_in(&old).await;
    let flow = old.auth().unwrap();
    let retired = old.clone();
    let driver = fixture.clone();
    let (send, receive) = tokio::sync::oneshot::channel();
    let result = flow
        .logout(Box::pin(async move {
            retired.close();
            let replacement = driver.instance(config).await;
            assert!(send.send(replacement).is_ok());
            Ok(())
        }))
        .await;
    assert!(result.is_err());
    assert_eq!(fixture.count("acp:logout"), 0);
    old.snapshot().close();
    let replacement = receive.await.unwrap();
    replacement
        .auth()
        .unwrap()
        .logout(no_sessions())
        .await
        .unwrap();
    assert_eq!(fixture.count("acp:logout"), 1);
    replacement.close();
    replacement.snapshot().close();
}

fn token(instance: &Arc<dyn Instance>) -> PathBuf {
    profile(instance).join("antigravity-acp/antigravity-oauth-token")
}

fn profile(instance: &Arc<dyn Instance>) -> PathBuf {
    antigravity_instance(instance).unwrap().profile_directory()
}

#[tokio::test]
async fn profile_email_and_session_tier_follow_each_managed_account_after_reopening() {
    let fixture = Fixture::new();
    let config = json!({"setupMode": "managed"});
    let a = fixture.named_instance("a", config.clone()).await;
    let b = fixture.named_instance("b", config.clone()).await;
    sign_in(&a).await;
    sign_in_with(&b, "4/other-code", "succeeded").await;
    for (instance, email, tier) in [
        (a, "me@example.com", "Google AI Pro"),
        (b, "other@example.com", "Google AI Ultra"),
    ] {
        let auth = &instance.snapshot().get()["auth"];
        assert_eq!(auth["email"], email);
        assert_eq!(auth["label"], tier);
        instance.close();
        instance.snapshot().close();
    }
    let a = fixture.named_instance("a", config.clone()).await;
    let b = fixture.named_instance("b", config).await;
    assert_eq!(a.snapshot().get()["auth"]["email"], "me@example.com");
    assert_eq!(b.snapshot().get()["auth"]["email"], "other@example.com");
    assert!(a.snapshot().get()["auth"].get("label").is_none());
    a.refresh_models().unwrap().await.unwrap();
    assert_eq!(a.snapshot().get()["auth"]["label"], "Google AI Pro");
    std::fs::write(profile(&a).join("no-tier"), "").unwrap();
    a.refresh_models().unwrap().await.unwrap();
    let current = a.snapshot().get();
    assert_eq!(current["auth"]["email"], "me@example.com");
    assert!(current["auth"].get("label").is_none());
    for instance in [a, b] {
        instance.close();
        instance.snapshot().close();
    }
}

#[tokio::test]
async fn two_overlapping_google_logins_only_sign_out_the_duplicate() {
    let fixture = Fixture::new();
    let config = json!({"setupMode": "managed"});
    let a = fixture.named_instance("first", config.clone()).await;
    let b = fixture.named_instance("duplicate", config).await;
    let first = a.auth().unwrap();
    let second = b.auth().unwrap();
    first.start("me", no_sessions(), None).await.unwrap();
    second.start("me", no_sessions(), None).await.unwrap();
    let first_waiting = until_phase(&first, "waiting").await;
    let second_waiting = until_phase(&second, "waiting").await;
    tokio::join!(
        answer(&first, &first_waiting, "4/the-code"),
        answer(&second, &second_waiting, "4/the-code"),
    );
    let (kept, rejected, failed, kept_id) = tokio::select! {
        state = until_phase(&first, "failed") => {
            until_phase(&second, "succeeded").await;
            (&b, &a, state, "duplicate")
        }
        state = until_phase(&second, "failed") => {
            until_phase(&first, "succeeded").await;
            (&a, &b, state, "first")
        }
    };
    let message = failed["message"].as_str().unwrap();
    assert!(message.contains(&format!("connected to {kept_id}")));
    assert!(message.contains("new sign-in was signed out"));
    assert!(!token(rejected).exists());
    let persisted: Value = serde_json::from_slice(&std::fs::read(token(kept)).unwrap()).unwrap();
    assert_eq!(persisted["id_token_email"], "me@example.com");
    assert_eq!(fixture.count("acp:logout"), 1);
    for instance in [a, b] {
        instance.close();
        instance.snapshot().close();
    }
}

#[tokio::test]
async fn duplicate_cleanup_preserves_a_previous_or_replaced_store_and_reports_refusal() {
    for (marker, attempted) in [
        ("preexisting", false),
        ("replace-on-session", false),
        ("refuse-logout", true),
        ("keep-logout-token", true),
    ] {
        let fixture = Fixture::new();
        let config = json!({"setupMode": "managed"});
        let a = fixture.named_instance("first", config.clone()).await;
        let b = fixture.named_instance("duplicate", config).await;
        sign_in(&a).await;
        let original = std::fs::read(token(&a)).unwrap();
        if marker == "preexisting" {
            std::fs::create_dir_all(token(&b).parent().unwrap()).unwrap();
            std::fs::write(token(&b), &original).unwrap();
        } else {
            std::fs::create_dir_all(profile(&b)).unwrap();
            std::fs::write(profile(&b).join(marker), "").unwrap();
        }
        let failed = sign_in_with(&b, "4/the-code", "failed").await;
        let message = failed["message"].as_str().unwrap();
        assert!(message.contains("connected to first"));
        assert!(message.contains("could not safely confirm sign-out"));
        assert!(token(&b).is_file());
        assert_eq!(std::fs::read(token(&a)).unwrap(), original);
        assert_eq!(fixture.count("acp:logout") != 0, attempted);
        for instance in [a, b] {
            instance.close();
            instance.snapshot().close();
        }
    }
}

#[tokio::test]
async fn ambiguous_missing_or_replaced_stores_fail_managed_sign_in() {
    for marker in ["mixed-store", "no-email", "replace-on-session"] {
        let fixture = Fixture::new();
        let config = json!({"setupMode": "managed"});
        let a = fixture.named_instance("first", config.clone()).await;
        let b = fixture.named_instance("unconfirmed", config).await;
        sign_in(&a).await;
        std::fs::create_dir_all(profile(&b)).unwrap();
        std::fs::write(profile(&b).join(marker), "").unwrap();
        let (code, reason) = if marker == "replace-on-session" {
            ("4/other-code", "changed during verification")
        } else {
            ("4/the-code", "single Google account email")
        };
        let failure = sign_in_with(&b, code, "failed").await;
        assert!(failure["message"].as_str().unwrap().contains(reason));
        assert!(token(&b).exists());
        let snapshot = b.snapshot().get();
        assert!(snapshot["auth"].get("email").is_none());
        assert!(snapshot["auth"].get("label").is_none());
        assert_eq!(fixture.count("acp:logout"), 0);
        for instance in [a, b] {
            instance.close();
            instance.snapshot().close();
        }
    }
}

#[tokio::test]
async fn managed_google_removal_retries_failed_logout_without_losing_settings_or_other_profiles() {
    use crate::Registry;
    use crate::auth::{AuthService, Sessions, SessionsError};
    use futures_util::future::BoxFuture;

    struct NoLiveThreads;
    impl Sessions for NoLiveThreads {
        fn release(&self, ids: Vec<String>) -> BoxFuture<'static, Result<(), SessionsError>> {
            assert_eq!(ids, ["antigravity_work"]);
            Box::pin(async { Ok(()) })
        }
    }
    let f = Fixture::new();
    let settings = &f.host.settings;
    let id = "antigravity_work";
    let row = json!({"driver":"antigravity","enabled":true,"config":{"setupMode":"managed","binaryPath":f.agy}});
    for key in [id, "antigravity_other"] {
        settings.update(&json!({"providerInstanceMutation":{"operation":"create","instanceId":key,"instance":row}})).await.unwrap();
    }
    let registry = Registry::new(f.host.clone(), vec![f.driver.clone()]);
    registry.start().await;
    let service = AuthService::new(registry.clone(), Arc::new(NoLiveThreads));
    let work = registry.instance(id).unwrap();
    let other = registry.instance("antigravity_other").unwrap();
    sign_in(&work).await;
    sign_in_with(&other, "4/other-code", "succeeded").await;
    let profile = antigravity_instance(&work).unwrap().profile_directory();
    let other_profile = antigravity_instance(&other).unwrap().profile_directory();
    let marker = profile.join("refuse-logout");
    std::fs::write(&marker, "").unwrap();
    let expected = settings.for_client(&settings.current())["providerInstances"][id].clone();
    let error = service
        .remove_google(id, expected.clone())
        .await
        .unwrap_err();
    assert_eq!(error["detail"], "Antigravity sign-out failed. Try again.");
    assert_eq!(
        settings.for_client(&settings.current())["providerInstances"][id],
        expected
    );
    assert!(marker.exists());
    std::fs::remove_file(marker).unwrap();
    let after = service.remove_google(id, expected).await.unwrap();
    assert!(after["providerInstances"].get(id).is_none());
    assert!(!profile.exists());
    assert!(other_profile.exists());
    assert_eq!(other.snapshot().get()["auth"]["status"], "authenticated");
    assert!(!f.home().join(".gemini").exists());
    registry.close();
}

#[tokio::test]
async fn google_duplicate_of_the_existing_cli_keeps_the_users_profile() {
    let fixture = Fixture::new();
    fixture.sign_in("fake");
    let original = fixture
        .home()
        .join(".gemini/antigravity-cli/antigravity-oauth-token");
    let before = std::fs::read(&original).unwrap();
    let personal = fixture.instance(json!({"setupMode":"existing"})).await;
    personal.snapshot().start();
    until(personal.snapshot(), |row| {
        row["auth"]["email"] == "me@example.com"
    })
    .await;
    let added = fixture
        .named_instance("work", json!({"setupMode":"managed"}))
        .await;
    let failed = sign_in_with(&added, "4/the-code", "failed").await;
    assert!(
        failed["message"]
            .as_str()
            .unwrap()
            .contains("new sign-in was signed out")
    );
    assert!(!token(&added).exists());
    assert_eq!(std::fs::read(original).unwrap(), before);
    for instance in [personal, added] {
        instance.close();
        instance.snapshot().close();
    }
}
