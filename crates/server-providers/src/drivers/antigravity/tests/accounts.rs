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
