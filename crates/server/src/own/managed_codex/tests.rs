use super::*;

#[tokio::test]
async fn renewal_requires_a_live_launch_grant() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let authorized = Broker::start(scratch.path(), "local".into(), |_| async {
        Token::new("fixture-token".into())
    })
    .await
    .unwrap();
    let grants = Arc::new(Grants::default());
    let native = grants.listen(scratch.path(), "local").await.unwrap();
    let request = |key: char| {
        Request::new("codex".into(), "local".into(), key.to_string().repeat(64)).unwrap()
    };
    let endpoint = native.endpoint();
    assert!(
        managed_token::exchange(endpoint, &request('1'))
            .await
            .is_err()
    );

    grants.add(
        "codex-1",
        Grant {
            _installation: None,
            instance: "codex".into(),
            profile_key: "1".repeat(64),
            endpoint: authorized.endpoint().to_owned(),
        },
    );
    assert!(
        managed_token::exchange(endpoint, &request('0'))
            .await
            .is_err()
    );
    let token = managed_token::exchange(endpoint, &request('1'))
        .await
        .unwrap();
    assert_eq!(token.expose(), "fixture-token");

    grants.remove("codex-1");
    assert!(
        managed_token::exchange(endpoint, &request('1'))
            .await
            .is_err()
    );
    native.close().await;
    authorized.close().await;
}

#[tokio::test]
async fn renewal_discards_a_token_after_the_grant_is_released() {
    use std::time::Duration;

    use tokio::sync::Notify;

    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let started = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let authorized = Broker::start(scratch.path(), "local".into(), {
        let (started, finish) = (started.clone(), finish.clone());
        move |_| {
            let (started, finish) = (started.clone(), finish.clone());
            async move {
                started.notify_one();
                finish.notified().await;
                Token::new("fixture-token".into())
            }
        }
    })
    .await
    .unwrap();
    let grants = Arc::new(Grants::default());
    let native = grants.listen(scratch.path(), "local").await.unwrap();
    grants.add(
        "codex-1",
        Grant {
            _installation: None,
            instance: "codex".into(),
            profile_key: "1".repeat(64),
            endpoint: authorized.endpoint().to_owned(),
        },
    );

    let endpoint = native.endpoint().to_owned();
    let client = tokio::spawn(async move {
        let request = Request::new("codex".into(), "local".into(), "1".repeat(64)).unwrap();
        managed_token::exchange(&endpoint, &request).await
    });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    grants.remove("codex-1");
    finish.notify_one();
    assert!(client.await.unwrap().is_err());
    native.close().await;
    authorized.close().await;
}
