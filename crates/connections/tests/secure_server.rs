//! Pairing with a server and following it, as a server on another computer is
//! reached: over TLS, with a certificate a private authority signed.
//!
//! What a computer trusts and where tern keeps its servers come from the
//! environment, so each test runs again in a process of its own.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use rustls::crypto::CryptoProvider;
use rustls::crypto::aws_lc_rs::default_provider;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::version::{TLS12, TLS13};
use rustls::{DEFAULT_VERSIONS, NamedGroup, ServerConfig, SupportedProtocolVersion};
use tern_backend::{Backend, ConnectionStatus, Event, Route, Sink};
use tern_connections::pairing::{self, PairingError, PairingTarget};
use tern_connections::saved;
use tern_core::activity::Presence;
use tern_core::transport::ReachError;
use tern_core::{ConnectError, Connection, Endpoint};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

// The loopback-only certificate the server's own tests use. It names
// `localhost`, and no real authority signed it.
const AUTHORITY: &[u8] =
    include_bytes!("../../server-terminals/tests/fixtures/preview-test-ca.der");
const CERTIFICATE: &[u8] =
    include_bytes!("../../server-terminals/tests/fixtures/preview-test-cert.der");
const KEY: &[u8] = include_bytes!("../../server-terminals/tests/fixtures/preview-test-key.der");

// Another certificate for `localhost`, which ran out at the end of 2020, and
// the authority made to sign it.
const EXPIRED_AUTHORITY: &[u8] = include_bytes!("fixtures/expired-ca.der");
const EXPIRED_CERTIFICATE: &[u8] = include_bytes!("fixtures/expired-cert.der");
const EXPIRED_KEY: &[u8] = include_bytes!("fixtures/expired-key.der");

/// Longer than the backend waits before it dials again.
const PAST_A_RETRY: Duration = Duration::from_millis(2500);
const PATIENCE: Duration = Duration::from_secs(60);
/// How long a test may take in all.
const LIMIT: Duration = Duration::from_secs(120);

/// Marks the process a test runs in.
const ALONE: &str = "TERN_TEST_ALONE";
/// Every variable that names a proxy.
const PROXIES: [&str; 8] = [
    "ALL_PROXY",
    "all_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "NO_PROXY",
    "no_proxy",
];

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether this is the process of its own `test` runs in. Elsewhere it runs
/// `test` in one and checks that it passed there: with a home folder of its
/// own, no Keychain, and `authority` as all the computer trusts.
fn alone(test: &str, authority: &[u8], variables: &[(&str, String)]) -> TestResult<bool> {
    if std::env::var_os(ALONE).is_some() {
        // A request that hangs holds its thread, and the runtime waits for it.
        std::thread::spawn(|| {
            std::thread::sleep(LIMIT);
            eprintln!("the test took too long");
            std::process::exit(1);
        });
        return Ok(true);
    }
    let scratch = Scratch(std::env::temp_dir().join(format!("tern-{}-{test}", std::process::id())));
    std::fs::create_dir_all(&scratch.0)?;
    let trusted = scratch.0.join("trusted.pem");
    trust(&trusted, authority)?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", test, "--nocapture"])
        .env_remove("SSL_CERT_DIR")
        .env("SSL_CERT_FILE", &trusted)
        .env("TERN_KEYCHAIN", "off")
        .env(ALONE, "1");
    for name in PROXIES {
        command.env_remove(name);
    }
    for name in [
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
    ] {
        command.env(name, scratch.0.join("home"));
    }
    for (name, value) in variables {
        command.env(name, value);
    }
    let output = command.output()?;
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && said.contains("1 passed"),
        "{said}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(false)
}

/// Makes `authority` all that the computer trusts, as `SSL_CERT_FILE` says.
fn trust(file: &Path, authority: &[u8]) -> TestResult {
    let encoded = base64::engine::general_purpose::STANDARD.encode(authority);
    let mut pem = "-----BEGIN CERTIFICATE-----\n".to_owned();
    for (index, letter) in encoded.chars().enumerate() {
        pem.push(letter);
        if index % 64 == 63 {
            pem.push('\n');
        }
    }
    pem.push_str("\n-----END CERTIFICATE-----\n");
    Ok(std::fs::write(file, pem)?)
}

