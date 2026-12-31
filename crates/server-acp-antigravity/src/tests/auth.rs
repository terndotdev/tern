//! The sign-in link agy prints, and the errors that mean "sign in first".

use crate::auth::{
    ANTIGRAVITY_AUTH_BROWSER_MARKER, ANTIGRAVITY_AUTH_STDOUT_PREFIX,
    ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE, AuthorizationUrlSink, RedirectKind,
    antigravity_callback_url, antigravity_login_response, antigravity_stderr_handler,
    antigravity_stderr_handler_to, antigravity_stdout_filter, antigravity_stdout_filter_to,
    deliver_antigravity_callback, is_antigravity_sign_in_required_error,
    parse_antigravity_authorization_url, parse_authorization_url,
};
use tern_server_acp_core::rpc::AcpError;

const LINK: &str = "https://accounts.google.com/o/oauth2/v2/auth?client_id=c&state=abc&response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%3A49152%2F";

fn sign_in_required(outcome: Result<(), AcpError>) -> bool {
    outcome.is_err_and(|error| is_antigravity_sign_in_required_error(&error))
}

#[test]
fn only_a_google_link_back_to_a_local_unprivileged_port_is_a_sign_in() {
    assert!(parse_antigravity_authorization_url(LINK).is_ok());
    for invalid in [
        LINK.replace("accounts.google.com", "accounts.example.com"),
        LINK.replace("/v2/auth", "/auth"),
        LINK.replace("49152", "80"),
        LINK.replace("127.0.0.1", "localhost"),
        LINK.replace("state=abc", "state=abc&state=def"),
        LINK.replace("response_type=code", "response_type=token"),
        format!("{LINK}#fragment"),
        format!("{LINK} "),
        LINK.replace("state=abc", ""),
    ] {
        assert_eq!(
            parse_antigravity_authorization_url(&invalid),
            Err(AcpError::transport(
                "Antigravity returned an invalid Google sign-in URL."
            )),
            "{invalid}"
        );
    }
}

#[test]
fn a_sign_in_link_on_stdout_ends_the_connection_and_other_lines_pass() {
    let filter = antigravity_stdout_filter();
    assert_eq!((filter.line)(b"{\"jsonrpc\":\"2.0\"}\n"), Ok(true));
    let line = format!("{ANTIGRAVITY_AUTH_STDOUT_PREFIX}{LINK}\r\n");
    let error = (filter.line)(line.as_bytes()).unwrap_err();
    assert_eq!(
        error,
        AcpError::transport(ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE)
    );
    let invalid = format!("{ANTIGRAVITY_AUTH_STDOUT_PREFIX}https://example.com/\n");
    assert!(!is_antigravity_sign_in_required_error(
        &(filter.line)(invalid.as_bytes()).unwrap_err()
    ));
}

#[test]
fn a_sign_in_link_on_stderr_fails_once_its_line_is_whole() {
    let mut handler = antigravity_stderr_handler();
    let line = format!("{ANTIGRAVITY_AUTH_STDOUT_PREFIX}{LINK}\n");
    let (first, rest) = line.split_at(30);
    assert_eq!(handler(first), Ok(()));
    assert!(sign_in_required(handler(rest)));

    let mut helper = antigravity_stderr_handler();
    let marked = format!(
        "{ANTIGRAVITY_AUTH_BROWSER_MARKER}{}\r\n",
        serde_json::json!(LINK)
    );
    assert!(sign_in_required(helper(&marked)));
}

#[test]
fn stderr_noise_an_invalid_link_and_an_overlong_line_are_ignored() {
    let mut handler = antigravity_stderr_handler();
    assert_eq!(handler("warning: something\n"), Ok(()));
    let invalid = format!("{ANTIGRAVITY_AUTH_STDOUT_PREFIX}https://example.com/\n");
    assert_eq!(handler(&invalid), Ok(()));
    let unquoted = format!("{ANTIGRAVITY_AUTH_BROWSER_MARKER}{LINK}\n");
    assert_eq!(handler(&unquoted), Ok(()));
    let padded = format!(
        "{ANTIGRAVITY_AUTH_STDOUT_PREFIX}{LINK}&pad={}\n",
        "x".repeat(17_000)
    );
    assert_eq!(handler(&padded), Ok(()));
    // A partial line past the bound is dropped, so it does not run into the next piece.
    let mut cut = antigravity_stderr_handler();
    assert_eq!(cut(&"x".repeat(17_000)), Ok(()));
    assert!(sign_in_required(cut(&format!(
        "{ANTIGRAVITY_AUTH_STDOUT_PREFIX}{LINK}\n"
    ))));
}

#[test]
fn sign_in_required_is_an_auth_error_no_browser_or_the_sign_in_message() {
    assert!(is_antigravity_sign_in_required_error(&AcpError::code(
        -32000,
        "Authentication required"
    )));
    assert!(is_antigravity_sign_in_required_error(&AcpError::code(
        -32603,
        "No browser is available here to sign in"
    )));
    assert!(!is_antigravity_sign_in_required_error(&AcpError::code(
        -32603,
        "Internal error"
    )));
    assert!(is_antigravity_sign_in_required_error(&AcpError::transport(
        ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE
    )));
    assert!(!is_antigravity_sign_in_required_error(
        &AcpError::process_exited()
    ));
}

const CODE_LINK: &str = "https://accounts.google.com/o/oauth2/auth?client_id=c&state=s1&response_type=code&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback";

