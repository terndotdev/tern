//! Pairing with a server: turning a pairing link or code into a session token.
//!
//! Ported from `parsePairingUrlFields` and `getPairingTokenFromUrl` in
//! `upstream/apps/web/src/components/settings/ConnectionsSettings.logic.ts` and
//! `upstream/packages/shared/src/remote.ts`, and from the token exchange the
//! server answers at `/oauth/token`.

use serde::Deserialize;
use url::Url;

use tern_core::Endpoint;
use tern_core::address::is_loopback;
use tern_core::transport::{self, ReachError};

/// The query or hash parameter that carries a pairing code.
const TOKEN_PARAM: &str = "token";

/// What the token exchange calls a pairing code, today and before #910.
const BOOTSTRAP_TOKEN_TYPE: &str = "urn:tern:params:oauth:token-type:environment-bootstrap";
const FORMER_BOOTSTRAP_TOKEN_TYPE: &str = "urn:t3:params:oauth:token-type:environment-bootstrap";

/// What to exchange, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingTarget {
    /// Such as `https://server.example`, with no path.
    pub http_origin: String,
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PairingError {
    #[error("enter a server address")]
    NoServer,
    #[error("enter a pairing code or link")]
    NoCode,
    #[error("“{0}” is not a server address")]
    BadServer(String),
    #[error("the server refused the pairing code: it is wrong, already used, or expired")]
    Expired,
    #[error("the server refused the pairing code: {0}")]
    Refused(String),
    /// This network has tried too often, and may again after this many seconds.
    #[error("too many attempts to pair; try again in {}", wait(*.0))]
    Limited(u64),
    #[error("could not reach the server: {0}")]
    Unreachable(String),
    /// The address or the server's TLS does not let tern send it a code.
    #[error(transparent)]
    Reach(ReachError),
}

/// How long to wait, in seconds up to a minute and in whole minutes after it.
fn wait(seconds: u64) -> String {
    match seconds {
        1 => "1 second".to_owned(),
        2..=60 => format!("{seconds} seconds"),
        _ => format!("{} minutes", seconds.div_ceil(60)),
    }
}

impl From<ReachError> for PairingError {
    fn from(error: ReachError) -> Self {
        match error {
            ReachError::Invalid(server) => Self::BadServer(server),
            error => Self::Reach(error),
        }
    }
}

impl From<ureq::Error> for PairingError {
    fn from(error: ureq::Error) -> Self {
        match transport::request_failure(&error) {
            Some(failure) => failure.into(),
            None => Self::Unreachable(error.to_string()),
        }
    }
}

/// Reads what the user typed: a whole pairing link in either field, or a
/// server address and a code. An address tern must not send a code to is an
/// error.
pub fn parse(server: &str, code: &str) -> Result<PairingTarget, PairingError> {
    let target = read(server, code)?;
    transport::check(&target.http_origin)?;
    Ok(target)
}

fn read(server: &str, code: &str) -> Result<PairingTarget, PairingError> {
    for input in [code, server] {
        if let Some(target) = from_link(input) {
            return Ok(target);
        }
    }
    let code = code.trim();
    if server.trim().is_empty() {
        return Err(PairingError::NoServer);
    }
    if code.is_empty() {
        return Err(PairingError::NoCode);
    }
    Ok(PairingTarget {
        http_origin: http_origin(server)?,
        code: code.to_owned(),
    })
}

/// A pairing link such as `https://host/pair#token=CODE`.
fn from_link(input: &str) -> Option<PairingTarget> {
    let url = parse_url(input).ok()?;
    let code = token(&url)?;
    Some(PairingTarget {
        http_origin: origin(&url),
        code,
    })
}

fn token(url: &Url) -> Option<String> {
    let from_hash = url.fragment().and_then(|fragment| {
        url::form_urlencoded::parse(fragment.as_bytes())
            .find(|(key, _)| key == TOKEN_PARAM)
            .map(|(_, value)| value.trim().to_owned())
    });
    let from_query = || {
        url.query_pairs()
            .find(|(key, _)| key == TOKEN_PARAM)
            .map(|(_, value)| value.trim().to_owned())
    };
    from_hash
        .filter(|code| !code.is_empty())
        .or_else(|| from_query().filter(|code| !code.is_empty()))
}

/// Parses an address. Without a scheme, a server on this machine is reached
/// over plain HTTP and any other over HTTPS. The web client assumes HTTPS for
/// all, but a local server serves only HTTP.
fn parse_url(input: &str) -> Result<Url, PairingError> {
    let input = input.trim();
    let bad = || PairingError::BadServer(input.to_owned());
    if input.contains("://") {
        return Url::parse(input).map_err(|_| bad());
    }
    let plain = Url::parse(&format!("http://{input}")).map_err(|_| bad())?;
    if is_loopback(&origin(&plain)) {
        return Ok(plain);
    }
    Url::parse(&format!("https://{input}")).map_err(|_| bad())
}

/// The scheme, host and port of `url`, as HTTP.
fn origin(url: &Url) -> String {
    let scheme = match url.scheme() {
        "ws" => "http",
        "wss" => "https",
        scheme => scheme,
    };
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    }
}

fn http_origin(server: &str) -> Result<String, PairingError> {
    let url = parse_url(server)?;
    match url.scheme() {
        "http" | "https" | "ws" | "wss" if url.host_str().is_some() => Ok(origin(&url)),
        _ => Err(PairingError::BadServer(server.trim().to_owned())),
    }
}

