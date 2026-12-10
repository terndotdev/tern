use super::*;

#[test]
fn a_failed_sign_in_reads_as_its_cause_and_never_as_agys_own_text() {
    let request = |code: i64, message: &str, method: Option<&str>| {
        Failure::Acp(AcpError::Request {
            code,
            message: message.into(),
            data: None,
            method: method.map(str::to_owned),
        })
    };
    let read = |failure: Failure, browser: bool| failure_detail(&failure, browser);
    assert_eq!(
        read(Failure::Refused("Update Antigravity.".into()), true),
        "Update Antigravity."
    );
    let exited = |code, signal: Option<&str>| {
        Failure::Acp(AcpError::ProcessExited {
            code,
            signal: signal.map(str::to_owned),
            stderr: Some("token=secret".into()),
        })
    };
    assert_eq!(
        read(exited(Some(1), Some("SIGKILL")), true),
        "Antigravity exited unexpectedly after signal SIGKILL. Start sign-in again."
    );
    assert_eq!(
        read(exited(Some(3), None), true),
        "Antigravity exited unexpectedly with code 3. Start sign-in again."
    );
    assert_eq!(
        read(exited(None, None), true),
        "Antigravity exited unexpectedly. Start sign-in again."
    );
    assert_eq!(
        read(request(-32000, "SUBSCRIPTION_REQUIRED: x", None), true),
        "Google requires an eligible Antigravity subscription for this account."
    );
    assert_eq!(
        read(request(-32000, "The user Cancelled", None), true),
        "Google sign-in was not approved. Start sign-in again."
    );
    assert_eq!(
        read(request(-32603, "boom", Some("session/new")), true),
        "Antigravity authenticated, but could not initialize a session or load models."
    );
    // A rejected key is the configured credentials' fault only without a browser sign-in.
    assert_eq!(
        read(request(-32602, "bad key", None), false),
        "Antigravity rejected the configured credentials. Check the provider settings."
    );
    assert_eq!(
        read(request(-32602, "bad key", None), true),
        "Google sign-in failed. Start sign-in again."
    );
    assert_eq!(
        read(Failure::Acp(AcpError::transport("token=secret")), false),
        "Antigravity could not authenticate with the configured credentials."
    );
}

/// A stand-in for agy's callback that answers `status`, and the request line it got.
async fn callback(status: &'static str) -> (u16, tokio::task::JoinHandle<String>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = tokio::io::BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        let answer = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        stream.get_mut().write_all(answer.as_bytes()).await.unwrap();
        line
    });
    (port, served)
}

#[tokio::test]
async fn a_pasted_redirect_reaches_agys_callback_as_the_browser_would_send_it() {
    let (port, served) = callback("200 OK").await;
    let redirect =
        url::Url::parse(&format!("http://127.0.0.1:{port}/?state=abc&code=4%2Fabc")).unwrap();
    assert!(deliver(&redirect).await);
    assert_eq!(
        served.await.unwrap(),
        "GET /?state=abc&code=4%2Fabc HTTP/1.1\r\n"
    );
    // agy refusing it, or nothing listening, fails the delivery.
    let (port, _) = callback("500 Internal Server Error").await;
    let refused = url::Url::parse(&format!("http://127.0.0.1:{port}/?state=abc&code=x")).unwrap();
    assert!(!deliver(&refused).await);
    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = gone.local_addr().unwrap().port();
    drop(gone);
    let nobody = url::Url::parse(&format!("http://127.0.0.1:{port}/?state=abc&code=x")).unwrap();
    assert!(!deliver(&nobody).await);
}
