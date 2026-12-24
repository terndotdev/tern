//! How tern reaches a server: encrypted, or in plain text only on this
//! computer. Every socket and request to a server is opened here, so no
//! token, message or file crosses a network in the clear.
//!
//! A server's certificate counts when an authority this computer trusts signed
//! it, so a private one works once the user adds its authority to the system.

use std::error::Error;
use std::io;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use rustls::{CertificateError, ClientConfig, RootCertStore};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::handshake::client::Request;
use tokio_tungstenite::tungstenite::http::Uri;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};
use ureq::config::ConfigBuilder;
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::typestate::AgentScope;

use crate::ConnectError;

#[cfg(test)]
mod tests;

/// Why tern does not talk to a server.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReachError {
    #[error("“{0}” is not a server address")]
    Invalid(String),
    /// The address is neither encrypted nor on this computer. Nothing was
    /// sent to it.
    #[error(
        "“{0}” is not encrypted, so tern does not connect to it. Use an address that starts with wss:// or https://"
    )]
    Unencrypted(String),
    /// The server answered the TLS handshake with something else, as one that
    /// speaks only plain HTTP does.
    #[error(
        "the server does not use HTTPS. Set up HTTPS for it, such as with a reverse proxy, and use that address"
    )]
    NoTls,
    /// No authority this computer trusts signed the server's certificate.
    #[error(
        "this computer does not trust the server's certificate. Add the authority that signed it to this computer's trusted certificates and try again"
    )]
    Untrusted,
    /// The certificate does not hold for the server, such as an expired one.
    #[error("the server's certificate is not valid: {0}")]
    BadCertificate(String),
    /// This computer names no authorities, or they could not be read.
    #[error(
        "tern could not read the certificates this computer trusts. Check that they are installed, restart tern and try again"
    )]
    NoAuthorities,
}

impl ReachError {
    /// What is wrong with the server's TLS, if that is why `error` came.
    fn behind(error: &(dyn Error + 'static)) -> Option<Self> {
        if let Some(error) = error.downcast_ref::<rustls::Error>() {
            return match error {
                rustls::Error::InvalidMessage(_) => Some(Self::NoTls),
                rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer) => {
                    Some(Self::Untrusted)
                }
                rustls::Error::InvalidCertificate(reason) => {
                    Some(Self::BadCertificate(reason.to_string()))
                }
                _ => None,
            };
        }
        // An I/O error's source leaves out the error it carries.
        match error.downcast_ref::<io::Error>() {
            Some(error) => Self::behind(error.get_ref()?),
            None => Self::behind(error.source()?),
        }
    }
}

/// Whether `address`, such as `ws://127.0.0.1:3773`, is on this computer: its
/// host is `localhost` or a loopback IP address. No other name counts, since
/// only a lookup could tell where it leads.
pub fn is_loopback(address: &str) -> bool {
    address
        .parse::<Uri>()
        .is_ok_and(|uri| uri.scheme().is_some() && on_this_computer(&uri))
}

fn on_this_computer(uri: &Uri) -> bool {
    let host = uri.host().unwrap_or_default();
    let bare = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    match bare.parse::<IpAddr>() {
        Ok(ip) => ip.to_canonical().is_loopback(),
        Err(_) => host.eq_ignore_ascii_case("localhost"),
    }
}

/// Refuses an address tern must not send anything to: one that is neither
/// encrypted nor on this computer.
pub fn check(address: &str) -> Result<(), ReachError> {
    encrypted(&read(address)?).map(drop)
}

fn read(address: &str) -> Result<Uri, ReachError> {
    address
        .parse()
        .map_err(|_| ReachError::Invalid(address.to_owned()))
}

/// Whether a server is reached over TLS, or an error when it is reached in
/// plain text and is not on this computer. The sockets and requests below dial
/// this same `uri`, so what is checked is what is dialed.
fn encrypted(uri: &Uri) -> Result<bool, ReachError> {
    // Neither a path nor a password in the address belongs in a message.
    let shown = || {
        let port = uri.port().map(|port| format!(":{port}"));
        format!(
            "{}://{}{}",
            uri.scheme_str().unwrap_or_default(),
            uri.host().unwrap_or_default(),
            port.unwrap_or_default()
        )
    };
    match uri.scheme_str() {
        _ if uri.host().is_none_or(str::is_empty) => Err(ReachError::Invalid(uri.to_string())),
        Some("wss" | "https") => Ok(true),
        Some("ws" | "http") if on_this_computer(uri) => Ok(false),
        Some("ws" | "http") => Err(ReachError::Unencrypted(shown())),
        _ => Err(ReachError::Invalid(shown())),
    }
}