/// The WebSocket origin of an HTTP origin.
pub fn ws_origin(http_origin: &str) -> String {
    if let Some(rest) = http_origin.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = http_origin.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        http_origin.to_owned()
    }
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
}

/// Exchanges the pairing code for a session token and returns the endpoint to
/// connect to. Without a proof key the server issues a plain bearer session,
/// which lasts 30 days. This blocks on the network, so call it off the UI
/// thread.
pub fn pair(target: &PairingTarget, label: &str) -> Result<Endpoint, PairingError> {
    let url = format!("{}/oauth/token", target.http_origin);
    let form = |token_type| {
        [
            (
                "grant_type",
                "urn:ietf:params:oauth:grant-type:token-exchange",
            ),
            ("subject_token", target.code.as_str()),
            ("subject_token_type", token_type),
            (
                "requested_token_type",
                "urn:ietf:params:oauth:token-type:access_token",
            ),
            ("client_label", label),
            ("client_device_type", "desktop"),
            ("client_os", "macOS"),
        ]
    };
    let agent: ureq::Agent = transport::agent(&url)?.build().into();
    let send = |token_type| agent.post(&url).send_form(form(token_type));
    let mut response = send(BOOTSTRAP_TOKEN_TYPE)?;
    // A server from before #910 refuses the name without spending the code.
    if response.status().as_u16() == 400 {
        response = send(FORMER_BOOTSTRAP_TOKEN_TYPE)?;
    }
    let status = response.status();
    if status.as_u16() == 429 {
        let seconds = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok()?.parse().ok());
        return Err(PairingError::Limited(seconds.unwrap_or(60)));
    }
    let body = response.body_mut().read_to_string()?;
    if status.as_u16() == 401 {
        return Err(PairingError::Expired);
    }
    if !status.is_success() {
        return Err(PairingError::Refused(format!("HTTP {status}: {body}")));
    }
    let token: TokenResponse =
        serde_json::from_str(&body).map_err(|error| PairingError::Refused(error.to_string()))?;
    Ok(Endpoint {
        origin: ws_origin(&target.http_origin),
        bearer_token: token.access_token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(origin: &str, code: &str) -> Result<PairingTarget, PairingError> {
        Ok(PairingTarget {
            http_origin: origin.into(),
            code: code.into(),
        })
    }

    #[test]
    fn reads_a_pairing_link_in_either_field() {
        let link = "https://192.168.0.2:3773/pair#token=ABC123";
        assert_eq!(
            parse("", link),
            target("https://192.168.0.2:3773", "ABC123")
        );
        assert_eq!(
            parse(link, ""),
            target("https://192.168.0.2:3773", "ABC123")
        );
        // The query form is read too.
        assert_eq!(
            parse("", "https://box.example/pair?token=XYZ"),
            target("https://box.example", "XYZ")
        );
    }

    #[test]
    fn reads_a_server_and_a_code() {
        assert_eq!(
            parse(" 127.0.0.1:3773 ", " CODE "),
            target("http://127.0.0.1:3773", "CODE")
        );
        assert_eq!(
            parse("localhost:4317/", "CODE"),
            target("http://localhost:4317", "CODE")
        );
        assert_eq!(
            parse("[::1]:4317", "CODE"),
            target("http://[::1]:4317", "CODE")
        );
        assert_eq!(
            parse("ws://127.0.0.1:3773", "CODE"),
            target("http://127.0.0.1:3773", "CODE")
        );
        // A remote server without a scheme is reached over HTTPS, as on the web.
        for server in ["box.example", "192.168.0.2:3773", "127.0.0.1.box.example"] {
            assert_eq!(
                parse(server, "CODE"),
                target(&format!("https://{server}"), "CODE")
            );
        }
        assert_eq!(
            parse("wss://box.example", "CODE"),
            target("https://box.example", "CODE")
        );
    }

    #[test]
    fn a_code_is_not_sent_unencrypted_past_this_computer() {
        let refused = Err(PairingError::Reach(ReachError::Unencrypted(
            "http://192.168.0.2:3773".into(),
        )));
        let link = "http://192.168.0.2:3773/pair#token=ABC123";
        assert_eq!(parse("", link), refused);
        assert_eq!(parse(link, ""), refused);
        assert_eq!(parse("http://192.168.0.2:3773", "CODE"), refused);
        assert_eq!(parse("ws://192.168.0.2:3773", "CODE"), refused);
        assert_eq!(
            parse("", "ftp://box.example/pair#token=ABC123"),
            Err(PairingError::BadServer("ftp://box.example".into()))
        );
    }

    #[test]
    fn says_what_is_missing() {
        assert_eq!(parse("", "CODE"), Err(PairingError::NoServer));
        assert_eq!(parse("127.0.0.1:3773", " "), Err(PairingError::NoCode));
    }

    #[test]
    fn says_how_long_to_wait() {
        let said = |seconds| PairingError::Limited(seconds).to_string();
        assert_eq!(
            said(30),
            "too many attempts to pair; try again in 30 seconds"
        );
        assert_eq!(said(1), "too many attempts to pair; try again in 1 second");
        assert_eq!(
            said(61),
            "too many attempts to pair; try again in 2 minutes"
        );
        assert_eq!(
            said(3600),
            "too many attempts to pair; try again in 60 minutes"
        );
    }

    #[test]
    fn maps_http_to_websocket() {
        assert_eq!(ws_origin("http://127.0.0.1:3773"), "ws://127.0.0.1:3773");
        assert_eq!(ws_origin("https://box.example"), "wss://box.example");
    }
}
