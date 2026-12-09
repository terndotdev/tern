//! The device hub proxy (`/api/device-hub/*`), the half of `device/DeviceHubProxy.ts` that
//! decides who may reach a hub.
//!
//! The hubs the device tools start listen on loopback and run whatever they are sent, so the
//! proxy lets through only the paths the client uses, with the credential's scope: reading
//! streams and listings needs `orchestration:read`; input, tuning a stream and every socket but
//! the device list need `orchestration:operate`. Rust checks the path, the credential (a media
//! ticket or the request's own, `authenticateMediaRequest`) and the scope, then passes the
//! request on to upstream's handler, which the bridge runs on a loopback port
//! (`bridge/src/devices.ts`), with a secret and the session in headers. That handler finds the
//! hub (`503` while none runs), answers screenshots itself and proxies the rest, sockets
//! included. A response or socket ends when its session is revoked or expires, as upstream's
//! does. The opt-in Rust device service forwards directly from this same authenticated route.

use std::sync::{Arc, LazyLock, OnceLock};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo};
use regex::Regex;
use serde_json::json;
use tern_server_devices::hub::{HubProxy, Invalidation, safe_path, until_invalidated};

use super::{Own, access, http, now_ms};
use crate::auth::Upgrade;
use crate::bridge::Bridge;
use crate::own::Body;

/// `DEVICE_HUB_ROUTE_PREFIX`.
const PREFIX: &str = tern_server_devices::HUB_BASE_PATH;
/// What the bridge's hub proxy reads Rust's secret and the session from (`bridge/src/devices.ts`).
const SECRET_HEADER: &str = "x-tern-device-hub-secret";
const SESSION_HEADER: &str = "x-tern-device-hub-session";
const SCOPES_HEADER: &str = "x-tern-device-hub-scopes";
const READ_SCOPE: &str = "orchestration:read";
const OPERATE_SCOPE: &str = "orchestration:operate";

fn patterns(sources: &[&str]) -> Vec<Regex> {
    sources
        .iter()
        .map(|source| Regex::new(source).expect("a hub path pattern compiles"))
        .collect()
}

/// `ALLOWED_PATHS`: what a client may read.
static ALLOWED: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    patterns(&[
        r"^/api/devices$",
        r"^/vendor/serve-sim/api$",
        r"^/vendor/serve-sim/api/screenshot$",
        r"^/vendor/serve-sim/api/event-log(/events)?$",
        r"^/vendor/serve-sim/helper/[^/]+/(stream\.mjpeg|stream\.avcc|config|health|ax|foreground)$",
        r"^/vendor/serve-sim/helper/[^/]+/panel/(1|3)/stream\.avcc$",
        r"^/vendor/serve-sim/helper/[^/]+/webrtc/(offer|close)$",
        r"^/vendor/serve-sim/appstate$",
        r"^/vendor/serve-emu/api$",
        r"^/vendor/serve-emu/api/(devices|screenshot|stream-mode|stream-settings|accessibility|fold)$",
        r"^/vendor/serve-emu/health$",
    ])
});

/// `MUTABLE_PATHS`: the paths that take methods besides `GET`.
static MUTABLE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    patterns(&[
        r"^/vendor/serve-sim/api/screenshot$",
        r"^/vendor/serve-sim/helper/[^/]+/webrtc/(offer|close)$",
        r"^/vendor/serve-emu/webrtc/(offer|close)$",
        r"^/vendor/serve-emu/api/(screenshot|stream-mode|stream-settings)$",
        r"^/vendor/serve-emu/api/fold$",
    ])
});

/// `ALLOWED_WS_PATHS`.
static SOCKETS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    patterns(&[
        r"^/api/devices/ws$",
        r"^/vendor/serve-sim/helper/ws$",
        r"^/vendor/serve-emu/ws$",
    ])
});

/// Writes that tune a stream or fold a device, which control it.
static CONTROLS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/api/(stream-(mode|settings)|fold)$").expect("compiles"));

/// Whether `path` is the hub proxy's.
pub fn handles(path: &str) -> bool {
    path.starts_with("/api/device-hub/")
}

