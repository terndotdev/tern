//! The listener for clients on other computers (`--listen-remote`), apart from the one tern's
//! app and the agents on this computer use.
//!
//! It has a router of its own that names each route a remote client needs, so a route added
//! to the other listener is not reachable from outside until someone adds it here too. `/mcp`
//! is not here: agents reach it on this computer. What a session may do here is in
//! [`tern_server_auth::remote`].
//!
//! It speaks plain HTTP on a loopback address, and whatever listens to the network in front of
//! it ends TLS on this computer. It starts and stops while the server runs ([`Remote`]).

mod control;
mod cut;
mod listening;

use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};

use hyper::body::Incoming;
use hyper::header::HeaderValue;
use hyper::{Request, Response, StatusCode};
use tokio::net::TcpListener;

use tern_server_auth::remote::limits::{Limited, Limits};
use tern_server_auth::remote::{Reach, same_origin, source};
use tern_server_wire::Body;

pub use control::{handles as controls, route as control};
pub use listening::{Remote, StartError};

use super::{Own, access, assets, devices, http, not_found, now_ms, plain, spawn_boxed};

/// Binds the listener `--listen-remote` names, and says what is wrong with that when it cannot.
pub async fn bind(address: &str) -> Result<TcpListener, String> {
    let bound = match listening::resolve(address).await {
        Ok(addresses) => listening::listen(&addresses).await,
        Err(error) => Err(error),
    };
    bound.map_err(|error| {
        let why = match error {
            StartError::NotLoopback => {
                return format!(
                    "--listen-remote takes an address on this computer, such as 127.0.0.1:3781, not \
                     {address}. Put what ends TLS in front of it (docs/server.md, \"Servers on other \
                     computers\")."
                );
            }
            StartError::Invalid(why) | StartError::Taken(why) | StartError::Failed(why) => why,
            StartError::Elsewhere(address) => format!("the server listens on {address}"),
        };
        format!("cannot listen for remote clients on {address}: {why}")
    })
}

/// Who must wait before trying again, and the clock their waits run on.
struct Attempts {
    limits: Limits,
    clock: Mutex<fn() -> i64>,
}

impl Default for Attempts {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            clock: Mutex::new(now_ms),
        }
    }
}

impl Attempts {
    fn now_ms(&self) -> i64 {
        // Only a whole clock is ever put there, so one that panicked meanwhile left it good.
        let clock = *self.clock.lock().unwrap_or_else(PoisonError::into_inner);
        clock()
    }
}

async fn answer(
    mut request: Request<Incoming>,
    own: Arc<Own>,
    attempts: &Attempts,
    peer: IpAddr,
) -> Response<Body> {
    // Clients reach the server over TLS, and a DPoP proof names the address they used.
    request
        .headers_mut()
        .insert("x-forwarded-proto", HeaderValue::from_static("https"));
    // An asset's address is its credential, and a page served from one has no origin.
    if assets::http::handles(request.uri().path()) {
        return http::asset(request, &own).await;
    }
    if !same_origin(request.headers()) {
        return plain(
            StatusCode::FORBIDDEN,
            "This server answers only its own page.",
        );
    }
    let source = source(request.headers(), peer);
    if request.uri().path() == access::http::TOKEN_ROUTE {
        return pair(request, own, attempts, source).await;
    }
    let ticket = access::http::issues_tickets(request.uri().path());
    let response = route(request, own, peer).await;
    let limits = &attempts.limits;
    let limited = match response.status() {
        StatusCode::UNAUTHORIZED => limits.credential_failed(source, attempts.now_ms()),
        StatusCode::OK if ticket => limits.ticket(source, attempts.now_ms()).err(),
        _ => None,
    };
    limited.map_or(response, refuse)
}

/// `POST /oauth/token`: refused before the code is looked at while `source` must wait.
async fn pair(
    request: Request<Incoming>,
    own: Arc<Own>,
    attempts: &Attempts,
    source: IpAddr,
) -> Response<Body> {
    let limits = &attempts.limits;
    if let Err(limited) = limits.pair(source, attempts.now_ms()) {
        return refuse(limited);
    }
    let response = http::auth_route(request, own, source, Reach::Remote).await;
    match response.status() {
        StatusCode::UNAUTHORIZED => limits.pairing_failed(source, attempts.now_ms()),
        StatusCode::OK => limits.paired(source, attempts.now_ms()),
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
