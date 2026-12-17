//! The authenticated device hub proxy for own mode.

use std::sync::{Arc, LazyLock};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use regex::{Regex, RegexSet};
use tern_server_devices::hub::{Invalidation, safe_path};

use super::{Own, access, http, now_ms, shell::Shell};
use crate::auth::Upgrade;
use crate::own::Body;
use tern_server_devices::Request as DeviceRequest;

/// `DEVICE_HUB_ROUTE_PREFIX`.
const PREFIX: &str = tern_server_devices::HUB_BASE_PATH;
const READ_SCOPE: &str = "orchestration:read";
const OPERATE_SCOPE: &str = "orchestration:operate";

/// `ALLOWED_PATHS`: what a client may read.
#[expect(
    clippy::expect_used,
    reason = "the fixed short patterns use balanced groups, one character class and valid quantifiers"
)]
static ALLOWED: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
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
    ]).expect("fixed hub paths compile")
});

/// `MUTABLE_PATHS`: the paths that take methods besides `GET`.
#[expect(
    clippy::expect_used,
    reason = "the fixed short patterns use balanced alternations and valid anchors"
)]
static MUTABLE: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"^/vendor/serve-sim/api/screenshot$",
        r"^/vendor/serve-sim/helper/[^/]+/webrtc/(offer|close)$",
        r"^/vendor/serve-emu/webrtc/(offer|close)$",
        r"^/vendor/serve-emu/api/(screenshot|stream-mode|stream-settings)$",
        r"^/vendor/serve-emu/api/fold$",
    ])
    .expect("fixed hub paths compile")
});

/// `ALLOWED_WS_PATHS`.
#[expect(
    clippy::expect_used,
    reason = "the fixed literal paths contain only ordinary characters and valid anchors"
)]
static SOCKETS: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"^/api/devices/ws$",
        r"^/vendor/serve-sim/helper/ws$",
        r"^/vendor/serve-emu/ws$",
    ])
    .expect("fixed hub paths compile")
});

/// Writes that tune a stream or fold a device, which control it.
#[expect(
    clippy::expect_used,
    reason = "the fixed short pattern has balanced nested alternatives and a valid end anchor"
)]
static CONTROLS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/api/(stream-(mode|settings)|fold)$").expect("compiles"));

/// Whether `path` is the hub proxy's.
pub fn handles(path: &str) -> bool {
    path.starts_with("/api/device-hub/")
}

/// The permissions required to reach the hub.
#[derive(Debug, PartialEq, Eq)]
enum Admission {
    NotFound,
    MethodNotAllowed,
    /// Allowed, for a session with this scope.
    Needs(&'static str),
}

/// The handler's checks before authentication, in its order.
fn admit(hub_path: &str, method: &Method, upgrade: bool) -> Admission {
    if !safe_path(hub_path) {
        return Admission::NotFound;
    }
    let allowed = if upgrade {
        SOCKETS.is_match(hub_path)
    } else {
        ALLOWED.is_match(hub_path) || MUTABLE.is_match(hub_path)
    };
    if !allowed {
        return Admission::NotFound;
    }
    let read_only = method == Method::GET || method == Method::HEAD;
    let method_paths = if read_only { &ALLOWED } else { &MUTABLE };
    if !upgrade && !method_paths.is_match(hub_path) {
        return Admission::MethodNotAllowed;
    }
    let controls =
        (upgrade && hub_path != "/api/devices/ws") || (!read_only && CONTROLS.is_match(hub_path));
    Admission::Needs(if controls { OPERATE_SCOPE } else { READ_SCOPE })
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
    own.device_hub
        .forward(
            &own.devices,
            request,
            &hub_path,
            upgrade,
            ended(own.access.clone(), session.session_id),
        )
        .await
}

/// Resolves when the session can no longer reach a hub (`awaitInvalidation`).
fn ended(access: Arc<access::Access>, session_id: String) -> Invalidation {
    Box::pin(access.invalidated(session_id))
}

pub(super) async fn workspace_for(shell: &Arc<Shell>, request: &DeviceRequest) -> Option<String> {
    let thread = request.workspace_thread()?.to_owned();
    let shell = shell.clone();
    tokio::task::spawn_blocking(move || workspace_root(&shell, &thread))
        .await
        .ok()
        .flatten()
}

fn workspace_root(shell: &Shell, thread_id: &str) -> Option<String> {
    let thread = shell.thread_shell(thread_id).ok()?;
    if let Some(path) = thread["worktreePath"]
        .as_str()
        .filter(|path| !path.is_empty())
    {
        return Some(path.to_owned());
    }
    let ids = [thread["projectId"].as_str()?.to_owned()];
    let projects = shell.project_shells(Some(&ids)).ok()?;
    projects.as_array()?.first()?["workspaceRoot"]
        .as_str()
        .map(str::to_owned)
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
        assert_eq!(
            get("/vendor/serve-sim/api/event-log/events"),
            Admission::Needs(READ_SCOPE)
        );
        assert_eq!(
            get("/vendor/serve-sim/helper/abc/streamXmjpeg"),
            Admission::NotFound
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
