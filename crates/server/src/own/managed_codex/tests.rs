use std::time::Duration;

use tokio::sync::Notify;

use super::*;

const INSTANCE: &str = "codex";
const SCOPE: &str = "chatgpt.tokens.use.direct";
const SECRET: &str = "fixture-token";

fn profile_key(client: &str) -> String {
    let fields = serde_json::to_vec(&json!([client, "fixture-subject", null])).unwrap();
    tern_server_wire::encoding::sha256_hex(&fields)
}

fn profile(client: &str, token: &str, expires_in: i64, scope: &str) -> serde_json::Value {
    json!({
        "clientId": client,
        "subject": "fixture-subject",
        "accessToken": token,
        "expiresAt": jiff::Timestamp::now().as_millisecond() + expires_in,
        "earliestRefreshAt": null,
        "scopes": [scope],
    })
}

fn save(scratch: &Path, contents: &serde_json::Value) {
    let name = crate::store::secrets::credential_name("codex-chatgpt", INSTANCE);
    crate::store::secrets::set(scratch, &name, contents.to_string().as_bytes()).unwrap();
}

fn selector(client: &str) -> Request {
    Request::new(INSTANCE.into(), "local".into(), profile_key(client)).unwrap()
}

fn grant(client: &str) -> Grant {
    Grant {
        _installation: None,
        instance: INSTANCE.into(),
        profile_key: profile_key(client),
    }
}

#[tokio::test]
async fn a_live_grant_reads_only_its_current_profile_with_the_sharing_scope() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let credentials = credentials::Credentials::new(
        scratch.path().into(),
        Arc::new(|_, _| Box::pin(async { panic!("fresh credentials should not renew") })),
    );
    let grants = Arc::new(Grants::new(credentials));
    let native = grants.listen(scratch.path(), "local").await.unwrap();
    let endpoint = native.endpoint();
    let chosen = "fixture-client";
    save(scratch.path(), &profile(chosen, SECRET, 120_000, SCOPE));

    assert!(
        managed_token::exchange(endpoint, &selector(chosen))
            .await
            .is_err()
    );
    grants.add("codex-1", grant(chosen));
    assert!(
        managed_token::exchange(endpoint, &selector("other-client"))
            .await
            .is_err()
    );
    let token = managed_token::exchange(endpoint, &selector(chosen))
        .await
        .unwrap();
    assert_eq!(token.expose(), SECRET);

    // The session cannot silently follow an active profile change in the saved envelope.
    save(
        scratch.path(),
        &json!({
            "activeClientId": "other-client",
            "sessions": [profile(chosen, SECRET, 120_000, SCOPE), profile("other-client", "fixture-other", 120_000, SCOPE)],
        }),
    );
    assert!(
        managed_token::exchange(endpoint, &selector(chosen))
            .await
            .is_err()
    );
    save(
        scratch.path(),
        &profile(chosen, SECRET, 120_000, "fixture-other-scope"),
    );
    assert!(
        managed_token::exchange(endpoint, &selector(chosen))
            .await
            .is_err()
    );
    grants.remove("codex-1");
    native.close().await;
}

#[tokio::test]
async fn renewal_rereads_the_saved_record_before_the_broker_answers() {
    let scratch = tempfile::tempdir().unwrap();
    let directory = scratch.path().to_owned();
    let chosen = "fixture-client";
    save(scratch.path(), &profile(chosen, "fixture-old", -1, SCOPE));
    let credentials = credentials::Credentials::new(
        scratch.path().into(),
        Arc::new(move |instance, expected| {
            let directory = directory.clone();
            Box::pin(async move {
                assert_eq!(instance, INSTANCE);
                assert_eq!(expected, profile_key(chosen));
                save(&directory, &profile(chosen, SECRET, 120_000, SCOPE));
                Ok(())
            })
        }),
    );
    let token = credentials.access(selector(chosen)).await.unwrap();
    assert_eq!(token.expose(), SECRET);
}

#[tokio::test]
async fn renewal_discards_a_token_after_the_grant_is_released() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let chosen = "fixture-client";
    save(scratch.path(), &profile(chosen, "fixture-old", -1, SCOPE));
    let started = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let renew = {
        let (started, finish) = (started.clone(), finish.clone());
        let directory = scratch.path().to_owned();
        Arc::new(move |_, _| -> futures_util::future::BoxFuture<'static, _> {
            let (started, finish, directory) = (started.clone(), finish.clone(), directory.clone());
            Box::pin(async move {
                started.notify_one();
                finish.notified().await;
                save(&directory, &profile(chosen, SECRET, 120_000, SCOPE));
                Ok(())
            })
        })
    };
    let credentials = credentials::Credentials::new(scratch.path().into(), renew);
    let grants = Arc::new(Grants::new(credentials));
    let native = grants.listen(scratch.path(), "local").await.unwrap();
    grants.add("codex-1", grant(chosen));

    let endpoint = native.endpoint().to_owned();
    let client =
        tokio::spawn(async move { managed_token::exchange(&endpoint, &selector(chosen)).await });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    grants.remove("codex-1");
    finish.notify_one();
    assert!(client.await.unwrap().is_err());
    native.close().await;
}

#[tokio::test]
async fn a_deferred_refresh_still_requires_an_unexpired_token() {
    let scratch = tempfile::tempdir().unwrap();
    let chosen = "fixture-client";
    let credentials = credentials::Credentials::new(
        scratch.path().into(),
        Arc::new(|_, _| Box::pin(async { panic!("the provider deferred renewal") })),
    );
    let mut saved = profile(chosen, SECRET, 30_000, SCOPE);
    saved["earliestRefreshAt"] = json!(jiff::Timestamp::now().as_millisecond() + 120_000);
    save(scratch.path(), &saved);
    assert_eq!(
        credentials.access(selector(chosen)).await.unwrap().expose(),
        SECRET
    );

    saved["expiresAt"] = json!(jiff::Timestamp::now().as_millisecond() - 1);
    save(scratch.path(), &saved);
    assert!(credentials.access(selector(chosen)).await.is_err());
}