/// What a hub request needs before it reaches the bridge.
#[derive(Debug, PartialEq, Eq)]
enum Admission {
    NotFound,
    MethodNotAllowed,
    /// Allowed, for a session with this scope.
    Needs(&'static str),
}

/// The handler's checks before authentication, in its order.
fn admit(hub_path: &str, method: &Method, upgrade: bool) -> Admission {
    let matches = |paths: &[Regex]| paths.iter().any(|pattern| pattern.is_match(hub_path));
    if !safe_path(hub_path) {
        return Admission::NotFound;
    }
    let allowed = if upgrade {
        matches(&SOCKETS)
    } else {
        matches(&ALLOWED) || matches(&MUTABLE)
    };
    if !allowed {
        return Admission::NotFound;
    }
    let read_only = method == Method::GET || method == Method::HEAD;
    if !upgrade && !matches(if read_only { &ALLOWED } else { &MUTABLE }) {
        return Admission::MethodNotAllowed;
    }
    let controls =
        (upgrade && hub_path != "/api/devices/ws") || (!read_only && CONTROLS.is_match(hub_path));
    Admission::Needs(if controls { OPERATE_SCOPE } else { READ_SCOPE })
}

/// Where hub requests go: the bridge's proxy.
pub struct DeviceHub {
    /// Proves to the bridge's proxy that a request came through Rust.
    secret: String,
    bridge: OnceLock<Arc<Bridge>>,
    client: Client<HttpConnector, Body>,
    rust: OnceLock<HubProxy>,
}

impl DeviceHub {
    pub fn new() -> Arc<Self> {
        let secret = crate::own::secrets::random(32)
            .map(|bytes| crate::auth::encoding::base64url_encode(&bytes))
            .unwrap_or_else(|_| uuid::Uuid::new_v4().simple().to_string());
        Arc::new(Self {
            secret,
            bridge: OnceLock::new(),
            client: Client::builder(TokioExecutor::new()).build_http(),
            rust: OnceLock::new(),
        })
    }

