use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::testing::{FakeDriver, host, ready};

/// A sign-in that waits until it is cancelled, and whose sign-out command is `/logout`.
struct Waiting;

impl Authenticator for Waiting {
    fn methods(&self) -> BoxFuture<'static, Result<Vec<Value>, SetupError>> {
        Box::pin(async { Ok(vec![json!({ "id": "browser" })]) })
    }

    fn authenticate(
        &self,
        _method: String,
        _flow: FlowContext,
    ) -> BoxFuture<'static, Result<(), SetupError>> {
        Box::pin(futures_util::future::pending())
    }

    fn logout(&self) -> BoxFuture<'static, Result<Option<String>, SetupError>> {
        Box::pin(async { Ok(None) })
    }

    fn is_logout_prompt(&self, text: &str, has_attachments: bool) -> bool {
        text.trim() == "/logout" && !has_attachments
    }
}

#[derive(Default)]
struct Released(Mutex<Vec<Vec<String>>>);

impl Sessions for Released {
    fn release(
        &self,
        mut instance_ids: Vec<String>,
    ) -> BoxFuture<'static, Result<(), SessionsError>> {
        instance_ids.sort();
        self.0.lock().unwrap().push(instance_ids);
        Box::pin(async { Ok(()) })
    }
}

/// Two instances of one driver sharing a sign-in, and one of a driver without sign-in.
async fn service() -> (
    tempfile::TempDir,
    Arc<Registry>,
    Arc<AuthService>,
    Arc<Released>,
) {
    let dir = tempfile::tempdir().unwrap();
    let settings = json!({ "providerInstances": {
        "work": { "driver": "codex", "enabled": true },
        "plain": { "driver": "plain", "enabled": true },
    } });
    let codex = FakeDriver::new("codex", |id, _| ready("codex", id, "t"))
        .with_auth("home", Arc::new(Waiting));
    let plain = FakeDriver::new("plain", |id, _| ready("plain", id, "t"));
    let registry = Registry::new(
        host(dir.path(), &settings).unwrap(),
        vec![Arc::new(codex), Arc::new(plain)],
    );
    registry.start().await;
    let released = Arc::new(Released::default());
    let service = AuthService::new(registry.clone(), released.clone());
    (dir, registry, service, released)
}

#[tokio::test]
async fn a_sign_in_names_why_it_cannot_run() {
    let (_dir, registry, service, _) = service().await;
    let gone = service
        .start(&json!({ "instanceId": "gone" }), "alice")
        .await
        .unwrap_err();
    assert_eq!(
        gone.detail,
        "This provider instance is no longer available."
    );
    let plain = service
        .logout(&json!({ "instanceId": "plain" }))
        .await
        .unwrap_err();
    assert_eq!(
        plain.detail,
        "This provider does not support sign-in in tern."
    );
    assert_eq!(plain.to_value()["_tag"], "ProviderSetupError");
    registry.close();
}

#[tokio::test]
async fn a_sign_in_stops_the_sessions_of_every_instance_sharing_it_and_holds_the_others() {
    let (_dir, registry, service, released) = service().await;
    service
        .start(&json!({ "instanceId": "codex" }), "alice")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while released.0.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        *released.0.lock().unwrap(),
        [vec!["codex".to_owned(), "work".to_owned()]]
    );

    let refused = service
        .logout(&json!({ "instanceId": "work" }))
        .await
        .unwrap_err();
    assert_eq!(
        refused.detail,
        "Another provider instance is changing this shared sign-in. Finish or cancel it first."
    );
    registry.close();
}

#[tokio::test]
async fn only_a_person_signs_out_from_chat() {
    let (_dir, registry, service, released) = service().await;
    assert!(
        !service
            .try_handle_prompt_command("codex", "hello", false, true)
            .await
            .unwrap()
    );
    assert!(
        !service
            .try_handle_prompt_command("plain", "/logout", false, true)
            .await
            .unwrap()
    );
    let refused = service
        .try_handle_prompt_command("codex", "/logout", false, false)
        .await
        .unwrap_err();
    assert_eq!(
        refused.detail,
        "Only a person can sign out of a provider from chat. Sign out in Settings."
    );
    assert!(released.0.lock().unwrap().is_empty());
    assert!(
        service
            .try_handle_prompt_command("codex", "/logout", false, true)
            .await
            .unwrap()
    );
    assert_eq!(released.0.lock().unwrap().len(), 1);
    registry.close();
}

#[tokio::test]
async fn following_a_sign_in_fails_at_once_without_one() {
    let (_dir, registry, service, _) = service().await;
    assert!(
        service
            .subscribe(&json!({ "instanceId": "plain" }), "alice")
            .is_err()
    );
    let mut states = service
        .subscribe(&json!({ "instanceId": "codex" }), "alice")
        .unwrap();
    let first = states.next().await.unwrap().unwrap();
    assert_eq!(first["instanceId"], "codex");
    assert_eq!(first["phase"], "idle");
    registry.close();
}

#[tokio::test]
async fn account_selection_never_starts_other_authenticators() {
    let (_dir, registry, service, released) = service().await;
    for id in ["gone", "plain", "work"] {
        let input = json!({"instanceId":id,"methodId":"chatgpt-profile:oaiapp_b"});
        assert!(service.select_account(&input, "alice").await.is_err());
    }
    let flow = registry.instance("work").unwrap().auth().unwrap();
    flow.refresh_methods().await;
    assert!(flow.current().get("accounts").is_none());
    assert!(released.0.lock().unwrap().is_empty());
    registry.close();
}
