//! The sign-in link agy prints, and the errors that mean "sign in first".

use crate::antigravity::auth::{
    ANTIGRAVITY_AUTH_BROWSER_MARKER, ANTIGRAVITY_AUTH_STDOUT_PREFIX,
    ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE, antigravity_stderr_handler, antigravity_stdout_filter,
    is_antigravity_sign_in_required_error, parse_antigravity_authorization_url,
};
use crate::rpc::AcpError;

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