/// What a server offers in a handshake.
fn tls(
    provider: CryptoProvider,
    versions: &[&'static SupportedProtocolVersion],
    certificate: &'static [u8],
    key: &'static [u8],
) -> TestResult<ServerConfig> {
    Ok(ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(versions)?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(certificate)],
            PrivatePkcs8KeyDer::from(key).into(),
        )?)
}

/// A server that listens on this computer, with or without TLS.
struct Server {
    listener: TcpListener,
    port: u16,
    tls: Arc<ServerConfig>,
}

impl Server {
    async fn start() -> TestResult<Self> {
        Self::with(tls(default_provider(), DEFAULT_VERSIONS, CERTIFICATE, KEY)?).await
    }

    async fn with(tls: ServerConfig) -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let tls = Arc::new(tls);
        Ok(Self {
            listener,
            port,
            tls,
        })
    }

    /// The next client's connection, through the TLS handshake.
    async fn accept(&self) -> TestResult<TlsStream<TcpStream>> {
        let (stream, _) = tokio::time::timeout(PATIENCE, self.listener.accept()).await??;
        Ok(TlsAcceptor::from(self.tls.clone()).accept(stream).await?)
    }

    /// Answers the next client's token exchange, and returns the request.
    async fn exchange(&self) -> TestResult<String> {
        let mut stream = self.accept().await?;
        let request = read_request(&mut stream).await?;
        respond(&mut stream, "200 OK", "", r#"{"access_token":"session"}"#).await?;
        Ok(request)
    }

    /// Takes the next client's WebSocket, and returns it with the credential
    /// it came with.
    async fn socket(
        &self,
    ) -> TestResult<(
        tokio_tungstenite::WebSocketStream<TlsStream<TcpStream>>,
        String,
    )> {
        let stream = self.accept().await?;
        let mut credential = String::new();
        let read = |request: &Request, response: Response| {
            if let Some(value) = request.headers().get("authorization") {
                credential = String::from_utf8_lossy(value.as_bytes()).into_owned();
            }
            Ok(response)
        };
        let socket = tokio_tungstenite::accept_hdr_async(stream, read).await?;
        Ok((socket, credential))
    }

    /// Checks that no one connects for a while.
    async fn nobody_comes(&self) -> TestResult {
        match tokio::time::timeout(PAST_A_RETRY, self.listener.accept()).await {
            Err(_) => Ok(()),
            Ok(_) => Err("tern connected to a server it must not reach".into()),
        }
    }
}

/// The key exchange a client and the server agreed on.
fn key_exchange(stream: &TlsStream<TcpStream>) -> Option<NamedGroup> {
    let (_, session) = stream.get_ref();
    Some(session.negotiated_key_exchange_group()?.name())
}

/// One HTTP request, with its body.
async fn read_request(stream: &mut (impl AsyncRead + Unpin)) -> TestResult<String> {
    let mut request = Vec::new();
    loop {
        let text = String::from_utf8_lossy(&request).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
                .unwrap_or(0);
            if body.len() >= length {
                return Ok(text);
            }
        }
        if stream.read_buf(&mut request).await? == 0 {
            return Err("the client closed before its request ended".into());
        }
    }
}

async fn respond(
    stream: &mut (impl AsyncWrite + Unpin),
    status: &str,
    header: &str,
    body: &str,
) -> TestResult {
    let length = body.len();
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n{header}\r\n{body}"
    );
    stream.write_all(response.as_bytes()).await?;
    Ok(stream.shutdown().await?)
}

/// Pairs as the connect form does, off the runtime's threads.
async fn pair(server: String) -> TestResult<Result<Endpoint, PairingError>> {
    let paired = tokio::task::spawn_blocking(move || {
        pairing::parse(&server, "CODE").and_then(|target| pairing::pair(&target, "tern"))
    });
    Ok(tokio::time::timeout(PATIENCE, paired).await??)
}

fn follow(endpoint: Endpoint) -> TestResult<(Backend, mpsc::UnboundedReceiver<Event>)> {
    let presence = watch::channel(Presence::new(true, true, Instant::now())).1;
    let (to, events) = mpsc::unbounded_channel();
    let sink = Sink::new(&to, |event| event);
    let backend = Backend::start(endpoint, Route::direct, presence, sink)?;
    Ok((backend, events))
}

