//! What agy prints when it needs a sign-in, ported from upstream's `antigravityAuthSupport.ts`:
//! the Google sign-in link on stdout or stderr, which a session's start turns into "sign in
//! first" (`makeAntigravityStdoutTransform`, `makeAntigravityStderrHandler`), and the errors
//! that mean it (`isAntigravitySignInRequiredError`). A session never signs in itself; the
//! sign-in flow of the provider's settings hands the link to a sink instead, and checks the
//! code a person pastes back (`antigravityLoginResponse`).

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use regex::Regex;
use tern_server_acp_core::rpc::process::StderrHandler;
use tern_server_acp_core::rpc::{AcpError, LineFilter};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// `ANTIGRAVITY_AUTH_STDOUT_PREFIX`: the line agy prints before its sign-in link.
pub const ANTIGRAVITY_AUTH_STDOUT_PREFIX: &str =
    "Open the following link to authenticate the ACP server: ";
/// `ANTIGRAVITY_AUTH_BROWSER_MARKER`: what the browser helper of a managed profile prints
/// before the link it was asked to open, as a JSON string.
pub const ANTIGRAVITY_AUTH_BROWSER_MARKER: &str = "__TERN_ANTIGRAVITY_AUTH_URL__";
/// `ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE`.
pub const ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE: &str =
    "Sign in to Antigravity in Settings before you continue.";

/// `maxAuthorizationUrlLength`.
const MAX_AUTHORIZATION_URL_LENGTH: usize = 16_384;
/// `maxBrowserHelperLineLength`.
const MAX_BROWSER_HELPER_LINE_LENGTH: usize = {
    let marker = ANTIGRAVITY_AUTH_BROWSER_MARKER.len();
    let prefix = ANTIGRAVITY_AUTH_STDOUT_PREFIX.len();
    (if marker > prefix { marker } else { prefix }) + MAX_AUTHORIZATION_URL_LENGTH + 2
};
/// How long agy has to answer a delivered redirect.
const FORWARD_TIMEOUT: Duration = Duration::from_secs(10);
/// `maxStdoutLineBytes`.
const MAX_STDOUT_LINE_BYTES: usize = 16 * 1024 * 1024;
/// The 1.5 CLI answers `authenticate` with this internal error when it has no sign-in and no
/// display (`NATIVE_CLI_NO_BROWSER_PREFIX`).
const NATIVE_CLI_NO_BROWSER_PREFIX: &str = "No browser is available here";

#[expect(
    clippy::expect_used,
    reason = "the short literal uses supported regex syntax"
)]
static LOOPBACK_REDIRECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^http://127\.0\.0\.1:[1-9][0-9]{0,4}/$").expect("the pattern compiles")
});

/// `authSupportError`.
fn auth_error(detail: &str) -> AcpError {
    AcpError::transport(detail)
}

/// JavaScript's `\s`, which differs from Unicode's White_Space by U+0085 and U+FEFF.
fn has_whitespace(text: &str) -> bool {
    text.chars().any(is_js_whitespace)
}

/// One character of JavaScript's `\s`, which `trim` also removes.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// JavaScript's `length`, in UTF-16 units.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `ANTIGRAVITY_CODE_REDIRECT_URI`: where `agy acp --login` sends Google; the page shows a code
/// the person pastes back.
const CODE_REDIRECT_URI: &str = "https://antigravity.google/oauth-callback";

/// Where a Google sign-in link returns to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectKind {
    /// A local port, as ACP `authenticate` opens it.
    Loopback,
    /// The Antigravity page that shows a code, as `agy acp --login` prints it.
    Code,
}

/// `AntigravityAuthorizationUrl`: a valid sign-in link and what its answer must match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizationUrl {
    pub authorization_url: String,
    pub redirect_uri: String,
    pub state: String,
}

/// What a sign-in runtime does with a valid sign-in link, instead of failing as "sign in first".
pub type AuthorizationUrlSink = Arc<dyn Fn(&str) -> Result<(), AcpError> + Send + Sync>;

/// `parseAntigravityAuthorizationUrl` with `kind: "loopback"`: a Google sign-in link that
/// returns to a local port.
pub fn parse_antigravity_authorization_url(authorization_url: &str) -> Result<(), AcpError> {
    parse_authorization_url(authorization_url, RedirectKind::Loopback).map(drop)
}