#[test]
fn a_sign_in_link_goes_to_the_sink_and_its_line_leaves_the_protocol_stream() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink: AuthorizationUrlSink = {
        let seen = seen.clone();
        std::sync::Arc::new(move |url: &str| {
            seen.lock().unwrap().push(url.to_owned());
            Ok(())
        })
    };
    let filter = antigravity_stdout_filter_to(Some(sink.clone()));
    let line = format!("{ANTIGRAVITY_AUTH_STDOUT_PREFIX}{LINK}\r\n");
    assert_eq!((filter.line)(line.as_bytes()), Ok(false));
    let mut handler = antigravity_stderr_handler_to(Some(sink));
    let helper = format!(
        "{ANTIGRAVITY_AUTH_BROWSER_MARKER}{}\n",
        serde_json::json!(LINK)
    );
    assert_eq!(handler(&helper), Ok(()));
    assert_eq!(*seen.lock().unwrap(), [LINK, LINK]);
}

#[test]
fn a_code_sign_in_link_returns_to_the_antigravity_page_and_its_answer_must_match_it() {
    let pending = parse_authorization_url(CODE_LINK, RedirectKind::Code).unwrap();
    assert_eq!(pending.state, "s1");
    assert_eq!(
        pending.redirect_uri,
        "https://antigravity.google/oauth-callback"
    );
    // Each kind has its own path and redirect.
    assert!(parse_authorization_url(CODE_LINK, RedirectKind::Loopback).is_err());
    assert!(parse_authorization_url(LINK, RedirectKind::Code).is_err());
    let answer = |text: &str| antigravity_login_response(&pending, text);
    assert_eq!(
        answer(" 4/0Ab_c-d.e~f \n").as_deref(),
        Some("4/0Ab_c-d.e~f")
    );
    let page = "https://antigravity.google/oauth-callback?state=s1&code=4%2Fabc";
    assert_eq!(answer(page).as_deref(), Some(page));
    for refused in [
        "",
        "two words",
        "https://antigravity.google/oauth-callback?state=other&code=x",
        "https://antigravity.google/oauth-callback?state=s1",
        "https://antigravity.google/oauth-callback?state=s1&code=",
        "https://antigravity.google/oauth-callback?state=s1&code=a&code=b",
        "https://evil.example/oauth-callback?state=s1&code=x",
        "https://user@antigravity.google/oauth-callback?state=s1&code=x",
    ] {
        assert_eq!(answer(refused), None, "{refused}");
    }
}

#[test]
fn a_pasted_redirect_answers_only_its_own_loopback_sign_in() {
    let pending = parse_authorization_url(LINK, RedirectKind::Loopback).unwrap();
    let redirect =
        "http://127.0.0.1:49152/?state=abc&code=4%2Fabc&iss=https%3A%2F%2Faccounts.google.com";
    assert_eq!(
        antigravity_callback_url(&pending, redirect)
            .unwrap()
            .as_str(),
        redirect
    );
    assert!(
        antigravity_callback_url(
            &pending,
            "http://127.0.0.1:49152/?state=abc&error=access_denied"
        )
        .is_ok()
    );
    let not_ours = "This redirect URL does not belong to the current sign-in.";
    for (pasted, why) in [
        (
            "4/0Ab_c-d",
            "Paste the complete redirect URL from the Google sign-in page.",
        ),
        ("http://127.0.0.1:49153/?state=abc&code=x", not_ours),
        ("http://localhost:49152/?state=abc&code=x", not_ours),
        ("http://127.0.0.1:49152/other?state=abc&code=x", not_ours),
        ("http://127.0.0.1:49152/?state=other&code=x", not_ours),
        ("http://127.0.0.1:49152/?state=abc&code=x#later", not_ours),
        (
            "http://127.0.0.1:49152/?state=abc",
            "The redirect URL must contain one Google sign-in response.",
        ),
        (
            "http://127.0.0.1:49152/?state=abc&code=x&error=y",
            "The redirect URL must contain one Google sign-in response.",
        ),
        (
            "http://127.0.0.1:49152/?state=abc&code=x&iss=https%3A%2F%2Fevil.test",
            "The redirect URL is not a Google sign-in response.",
        ),
    ] {
        assert_eq!(
            antigravity_callback_url(&pending, pasted).unwrap_err(),
            why,
            "{pasted}"
        );
    }
    let long = format!(
        "http://127.0.0.1:49152/?state=abc&code={}",
        "x".repeat(16_384)
    );
    assert_eq!(
        antigravity_callback_url(&pending, &long).unwrap_err(),
        "The sign-in response URL is too long."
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
    assert!(deliver_antigravity_callback(&redirect).await);
    assert_eq!(
        served.await.unwrap(),
        "GET /?state=abc&code=4%2Fabc HTTP/1.1\r\n"
    );
    // agy refusing it, or nothing listening, fails the delivery.
    let (port, _) = callback("500 Internal Server Error").await;
    let refused = url::Url::parse(&format!("http://127.0.0.1:{port}/?state=abc&code=x")).unwrap();
    assert!(!deliver_antigravity_callback(&refused).await);
    // Bound without listening, so nobody else can be given the port and answer.
    let silent = tokio::net::TcpSocket::new_v4().unwrap();
    silent.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = silent.local_addr().unwrap().port();
    let nobody = url::Url::parse(&format!("http://127.0.0.1:{port}/?state=abc&code=x")).unwrap();
    assert!(!deliver_antigravity_callback(&nobody).await);
}