/// The next word on how the connection is, past the ones that it is dialing.
async fn next_status(events: &mut mpsc::UnboundedReceiver<Event>) -> TestResult<ConnectionStatus> {
    loop {
        let event = tokio::time::timeout(PATIENCE, events.recv()).await?;
        match event.ok_or("the backend stopped")? {
            Event::Status(ConnectionStatus::Connecting) => {}
            Event::Status(status) => return Ok(status),
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_server_is_paired_with_and_followed_across_drops_and_restarts() -> TestResult {
    let test = "a_server_is_paired_with_and_followed_across_drops_and_restarts";
    if !alone(test, AUTHORITY, &[])? {
        return Ok(());
    }
    let server = Server::start().await?;
    let address = format!("https://localhost:{}", server.port);

    let (paired, request) = tokio::join!(pair(address), server.exchange());
    let (endpoint, request) = (paired??, request?);
    assert!(request.starts_with("POST /oauth/token "), "{request}");
    assert!(request.contains("subject_token=CODE"), "{request}");
    assert_eq!(endpoint.origin, format!("wss://localhost:{}", server.port));
    saved::add(&endpoint)?;

    let (backend, mut events) = follow(endpoint.clone())?;
    let (socket, credential) = server.socket().await?;
    assert_eq!(credential, "Bearer session");
    assert_eq!(next_status(&mut events).await?, ConnectionStatus::Connected);
    // The connection drops, and tern comes back on its own.
    drop(socket);
    assert!(matches!(
        next_status(&mut events).await?,
        ConnectionStatus::Disconnected(_)
    ));
    let (_socket, credential) = server.socket().await?;
    assert_eq!(credential, "Bearer session");
    assert_eq!(next_status(&mut events).await?, ConnectionStatus::Connected);
    drop((backend, events));

    // tern starts again with what it saved.
    let saved = saved::load();
    assert_eq!(saved.error, None);
    assert_eq!(saved.endpoints, std::slice::from_ref(&endpoint));
    let (_backend, mut events) = follow(endpoint)?;
    let (_socket, credential) = server.socket().await?;
    assert_eq!(credential, "Bearer session");
    assert_eq!(next_status(&mut events).await?, ConnectionStatus::Connected);
    Ok(())
}

/// `0.0.0.0` reaches this server on macOS and Linux and is no loopback
/// address, so a client that dials it would show.
#[tokio::test]
async fn nothing_is_sent_in_plain_text_past_this_computer() -> TestResult {
    let test = "nothing_is_sent_in_plain_text_past_this_computer";
    if !alone(test, AUTHORITY, &[])? {
        return Ok(());
    }
    let server = Server::start().await?;
    let http = format!("http://0.0.0.0:{}", server.port);
    let ws = format!("ws://0.0.0.0:{}", server.port);

    let refused = PairingError::Reach(ReachError::Unencrypted(http.clone()));
    for typed in [&http, &ws, &format!("{http}/pair#token=CODE")] {
        assert_eq!(pair(typed.clone()).await?, Err(refused.clone()), "{typed}");
    }
    let target = PairingTarget {
        http_origin: http,
        code: "CODE".into(),
    };
    let sent = tokio::task::spawn_blocking(move || pairing::pair(&target, "tern"));
    assert_eq!(sent.await?, Err(refused));

    // A server an earlier version of tern paired with.
    let endpoint = Endpoint {
        origin: ws.clone(),
        bearer_token: "session".into(),
    };
    saved::add(&endpoint)?;
    assert!(matches!(
        Connection::connect(&endpoint).await,
        Err(ConnectError::Reach(ReachError::Unencrypted(address))) if address == ws
    ));
    let mut endpoints = saved::load().endpoints;
    assert_eq!(endpoints, [endpoint]);
    let (_backend, mut events) = follow(endpoints.remove(0))?;
    assert_eq!(
        next_status(&mut events).await?,
        ConnectionStatus::Unencrypted
    );
    server.nobody_comes().await?;
    assert!(events.try_recv().is_err(), "tern dialed it again");
    Ok(())
}

#[tokio::test]
async fn a_certificate_counts_once_the_user_trusts_its_authority() -> TestResult {
    let test = "a_certificate_counts_once_the_user_trusts_its_authority";
    // The certificate itself is trusted here, not the authority that signed it.
    if !alone(test, CERTIFICATE, &[])? {
        return Ok(());
    }
    let server = Server::start().await?;
    let address = format!("https://localhost:{}", server.port);
    let (paired, handshake) = tokio::join!(pair(address.clone()), server.accept());
    let untrusted = PairingError::Reach(ReachError::Untrusted);
    assert_eq!(paired?, Err(untrusted));
    assert!(handshake.is_err(), "tern went on with the handshake");
    let endpoint = Endpoint {
        origin: format!("wss://localhost:{}", server.port),
        bearer_token: "session".into(),
    };
    let (connected, handshake) = tokio::join!(Connection::connect(&endpoint), server.accept());
    assert!(matches!(
        connected,
        Err(ConnectError::Reach(ReachError::Untrusted))
    ));
    assert!(handshake.is_err(), "tern went on with the handshake");

    let trusted = std::env::var_os("SSL_CERT_FILE").ok_or("no file of authorities")?;
    trust(Path::new(&trusted), AUTHORITY)?;
    let (paired, request) = tokio::join!(pair(address), server.exchange());
    request?;
    assert_eq!(paired??, endpoint);
    Ok(())
}

/// A reverse proxy in front of a server offers what its own TLS library has.
#[tokio::test]
async fn a_server_is_reached_whatever_its_tls_offers() -> TestResult {
    let test = "a_server_is_reached_whatever_its_tls_offers";
    if !alone(test, AUTHORITY, &[])? {
        return Ok(());
    }
    let mut without_post_quantum = default_provider();
    without_post_quantum
        .kx_groups
        .retain(|group| group.name() != NamedGroup::X25519MLKEM768);
    let offers = [
        ("TLS 1.3", default_provider(), &TLS13),
        ("TLS 1.2", default_provider(), &TLS12),
        ("no X25519MLKEM768", without_post_quantum, &TLS13),
    ];
    for (offer, provider, version) in offers {
        let server = Server::with(tls(provider, &[version], CERTIFICATE, KEY)?).await?;
        let address = format!("https://localhost:{}", server.port);
        let (paired, request) = tokio::join!(pair(address), server.exchange());
        request.map_err(|error| format!("{offer}: {error}"))?;
        let endpoint = paired??;
        let (connected, socket) = tokio::join!(Connection::connect(&endpoint), server.socket());
        socket.map_err(|error| format!("{offer}: {error}"))?;
        assert!(connected.is_ok(), "{offer}");
    }
    Ok(())
}

/// What is recorded today cannot be read with a quantum computer later, where
/// the server can do the same.
#[tokio::test]
async fn requests_and_sockets_prefer_a_post_quantum_key_exchange() -> TestResult {
    let test = "requests_and_sockets_prefer_a_post_quantum_key_exchange";
    if !alone(test, AUTHORITY, &[])? {
        return Ok(());
    }
    let server = Server::start().await?;
    let address = format!("https://localhost:{}", server.port);
    let post_quantum = Some(NamedGroup::X25519MLKEM768);

    // The server closes after the handshake, so the pairing itself fails.
    let agreed = async { server.accept().await.map(|stream| key_exchange(&stream)) };
    let (_, agreed) = tokio::join!(pair(address), agreed);
    assert_eq!(agreed?, post_quantum, "a request");

    let endpoint = Endpoint {
        origin: format!("wss://localhost:{}", server.port),
        bearer_token: "session".into(),
    };
    let (_connected, socket) = tokio::join!(Connection::connect(&endpoint), server.socket());
    assert_eq!(key_exchange(socket?.0.get_ref()), post_quantum, "a socket");
    Ok(())
}

#[tokio::test]
async fn an_expired_certificate_is_named_as_the_reason() -> TestResult {
    let test = "an_expired_certificate_is_named_as_the_reason";
    if !alone(test, EXPIRED_AUTHORITY, &[])? {
        return Ok(());
    }
    let expired = tls(
        default_provider(),
        DEFAULT_VERSIONS,
        EXPIRED_CERTIFICATE,
        EXPIRED_KEY,
    )?;
    let server = Server::with(expired).await?;
    let names_it = |failure: &ReachError| matches!(failure, ReachError::BadCertificate(reason) if reason.contains("expired"));

    let address = format!("https://localhost:{}", server.port);
    let (paired, handshake) = tokio::join!(pair(address), server.accept());
    let paired = paired?;
    assert!(
        matches!(&paired, Err(PairingError::Reach(failure)) if names_it(failure)),
        "{paired:?}"
    );
    assert!(handshake.is_err(), "tern went on with the handshake");
    let endpoint = Endpoint {
        origin: format!("wss://localhost:{}", server.port),
        bearer_token: "session".into(),
    };
    let (connected, handshake) = tokio::join!(Connection::connect(&endpoint), server.accept());
    assert!(matches!(
        connected,
        Err(ConnectError::Reach(failure)) if names_it(&failure)
    ));
    assert!(handshake.is_err(), "tern went on with the handshake");
    Ok(())
}

#[tokio::test]
async fn a_server_without_https_is_named_as_the_reason() -> TestResult {
    let test = "a_server_without_https_is_named_as_the_reason";
    if !alone(test, AUTHORITY, &[])? {
        return Ok(());
    }
    let server = Server::start().await?;
    // What an HTTP server answers to a handshake it cannot read.
    let answer = async || -> TestResult {
        let (mut stream, _) = server.listener.accept().await?;
        let _ = stream.read(&mut [0; 4096]).await?;
        respond(&mut stream, "400 Bad Request", "", "").await
    };
    let address = format!("localhost.example:{}", server.port);
    let https = pairing::parse(&address, "CODE").map(|target| target.http_origin);
    assert_eq!(https, Ok(format!("https://{address}")));
    let (paired, answered) =
        tokio::join!(pair(format!("https://localhost:{}", server.port)), answer());
    answered?;
    assert_eq!(paired?, Err(PairingError::Reach(ReachError::NoTls)));
    let endpoint = Endpoint {
        origin: format!("wss://localhost:{}", server.port),
        bearer_token: "session".into(),
    };
    let (connected, answered) = tokio::join!(Connection::connect(&endpoint), answer());
    answered?;
    assert!(matches!(
        connected,
        Err(ConnectError::Reach(ReachError::NoTls))
    ));
    Ok(())
}

#[tokio::test]
async fn a_redirect_takes_the_code_nowhere() -> TestResult {
    let test = "a_redirect_takes_the_code_nowhere";
    if !alone(test, AUTHORITY, &[])? {
        return Ok(());
    }
    let (server, elsewhere) = (Server::start().await?, Server::start().await?);
    let location = format!(
        "Location: http://127.0.0.1:{}/oauth/token\r\n",
        elsewhere.port
    );
    let redirect = async {
        let mut stream = server.accept().await?;
        read_request(&mut stream).await?;
        respond(&mut stream, "307 Temporary Redirect", &location, "").await
    };
    let address = format!("https://localhost:{}", server.port);
    let (paired, redirected) = tokio::join!(pair(address), redirect);
    redirected?;
    assert!(
        matches!(paired?, Err(PairingError::Refused(reason)) if reason.contains("307")),
        "the redirect was not refused"
    );
    elsewhere.nobody_comes().await
}

#[tokio::test]
async fn plain_text_to_this_computer_goes_around_a_proxy() -> TestResult {
    let test = "plain_text_to_this_computer_goes_around_a_proxy";
    let proxy = Server::start().await?;
    let named = format!("http://127.0.0.1:{}", proxy.port);
    let variables = [("ALL_PROXY", named.clone()), ("http_proxy", named)];
    if !alone(test, AUTHORITY, &variables)? {
        // The other process has ended, so a request it sent would be here.
        let came = tokio::time::timeout(Duration::from_millis(100), proxy.listener.accept()).await;
        assert!(came.is_err(), "the proxy was handed the request");
        return Ok(());
    }
    let server = Server::start().await?;
    let exchange = async {
        let (mut stream, _) = server.listener.accept().await?;
        let request = read_request(&mut stream).await?;
        respond(&mut stream, "200 OK", "", r#"{"access_token":"session"}"#).await?;
        TestResult::Ok(request)
    };
    let address = format!("http://127.0.0.1:{}", server.port);
    let (paired, request) = tokio::join!(pair(address), exchange);
    assert!(request?.starts_with("POST /oauth/token "));
    assert_eq!(paired??.bearer_token, "session");
    Ok(())
}