/// `parseAntigravityAuthorizationUrl`.
pub fn parse_authorization_url(
    authorization_url: &str,
    kind: RedirectKind,
) -> Result<AuthorizationUrl, AcpError> {
    let invalid = || auth_error("Antigravity returned an invalid Google sign-in URL.");
    if js_length(authorization_url) > MAX_AUTHORIZATION_URL_LENGTH
        || has_whitespace(authorization_url)
    {
        return Err(invalid());
    }
    let url = url::Url::parse(authorization_url).map_err(|_| invalid())?;
    let all = |name: &str| -> Vec<String> {
        url.query_pairs()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
            .collect()
    };
    let (states, redirects, response_types) =
        (all("state"), all("redirect_uri"), all("response_type"));
    let state_ok = states.len() == 1 && {
        let state = &states[0];
        !state.is_empty() && js_length(state) <= 512 && !has_whitespace(state)
    };
    let (path, redirect_ok): (_, fn(&str) -> bool) = match kind {
        RedirectKind::Loopback => ("/o/oauth2/v2/auth", |uri| LOOPBACK_REDIRECT.is_match(uri)),
        RedirectKind::Code => ("/o/oauth2/auth", |uri| uri == CODE_REDIRECT_URI),
    };
    if url.origin().ascii_serialization() != "https://accounts.google.com"
        || url.path() != path
        || !url.username().is_empty()
        || url.password().is_some_and(|password| !password.is_empty())
        || url.fragment().is_some_and(|hash| !hash.is_empty())
        || !state_ok
        || redirects.len() != 1
        || response_types.len() != 1
        || response_types[0] != "code"
        || !redirect_ok(&redirects[0])
    {
        return Err(invalid());
    }
    let parsed = AuthorizationUrl {
        authorization_url: authorization_url.to_owned(),
        redirect_uri: redirects[0].clone(),
        state: states[0].clone(),
    };
    if kind == RedirectKind::Code {
        return Ok(parsed);
    }
    // `Number(redirect.port) < 1_024`: a default port reads as "", which is 0.
    let redirect = url::Url::parse(&redirects[0]).map_err(|_| invalid())?;
    if redirect.port().unwrap_or(0) < 1_024 {
        return Err(invalid());
    }
    Ok(parsed)
}

/// `antigravityLoginResponse`: what `agy acp --login` reads after its link, the code the
/// Antigravity page shows or that page's whole URL for this sign-in; none for anything else.
pub fn antigravity_login_response(pending: &AuthorizationUrl, response: &str) -> Option<String> {
    #[expect(
        clippy::expect_used,
        reason = "the short literal uses supported regex syntax"
    )]
    static CODE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_./~-]{1,2048}$").expect("the pattern compiles"));
    let value = response.trim_matches(is_js_whitespace);
    if CODE.is_match(value) {
        return Some(value.to_owned());
    }
    if js_length(value) > MAX_AUTHORIZATION_URL_LENGTH || has_whitespace(value) {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    let all = |name: &str| -> Vec<String> {
        url.query_pairs()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
            .collect()
    };
    let (states, codes) = (all("state"), all("code"));
    let answers = format!("{}{}", url.origin().ascii_serialization(), url.path())
        == pending.redirect_uri
        && url.username().is_empty()
        && url.password().is_none_or(str::is_empty)
        && states.len() == 1
        && states[0] == pending.state
        && codes.len() == 1
        && !codes[0].is_empty();
    answers.then(|| value.to_owned())
}

/// `validateAntigravityCallbackUrl`: the redirect the person pasted, when it answers `pending`'s
/// loopback sign-in; else why not, in words for the person.
pub fn antigravity_callback_url(
    pending: &AuthorizationUrl,
    value: &str,
) -> Result<url::Url, &'static str> {
    const NOT_OURS: &str = "This redirect URL does not belong to the current sign-in.";
    if js_length(value) > 16_384 {
        return Err("The sign-in response URL is too long.");
    }
    let callback = url::Url::parse(value)
        .map_err(|_| "Paste the complete redirect URL from the Google sign-in page.")?;
    let expected = url::Url::parse(&pending.redirect_uri).map_err(|_| NOT_OURS)?;
    if callback.scheme() != "http"
        || callback.host_str() != Some("127.0.0.1")
        || callback.origin() != expected.origin()
        || callback.path() != expected.path()
        || !callback.username().is_empty()
        || callback
            .password()
            .is_some_and(|password| !password.is_empty())
        || callback.fragment().is_some_and(|hash| !hash.is_empty())
    {
        return Err(NOT_OURS);
    }
    let all = |name: &str| -> Vec<String> {
        callback
            .query_pairs()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
            .collect()
    };
    let states = all("state");
    if states.len() != 1 || states[0] != pending.state {
        return Err(NOT_OURS);
    }
    let (codes, errors) = (all("code"), all("error"));
    let answered = (codes.len() == 1 && !codes[0].is_empty() && errors.is_empty())
        || (errors.len() == 1 && !errors[0].is_empty() && codes.is_empty());
    if !answered {
        return Err("The redirect URL must contain one Google sign-in response.");
    }
    let issuers = all("iss");
    if issuers.len() > 1
        || issuers
            .first()
            .is_some_and(|issuer| issuer != "https://accounts.google.com")
    {
        return Err("The redirect URL is not a Google sign-in response.");
    }
    Ok(callback)
}

