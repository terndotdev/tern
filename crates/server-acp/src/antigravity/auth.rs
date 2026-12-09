//! What agy prints when it needs a sign-in, ported from upstream's `antigravityAuthSupport.ts`:
//! the Google sign-in link on stdout or stderr, which a session's start turns into "sign in
//! first" (`makeAntigravityStdoutTransform`, `makeAntigravityStderrHandler`), and the errors
//! that mean it (`isAntigravitySignInRequiredError`). A session never signs in itself; the
//! sign-in flow stays with the provider's settings.

use std::sync::{Arc, LazyLock};

use regex::Regex;

use crate::rpc::process::StderrHandler;
use crate::rpc::{AcpError, LineFilter};

/// `ANTIGRAVITY_AUTH_STDOUT_PREFIX`: the line agy prints before its sign-in link.
pub const ANTIGRAVITY_AUTH_STDOUT_PREFIX: &str =
    "Open the following link to authenticate the ACP server: ";
/// `ANTIGRAVITY_AUTH_BROWSER_MARKER`: what the browser helper of a managed profile prints
/// before the link it was asked to open, as a JSON string.
pub const ANTIGRAVITY_AUTH_BROWSER_MARKER: &str = "__T3_ANTIGRAVITY_AUTH_URL__";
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
/// `maxStdoutLineBytes`.
const MAX_STDOUT_LINE_BYTES: usize = 16 * 1024 * 1024;
/// The 1.5 CLI answers `authenticate` with this internal error when it has no sign-in and no
/// display (`NATIVE_CLI_NO_BROWSER_PREFIX`).
const NATIVE_CLI_NO_BROWSER_PREFIX: &str = "No browser is available here";

static LOOPBACK_REDIRECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^http://127\.0\.0\.1:[1-9][0-9]{0,4}/$").expect("the pattern compiles")
});

/// `authSupportError`.
fn auth_error(detail: &str) -> AcpError {
    AcpError::transport(detail)
}

/// JavaScript's `\s`, which differs from Unicode's White_Space by U+0085 and U+FEFF.
fn has_whitespace(text: &str) -> bool {
    text.chars().any(|c| {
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
    })
}

/// JavaScript's `length`, in UTF-16 units.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `parseAntigravityAuthorizationUrl` with `kind: "loopback"`: a Google sign-in link that
/// returns to a local port. The one other kind, the code sign-in of `agy acp --login`, belongs
/// to the sign-in flow.
pub fn parse_antigravity_authorization_url(authorization_url: &str) -> Result<(), AcpError> {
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
    if url.origin().ascii_serialization() != "https://accounts.google.com"
        || url.path() != "/o/oauth2/v2/auth"
        || !url.username().is_empty()
        || url.password().is_some_and(|password| !password.is_empty())
        || url.fragment().is_some_and(|hash| !hash.is_empty())
        || !state_ok
        || redirects.len() != 1
        || response_types.len() != 1
        || response_types[0] != "code"
        || !LOOPBACK_REDIRECT.is_match(&redirects[0])
    {
        return Err(invalid());
    }
    // `Number(redirect.port) < 1_024`: a default port reads as "", which is 0.
    let redirect = url::Url::parse(&redirects[0]).map_err(|_| invalid())?;
    if redirect.port().unwrap_or(0) < 1_024 {
        return Err(invalid());
    }
    Ok(())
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
    LineFilter {
        max_line_bytes: MAX_STDOUT_LINE_BYTES,
        too_long: auth_error("Antigravity sent a protocol line that is too large."),
        line: Arc::new(|line: &[u8]| {
            if !line.starts_with(ANTIGRAVITY_AUTH_STDOUT_PREFIX.as_bytes()) {
                return Ok(true);
            }
            let message = String::from_utf8_lossy(line);
            let message = message
                .strip_suffix("\r\n")
                .or_else(|| message.strip_suffix('\n'))
                .unwrap_or(&message);
            parse_antigravity_authorization_url(&message[ANTIGRAVITY_AUTH_STDOUT_PREFIX.len()..])?;
            Err(auth_error(ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE))
        }),
    }
}

/// `makeAntigravityStderrHandler()` without `onAuthorizationUrl`: a valid sign-in link on
/// stderr, as agy prints it or as the browser helper does, fails as "sign in first". Lines
/// longer than a link could make are skipped, and an invalid link is ignored.
pub fn antigravity_stderr_handler() -> StderrHandler {
    let mut pending = String::new();
    Box::new(move |text: &str| {
        let joined = format!("{pending}{text}");
        let mut lines: Vec<&str> = joined.split('\n').collect();
        pending = lines.pop().unwrap_or_default().to_owned();
        if js_length(&pending) > MAX_BROWSER_HELPER_LINE_LENGTH {
            pending.clear();
        }
        for line in lines {
            stderr_line(line)?;
        }
        Ok(())
    })
}

fn stderr_line(line: &str) -> Result<(), AcpError> {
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
    match parse_antigravity_authorization_url(&url) {
        Ok(()) => Err(auth_error(ANTIGRAVITY_SIGN_IN_REQUIRED_MESSAGE)),
        Err(_) => Ok(()),
    }
}