/// The certificate authorities this computer trusts, as requests and as
/// sockets take them.
#[derive(Clone)]
struct Trust {
    requests: RootCerts,
    sockets: Arc<ClientConfig>,
}

/// Read when a server needs them, since that takes a moment, and again after
/// a server's certificate was refused, so an authority the user adds then
/// counts without restarting tern.
static TRUST: Mutex<Option<Trust>> = Mutex::new(None);

impl Trust {
    fn get() -> Result<Self, ReachError> {
        let mut kept = TRUST.lock().map_err(|_| ReachError::NoAuthorities)?;
        if let Some(trust) = &*kept {
            return Ok(trust.clone());
        }
        let trust = Self::read()?;
        *kept = Some(trust.clone());
        Ok(trust)
    }

    fn read() -> Result<Self, ReachError> {
        let authorities = rustls_native_certs::load_native_certs().certs;
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(authorities.iter().cloned());
        if roots.is_empty() {
            return Err(ReachError::NoAuthorities);
        }
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let sockets = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| ReachError::NoAuthorities)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let requests = authorities
            .iter()
            .map(|authority| Certificate::from_der(authority).to_owned());
        Ok(Self {
            requests: requests.into(),
            sockets: Arc::new(sockets),
        })
    }

    fn forget() {
        // With the lock poisoned, nothing is read from it again either.
        if let Ok(mut kept) = TRUST.lock() {
            *kept = None;
        }
    }
}

/// What is wrong with the server's TLS, if that is why dialing it failed.
fn tls_failure(error: &(dyn Error + 'static)) -> Option<ReachError> {
    let failure = ReachError::behind(error)?;
    if matches!(
        failure,
        ReachError::Untrusted | ReachError::BadCertificate(_)
    ) {
        Trust::forget();
    }
    Some(failure)
}

/// What is wrong with the server's TLS, if that is why a request failed.
pub fn request_failure(error: &ureq::Error) -> Option<ReachError> {
    match error {
        ureq::Error::Io(error) => tls_failure(error),
        ureq::Error::Rustls(error) => tls_failure(error),
        _ => None,
    }
}

/// Starts an agent for requests to `address` on a server, to build on with
/// their timeouts. It answers an HTTP error like any response.
///
/// It follows no redirect: tern's server sends none, and one could lead to
/// plain text. A request to this computer goes around any proxy, which would
/// carry its plain text off it.
pub fn agent(address: &str) -> Result<ConfigBuilder<AgentScope>, ReachError> {
    let uri = read(address)?;
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0);
    if !encrypted(&uri)? {
        return Ok(agent.proxy(None));
    }
    let tls = TlsConfig::builder().root_certs(Trust::get()?.requests);
    Ok(agent.tls_config(tls.build()))
}

/// Opens a WebSocket to a server. Call from within a Tokio runtime.
pub async fn websocket(
    request: Request,
    config: Option<WebSocketConfig>,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, ConnectError> {
    let connector = if encrypted(request.uri())? {
        // Reading the authorities blocks.
        let trust = tokio::task::spawn_blocking(Trust::get)
            .await
            .map_err(|_| ReachError::NoAuthorities)??;
        Connector::Rustls(trust.sockets)
    } else {
        Connector::Plain
    };
    let dialed =
        tokio_tungstenite::connect_async_tls_with_config(request, config, false, Some(connector));
    let (socket, _) = dialed.await.map_err(|error| match error {
        WsError::Http(response) => ConnectError::Refused {
            status: response.status().as_u16(),
            body: response
                .body()
                .as_deref()
                .map(|body| String::from_utf8_lossy(body).into_owned())
                .unwrap_or_default(),
        },
        other => match tls_failure(&other) {
            Some(failure) => ConnectError::Reach(failure),
            None => ConnectError::WebSocket(other),
        },
    })?;
    Ok(socket)
}
