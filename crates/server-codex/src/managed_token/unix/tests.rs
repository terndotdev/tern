use super::super::broker::tests::{broker, request, scratch};
use super::super::exchange;
use super::*;

#[tokio::test]
async fn refuses_an_insecure_parent_and_symlinked_endpoint() {
    let scratch = scratch();
    let shared = scratch.path().join("shared");
    fs::create_dir(&shared).unwrap();
    fs::set_permissions(&shared, Permissions::from_mode(0o777)).unwrap();
    assert!(broker(&shared).await.is_err());

    let broker = broker(scratch.path()).await.unwrap();
    let alias = scratch.path().join(SOCKET_NAME);
    std::os::unix::fs::symlink(broker.endpoint(), &alias).unwrap();
    assert!(exchange(&alias, &request("local", '1')).await.is_err());
    broker.close().await;
}

#[tokio::test]
async fn shutdown_keeps_a_replacement_file() {
    let scratch = scratch();
    let broker = broker(scratch.path()).await.unwrap();
    let endpoint = broker.endpoint().to_owned();
    fs::remove_file(&endpoint).unwrap();
    fs::write(&endpoint, b"replacement").unwrap();

    broker.close().await;
    assert_eq!(fs::read(&endpoint).unwrap(), b"replacement");
}
