use super::*;

/// A folder whose path leaves room for a socket's name on Unix.
pub(crate) fn scratch() -> tempfile::TempDir {
    if cfg!(unix) {
        tempfile::tempdir_in("/tmp")
    } else {
        tempfile::tempdir()
    }
    .unwrap()
}

pub(crate) fn request(environment: &str, profile: char) -> Request {
    Request::new(
        "codex".into(),
        environment.into(),
        profile.to_string().repeat(64),
    )
    .unwrap()
}

pub(crate) async fn broker(scratch: &Path) -> Result<Broker, Error> {
    Broker::start(scratch, "local".into(), |_| async {
        Token::new("fixture-token".into())
    })
    .await
}

#[tokio::test]
async fn checks_environment_and_profile_before_sending_a_token() {
    let scratch = scratch();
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

    broker.close().await;
    assert!(exchange(&endpoint, &request("local", '1')).await.is_err());
    // On Unix the socket and its folder are gone too.
    assert_eq!(scratch.path().read_dir().unwrap().count(), 0);
}
