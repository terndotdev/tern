//! The listener for clients on other computers (`--listen-remote`), apart from the one tern's
//! app and the agents on this computer use.
//!
//! It has a router of its own that names each route a remote client needs, so a route added
//! to the other listener is not reachable from outside until someone adds it here too. `/mcp`
//! is not here: agents reach it on this computer. What a session may do here is in
//! [`tern_server_auth::remote`].
//!
//! It speaks plain HTTP on a loopback address, and whatever listens to the network in front of
//! it ends TLS on this computer.

use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use hyper::body::Incoming;
use hyper::header::HeaderValue;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

use tern_server_auth::remote::limits::{Limited, Limits};
use tern_server_auth::remote::{Reach, same_origin, source};
use tern_server_wire::Body;

use super::{Own, access, assets, devices, http, not_found, now_ms, plain, spawn_boxed};

/// Connections served at once. A socket that opened no longer counts, so this many clients
/// that have not shown a credential yet can wait on the server, and no more.
const MAX_CONNECTIONS: usize = 256;
/// How long a connection may take to send a request's headers, or stay idle between two.
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to wait after a connection could not be accepted, such as with too many files open.
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);

/// Binds the listener. An address other computers can reach is refused, since a session
/// would cross the network in plain text.
pub async fn bind(address: &str) -> Result<TcpListener, String> {
    let resolved: Vec<SocketAddr> = tokio::net::lookup_host(address)
        .await
        .map_err(|error| format!("cannot listen for remote clients on {address}: {error}"))?
        .collect();
    if resolved.is_empty() || !resolved.iter().all(|address| address.ip().is_loopback()) {
        return Err(format!(
            "--listen-remote takes an address on this computer, such as 127.0.0.1:3781, not \
             {address}. Put what ends TLS in front of it (docs/server.md, \"Servers on other \
             computers\")."
        ));
    }
    TcpListener::bind(resolved.as_slice())
        .await
        .map_err(|error| format!("cannot listen for remote clients on {address}: {error}"))
}

/// Serves remote clients on `listener` until it is dropped.
pub async fn serve(listener: TcpListener, own: Arc<Own>) {
    let limits = Arc::new(Limits::default());
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        // The semaphore is never closed.
        let Ok(connection) = connections.clone().acquire_owned().await else {
            return;
        };
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::warn!(%error, "could not accept a remote client");
                tokio::time::sleep(ACCEPT_PAUSE).await;
                continue;
            }
        };
        let (own, limits) = (own.clone(), limits.clone());
        spawn_boxed(Box::pin(async move {
            let _connection = connection;
            let service = service_fn(move |request: Request<Incoming>| {
                let (own, limits) = (own.clone(), limits.clone());
                async move { Ok::<_, Infallible>(answer(request, own, &limits, peer.ip()).await) }
            });
            let served = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades()
                .await;
            if let Err(error) = served
                && !error.is_incomplete_message()
            {
                tracing::debug!(%error, "a remote connection ended with an error");
            }
        }));
    }
}

async fn answer(
    mut request: Request<Incoming>,
    own: Arc<Own>,
    limits: &Limits,
    peer: IpAddr,
) -> Response<Body> {
    // Clients reach the server over TLS, and a DPoP proof names the address they used.
    request
        .headers_mut()
        .insert("x-forwarded-proto", HeaderValue::from_static("https"));
    // An asset's address is its credential, and a page served from one has no origin.
    if assets::http::handles(request.uri().path()) {
        return assets::http::answer(request, own.assets.clone()).await;
    }
    if !same_origin(request.headers()) {
        return plain(
            StatusCode::FORBIDDEN,
            "This server answers only its own page.",
        );
    }
    let source = source(request.headers(), peer);
    if request.uri().path() == access::http::TOKEN_ROUTE {
        return pair(request, own, limits, source).await;
    }
    let ticket = access::http::handles(request.uri().path());
    let response = route(request, own, peer).await;
    let limited = match response.status() {
        StatusCode::UNAUTHORIZED => limits.credential_failed(source, now_ms()),
        StatusCode::OK if ticket => limits.ticket(source, now_ms()).err(),
        _ => None,
    };
    limited.map_or(response, refuse)
}

/// `POST /oauth/token`: refused before the code is looked at while `source` must wait.
async fn pair(
    request: Request<Incoming>,
    own: Arc<Own>,
    limits: &Limits,
    source: IpAddr,
) -> Response<Body> {
    if let Err(limited) = limits.pair(source, now_ms()) {
        return refuse(limited);
    }
    let response = http::auth_route(request, own, source, Reach::Remote).await;
    match response.status() {
        StatusCode::UNAUTHORIZED => limits.pairing_failed(source, now_ms()),
        StatusCode::OK => limits.paired(source, now_ms()),
        _ => {}
    }
    response
}

fn refuse(limited: Limited) -> Response<Body> {
    http::respond(access::http::rate_limited(limited))
}

/// The routes a remote client needs besides pairing and assets.
async fn route(request: Request<Incoming>, own: Arc<Own>, peer: IpAddr) -> Response<Body> {
    let path = request.uri().path();
    if let Some(thread_id) = http::history_thread(path) {
        return http::history(request, own, thread_id, Reach::Remote).await;
    }
    if access::http::handles(path) {
        return http::auth_route(request, own, peer, Reach::Remote).await;
    }
    if devices::handles(path) {
        return devices::route(request, own, Reach::Remote).await;
    }
    if http::DESCRIPTOR_ROUTES.contains(&path) {
        return http::descriptor(&request, &own, Reach::Remote);
    }
    if path == "/ws" {
        return super::upgrade_websocket(request, own, Reach::Remote).await;
    }
    let web = own.web_client().await;
    web.respond(&request).unwrap_or_else(not_found)
}
