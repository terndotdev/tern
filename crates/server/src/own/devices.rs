//! The authenticated device hub proxy for own mode.

use std::sync::{Arc, LazyLock};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use regex::Regex;
use tern_server_devices::hub::{Invalidation, safe_path};

use super::{Own, access, http, now_ms, shell::Shell};
use crate::auth::Upgrade;
use crate::own::Body;
use tern_server_devices::Request as DeviceRequest;

/// `DEVICE_HUB_ROUTE_PREFIX`.
const PREFIX: &str = tern_server_devices::HUB_BASE_PATH;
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

/// The loopback MCP bridge already checked its invocation's per-thread capability.
pub(super) async fn agent_call(
    own: &Own,
    request: serde_json::Value,
) -> Result<serde_json::Value, crate::bridge::RpcError> {
    use crate::bridge::RpcError;
    use serde_json::{Value, json};
    use tern_server_wire::Answer;

    let invalid = || RpcError::new(RpcError::INVALID_PARAMS, "Invalid MCP device request.");
    let args = &request["input"];
    let text = |key: &str, max: usize| {
        args[key]
            .as_str()
            .filter(|text| !text.is_empty() && text.len() <= max)
            .ok_or_else(invalid)
    };
    let failed = |error: Value| {
        let mut rpc = RpcError::new(
            RpcError::FAILED,
            "The device service could not complete the request.",
        );
        rpc.data = Some(error);
        rpc
    };
    let devices = &own.devices;
    let result = match request["operation"].as_str() {
        Some("state") => Ok(devices.agent_snapshot()),
        Some("ready") => devices
            .agent_ready(text("hostId", 128)?)
            .await
            .map(Value::from),
        Some("target") => {
            let target = devices
                .agent_target(
                    text("threadId", 512)?,
                    text("hostId", 128)?,
                    text("deviceId", 256)?,
                )
                .await
                .map_err(failed)?;
            let args = target
                .args
                .iter()
                .map(|arg| arg.to_str().ok_or_else(invalid))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json!({
                "agentDeviceId": target.agent_device_id, "session": target.session,
                "args": args, "installDirectory": target.install_directory,
            }))
        }
        Some("launcher") => devices
            .agent_launcher(
                text("threadId", 512)?,
                text("hostId", 128)?,
                text("deviceId", 256)?,
            )
            .await
            .map(|path| {
                path.and_then(|path| path.to_str().map(str::to_owned))
                    .map(Value::from)
                    .unwrap_or(Value::Null)
            }),
        Some("screenshot") => {
            devices
                .agent_screenshot(
                    text("threadId", 512)?,
                    text("hostId", 128)?,
                    text("deviceId", 256)?,
                )
                .await
        }
        Some("device.list") => {
            let input =
                DeviceRequest::decode("device.list", Some(json!({}))).map_err(|_| invalid())?;
            match devices.call_agent(input, None).await {
                Answer::Exit(answer) => answer.map(|_| devices.agent_snapshot()),
                Answer::Defect(_) => return Err(invalid()),
            }
        }
        Some(method @ ("device.open" | "device.close")) => {
            let input = DeviceRequest::decode(method, Some(args.clone())).map_err(|_| invalid())?;
            let root = workspace_for(&own.shell, &input).await;
            match devices.call_agent(input, root.as_deref()).await {
                Answer::Exit(answer) => answer,
                Answer::Defect(_) => return Err(invalid()),
            }
        }
        _ => return Err(invalid()),
    };
    result.map_err(failed)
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
