use super::*;
use tern_server_store::settings::Settings as Store;

fn no_sessions() -> StopSessions {
    Box::pin(async { Ok(()) })
}

async fn sign_in(instance: &Arc<dyn Instance>) {
    let flow = instance.auth().unwrap();
    flow.start("me", no_sessions(), None).await.unwrap();
    let waiting = until_phase(&flow, "waiting").await;
    let id = &waiting["flowId"];
    let answer = json!({ "flowId": id, "interactionId": id,
        "response": { "type": "credentials", "values": { "code": "4/the-code" } } });
    flow.respond("me", &answer).await.unwrap();
    until_phase(&flow, "succeeded").await;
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
            assert_eq!(instance.auth().is_some(), managed);
            instance.close();
            instance.snapshot().close();
        }
    }
}

#[tokio::test]
async fn a_failed_sign_out_keeps_both_profiles_and_a_retry_only_signs_out_its_own() {
    let fixture = Fixture::new();
    let config = json!({"setupMode": "managed", "binaryPath": fixture.agy()});
    let work = fixture
        .named_instance("antigravity_work", config.clone())
        .await;
    let other = fixture.named_instance("antigravity_other", config).await;
    sign_in(&work).await;
    sign_in(&other).await;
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
    for (marker, name, remaining) in [
        ("keep-logout-token", "antigravity-oauth-token", "original"),
        ("truncate-logout-token", "antigravity-oauth-token", "empty"),
        ("link-after-logout", "antigravity-oauth-token", "link"),
        ("", "antigravity-oauth-token-unified", "synthetic"),
        ("", "antigravity-oauth-token-unified-session", "synthetic"),
    ] {
        let fixture = Fixture::new();
        let instance = fixture
            .instance(json!({ "binaryPath": fixture.agy() }))
            .await;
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
    let instance = fixture
        .instance(json!({ "binaryPath": fixture.agy() }))
        .await;
    sign_in(&instance).await;
    let profile = antigravity_instance(&instance).unwrap().profile_directory();
    let token = profile.join("antigravity-acp/antigravity-oauth-token");
    let target = fixture.dir.path().join("preserved");
    std::fs::rename(&token, &target).unwrap();
    std::os::unix::fs::symlink(&target, &token).unwrap();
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
    assert!(token.is_symlink());
    instance.close();
    instance.snapshot().close();
}

#[tokio::test]
async fn a_linked_managed_profile_cannot_send_acp_logout() {
    let fixture = Fixture::new();
    let instance = fixture
        .instance(json!({ "binaryPath": fixture.agy() }))
        .await;
    sign_in(&instance).await;
    let profile = antigravity_instance(&instance).unwrap().profile_directory();
    let target = fixture.dir.path().join("linked-profile");
    std::fs::rename(&profile, &target).unwrap();
    std::os::unix::fs::symlink(&target, &profile).unwrap();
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
    let config = json!({"setupMode": "managed", "binaryPath": fixture.agy()});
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
