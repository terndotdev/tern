use super::*;

fn request(environment: &str, profile: char) -> Request {
    Request::new(
        "codex".into(),
        environment.into(),
        profile.to_string().repeat(64),
    )
    .unwrap()
}

#[tokio::test]
async fn checks_environment_and_profile_before_sending_a_token() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let broker = Broker::start(scratch.path(), "local".into(), |request| async move {
        if request.instance_id() == "codex" && request.profile_key() == "1".repeat(64) {
            Token::new("fixture-token".into())
        } else {
            Err(Error)
        }
    })
    .await
    .unwrap();

    let endpoint = broker.endpoint().to_owned();
    assert!(
        exchange(&endpoint, &request("wrong-environment", '1'))
            .await
            .is_err()
    );
    assert!(exchange(&endpoint, &request("local", '0')).await.is_err());
    let token = exchange(&endpoint, &request("local", '1')).await.unwrap();
    assert_eq!(token.expose(), "fixture-token");

    let directory = endpoint.parent().unwrap().to_owned();
    broker.close().await;
    assert!(!endpoint.exists());
    assert!(!directory.exists());
}

#[tokio::test]
async fn refuses_an_insecure_parent_and_symlinked_endpoint() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let shared = scratch.path().join("shared");
    fs::create_dir(&shared).unwrap();
    fs::set_permissions(&shared, Permissions::from_mode(0o777)).unwrap();
    assert!(
        Broker::start(&shared, "local".into(), |_| async {
            Token::new("fixture-token".into())
        })
        .await
        .is_err()
    );

    let broker = Broker::start(scratch.path(), "local".into(), |_| async {
        Token::new("fixture-token".into())
    })
    .await
    .unwrap();
    let alias = scratch.path().join(SOCKET_NAME);
    std::os::unix::fs::symlink(broker.endpoint(), &alias).unwrap();
    assert!(exchange(&alias, &request("local", '1')).await.is_err());
    broker.close().await;
}

#[tokio::test]
async fn shutdown_keeps_a_replacement_file() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let broker = Broker::start(scratch.path(), "local".into(), |_| async {
        Token::new("fixture-token".into())
    })
    .await
    .unwrap();
    let endpoint = broker.endpoint().to_owned();
    fs::remove_file(&endpoint).unwrap();
    fs::write(&endpoint, b"replacement").unwrap();

    broker.close().await;
    assert_eq!(fs::read(&endpoint).unwrap(), b"replacement");
}