/// `forwardAntigravityCallback`: the pasted redirect, sent to agy's callback on this computer as
/// the browser would have; whether agy took it.
pub async fn deliver_antigravity_callback(callback: &url::Url) -> bool {
    let request = async {
        let port = callback.port()?;
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .ok()?;
        let target = match callback.query() {
            Some(query) => format!("{}?{query}", callback.path()),
            None => callback.path().to_owned(),
        };
        let request =
            format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut response = BufReader::new(stream);
        let mut status = String::new();
        response.read_line(&mut status).await.ok()?;
        let code: u16 = status.split_whitespace().nth(1)?.parse().ok()?;
        // As upstream, the answer counts once it has ended.
        let _ = response.read_to_end(&mut Vec::new()).await;
        Some((200..300).contains(&code))
    };
    matches!(
        tokio::time::timeout(FORWARD_TIMEOUT, request).await,
        Ok(Some(true))
    )
}

/// `isAntigravitySignInRequiredError`: an error that means the agent has no sign-in.
pub fn is_antigravity_sign_in_required_error(error: &AcpError) -> bool {
    match error {
        AcpError::Request { code, message, .. } => {
            *code == -32000
                || (*code == -32603 && message.starts_with(NATIVE_CLI_NO_BROWSER_PREFIX))
        }
        AcpError::Transport { detail, .. } => {
            detail.as_deref() == Some(ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE)
        }
        _ => false,
    }
}

/// `makeAntigravityStdoutTransform()` without `onAuthorizationUrl`, as sessions make it: a
/// sign-in link agy prints ends the connection as "sign in first", or as an invalid link; every
/// other line goes on as it came.
pub fn antigravity_stdout_filter() -> LineFilter {
    antigravity_stdout_filter_to(None)
}

/// `makeAntigravityStdoutTransform`: with a sink, as a sign-in runtime makes it, a valid link
/// goes to the sink and its line is dropped from the protocol stream.
pub fn antigravity_stdout_filter_to(sink: Option<AuthorizationUrlSink>) -> LineFilter {
    LineFilter {
        max_line_bytes: MAX_STDOUT_LINE_BYTES,
        too_long: auth_error("Antigravity sent a protocol line that is too large."),
        line: Arc::new(move |line: &[u8]| {
            if !line.starts_with(ANTIGRAVITY_AUTH_STDOUT_PREFIX.as_bytes()) {
                return Ok(true);
            }
            let message = String::from_utf8_lossy(line);
            let message = message
                .strip_suffix("\r\n")
                .or_else(|| message.strip_suffix('\n'))
                .unwrap_or(&message);
            let url = &message[ANTIGRAVITY_AUTH_STDOUT_PREFIX.len()..];
            parse_antigravity_authorization_url(url)?;
            match &sink {
                Some(sink) => sink(url).map(|()| false),
                None => Err(auth_error(ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE)),
            }
        }),
    }
}

/// `makeAntigravityStderrHandler()` without `onAuthorizationUrl`: a valid sign-in link on
/// stderr, as agy prints it or as the browser helper does, fails as "sign in first". Lines
/// longer than a link could make are skipped, and an invalid link is ignored.
pub fn antigravity_stderr_handler() -> StderrHandler {
    antigravity_stderr_handler_to(None)
}

/// `makeAntigravityStderrHandler`: with a sink, a valid link goes to the sink.
pub fn antigravity_stderr_handler_to(sink: Option<AuthorizationUrlSink>) -> StderrHandler {
    let mut pending = String::new();
    Box::new(move |text: &str| {
        let joined = format!("{pending}{text}");
        let mut lines: Vec<&str> = joined.split('\n').collect();
        pending = lines.pop().unwrap_or_default().to_owned();
        if js_length(&pending) > MAX_BROWSER_HELPER_LINE_LENGTH {
            pending.clear();
        }
        for line in lines {
            stderr_line(line, sink.as_ref())?;
        }
        Ok(())
    })
}

fn stderr_line(line: &str, sink: Option<&AuthorizationUrlSink>) -> Result<(), AcpError> {
    let message = line.strip_suffix('\r').unwrap_or(line);
    if js_length(message) > MAX_BROWSER_HELPER_LINE_LENGTH {
        return Ok(());
    }
    let url = if let Some(url) = message.strip_prefix(ANTIGRAVITY_AUTH_STDOUT_PREFIX) {
        url.to_owned()
    } else if let Some(encoded) = message.strip_prefix(ANTIGRAVITY_AUTH_BROWSER_MARKER) {
        // `Schema.fromJsonString(Schema.String)`: anything but a JSON string is ignored.
        match serde_json::from_str::<String>(encoded) {
            Ok(url) => url,
            Err(_) => return Ok(()),
        }
    } else {
        return Ok(());
    };
    if parse_antigravity_authorization_url(&url).is_err() {
        return Ok(());
    }
    match sink {
        Some(sink) => sink(&url),
        None => Err(auth_error(ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE)),
    }
}
