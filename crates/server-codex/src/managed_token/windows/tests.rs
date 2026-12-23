use super::super::broker::tests::{broker, request, scratch};
use super::super::exchange;
use super::*;

#[tokio::test]
async fn many_helpers_get_their_tokens_at_once() {
    let scratch = scratch();
    let broker = broker(scratch.path()).await.unwrap();
    let mut helpers = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let endpoint = broker.endpoint().to_owned();
        helpers.spawn(async move { exchange(&endpoint, &request("local", '1')).await });
    }
    while let Some(token) = helpers.join_next().await {
        assert_eq!(token.unwrap().unwrap().expose(), "fixture-token");
    }
    broker.close().await;
}

#[tokio::test]
async fn a_helper_that_ends_at_once_leaves_the_pipe_to_the_next() {
    let mut listener = Listener::bind(Path::new("")).await.unwrap();
    let endpoint = listener.endpoint().to_owned();
    drop(connect(&endpoint).await.unwrap());
    let (accepted, next) = tokio::join!(listener.accept(), connect(&endpoint));
    assert!(is_users(&accepted.unwrap()));
    assert!(is_users(&next.unwrap()));
}

#[tokio::test]
async fn a_pipe_that_others_may_use_and_other_names_are_refused() {
    let endpoint = PathBuf::from(format!("{PREFIX}{}", "a".repeat(64)));
    // As a program makes one that does not say who may use it.
    let _open = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&endpoint)
        .unwrap();
    assert!(exchange(&endpoint, &request("local", '1')).await.is_err());

    for name in [
        r"\\.\pipe\tern-token-short",
        r"\\server\pipe\tern-token-0",
        r"C:\token",
    ] {
        assert!(check_endpoint(Path::new(name)).await.is_err(), "{name}");
    }
}