    pub fn attach(&self, bridge: Arc<Bridge>) {
        let _ = self.bridge.set(bridge);
    }
}

fn text(status: StatusCode, body: &'static str) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from_static(body.as_bytes()))
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

fn is_websocket_upgrade(request: &Request<Incoming>) -> bool {
    request
        .headers()
        .get(header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
}

/// `/api/device-hub/*`.
pub async fn route(request: Request<Incoming>, own: Arc<Own>) -> Response<Body> {
    let hub_path = request.uri().path()[PREFIX.len()..].to_owned();
    let upgrade = is_websocket_upgrade(&request);
    let scope = match admit(&hub_path, request.method(), upgrade) {
        Admission::NotFound => return text(StatusCode::NOT_FOUND, "Not Found"),
        Admission::MethodNotAllowed => {
            return text(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
        }
        Admission::Needs(scope) => scope,
    };
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or(request.uri().path(), |path| path.as_str())
        .to_owned();
    let presented = Upgrade::read(request.headers(), &path_and_query);
    let method = request.method().as_str().to_owned();
    let access = own.access.clone();
    let verdict = tokio::task::spawn_blocking(move || {
        access.authenticate_media(&presented, &method, now_ms())
    })
    .await;
    let session = match verdict {
        Ok(Ok(session)) => session,
        Ok(Err(access::Error::Refused(refusal))) => {
            return http::refused(request.headers(), &refusal);
        }
        Ok(Err(access::Error::Store(error))) => {
            tracing::warn!(%error, "could not check a device hub request's session");
            return http::respond(access::http::internal("internal_error"));
        }
        Err(_) => return http::respond(access::http::internal("internal_error")),
    };
    if !session.scopes.iter().any(|held| held == scope) {
        return http::scope_required(scope);
    }
    if let Some(devices) = own.turns.device_service() {
        return own
            .devices
            .rust
            .get_or_init(HubProxy::default)
            .forward(
                devices,
                request,
                &hub_path,
                upgrade,
                ended(own.access.clone(), session.session_id),
            )
            .await;
    }
    forward(request, own, session, &path_and_query, upgrade).await
}

/// Passes an admitted request on to the bridge's proxy.
async fn forward(
    mut request: Request<Incoming>,
    own: Arc<Own>,
    session: crate::auth::Verified,
    path_and_query: &str,
    upgrade: bool,
) -> Response<Body> {
    let hub = own.devices.clone();
    let unavailable = || text(StatusCode::SERVICE_UNAVAILABLE, "Device hub is not running");
    let Some(bridge) = hub.bridge.get() else {
        return unavailable();
    };
    let port = match bridge
        .request("deviceHub.address", json!({ "secret": hub.secret }))
        .await
    {
        Ok(answer) if answer["port"].is_u64() => answer["port"].as_u64().unwrap_or_default(),
        Ok(answer) => {
            tracing::warn!(%answer, "the bridge's device hub proxy has no port");
            return unavailable();
        }
        Err(error) => {
            tracing::warn!(%error, "the bridge's device hub proxy did not start");
            return unavailable();
        }
    };
    let client_upgrade = upgrade.then(|| hyper::upgrade::on(&mut request));
    let (mut parts, body) = request.into_parts();
    let Ok(uri) = format!("http://127.0.0.1:{port}{path_and_query}").parse() else {
        return unavailable();
    };
    parts.uri = uri;
    if !upgrade {
        parts.headers.remove(header::CONNECTION);
    }
    for (name, value) in [
        (SECRET_HEADER, hub.secret.clone()),
        (SESSION_HEADER, session.session_id.clone()),
        (SCOPES_HEADER, session.scopes.join(" ")),
    ] {
        if let Ok(value) = HeaderValue::from_str(&value) {
            parts.headers.insert(HeaderName::from_static(name), value);
        }
    }
    let request = Request::from_parts(parts, body.boxed());
    let mut response = match hub.client.request(request).await {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(%error, "the bridge's device hub proxy did not answer");
            return unavailable();
        }
    };
    let ended = ended(own.access.clone(), session.session_id);
    if let Some(client_upgrade) = client_upgrade
        && response.status() == StatusCode::SWITCHING_PROTOCOLS
    {
        let bridge_upgrade = hyper::upgrade::on(&mut response);
        tokio::spawn(async move {
            let Ok((client, bridge)) = tokio::try_join!(client_upgrade, bridge_upgrade) else {
                return;
            };
            let (mut client, mut bridge) = (TokioIo::new(client), TokioIo::new(bridge));
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut client, &mut bridge) => {}
                _ = ended => {}
            }
        });
        let (parts, _) = response.into_parts();
        return Response::from_parts(parts, Empty::new().map_err(|never| match never {}).boxed());
    }
    let (parts, body) = response.into_parts();
    Response::from_parts(parts, until_invalidated(body.boxed(), ended))
}

/// Resolves when the session can no longer reach a hub (`awaitInvalidation`).
fn ended(access: Arc<access::Access>, session_id: String) -> Invalidation {
    Box::pin(access.invalidated(session_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_hub_paths_the_client_uses_get_through_with_their_scope() {
        let get = |path: &str| admit(path, &Method::GET, false);
        let post = |path: &str| admit(path, &Method::POST, false);
        let socket = |path: &str| admit(path, &Method::GET, true);
        assert_eq!(get("/api/devices"), Admission::Needs(READ_SCOPE));
        assert_eq!(
            get("/vendor/serve-sim/helper/abc/stream.mjpeg"),
            Admission::Needs(READ_SCOPE)
        );
        assert_eq!(get("/vendor/serve-sim/exec"), Admission::NotFound);
        assert_eq!(get("/"), Admission::NotFound);
        // A write path takes no GET, and a read path no POST.
        assert_eq!(
            get("/vendor/serve-emu/webrtc/offer"),
            Admission::MethodNotAllowed
        );
        assert_eq!(post("/api/devices"), Admission::MethodNotAllowed);
        assert_eq!(
            post("/vendor/serve-emu/webrtc/offer"),
            Admission::Needs(READ_SCOPE)
        );
        assert_eq!(
            post("/vendor/serve-emu/api/stream-mode"),
            Admission::Needs(OPERATE_SCOPE)
        );
        assert_eq!(
            post("/vendor/serve-emu/api/fold"),
            Admission::Needs(OPERATE_SCOPE)
        );
        // Sockets: only the device list's is read-only.
        assert_eq!(socket("/api/devices/ws"), Admission::Needs(READ_SCOPE));
        assert_eq!(
            socket("/vendor/serve-sim/helper/ws"),
            Admission::Needs(OPERATE_SCOPE)
        );
        assert_eq!(socket("/api/devices"), Admission::NotFound);
    }
}
