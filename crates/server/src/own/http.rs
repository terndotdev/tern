//! The HTTP routes own mode serves besides `/ws` and the asset routes: the thread history page
//! tern reads older rows from (`GET /api/orchestration/threads/:threadId/history`,
//! `orchestration-v2/http.ts`), the environment descriptor, and the auth routes
//! (`access::http`).
//!
//! The history request is checked as upstream's `HttpApi` endpoint checks it: a session with
//! `orchestration:read`, the orchestration protocol header and a trimmed, non-empty `cursor`.
//! Errors carry upstream's tagged bodies; their `traceId` is a random one, as upstream's names
//! its span.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use serde_json::{Map, Value};
use tern_protocol::ORCHESTRATION_PROTOCOL_VERSION;
use tern_server_auth::remote::Reach;
use tern_server_store::work::awaited;

use super::compression::{self, Encoding};
use super::reads::PageError;
use super::{Own, access, now_ms};
use crate::auth::Upgrade;
use crate::orchestration::schema::js_trim;
use crate::own::Body;

/// The header that names the protocol, today's first and then the one apps from before #910 send.
/// It must name [`ORCHESTRATION_PROTOCOL_VERSION`].
const PROTOCOL_HEADERS: [&str; 2] = [
    "x-tern-orchestration-protocol",
    "x-t3-orchestration-protocol",
];

/// The thread a history request names, when the path is the history route.
pub fn history_thread(path: &str) -> Option<String> {
    let thread = path
        .strip_prefix("/api/orchestration/threads/")?
        .strip_suffix("/history")?;
    (!thread.is_empty() && !thread.contains('/')).then(|| percent_decode(thread))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = |at: usize| {
            bytes
                .get(at)
                .and_then(|byte| char::from(*byte).to_digit(16))
        };
        match (bytes[index], hex(index + 1), hex(index + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                index += 3;
            }
            (byte, ..) => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn json(status: StatusCode, value: &Value) -> Response<Body> {
    bytes(status, Bytes::from(value.to_string()))
}

fn bytes(status: StatusCode, json: Bytes) -> Response<Body> {
    let mut response = Response::new(Full::new(json).map_err(|never| match never {}).boxed());
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// `value` as [`json`] answers it, in gzip when it is long and the client takes that. Call it off
/// the async threads, which compressing would hold up.
fn large_json(value: &Value, gzip: bool) -> Response<Body> {
    let text = value.to_string();
    let compressed = gzip.then(|| compression::gzip(text.as_bytes())).flatten();
    let encoded = compressed.is_some();
    let mut response = bytes(
        StatusCode::OK,
        compressed.map_or_else(|| Bytes::from(text), Bytes::from),
    );
    let headers = response.headers_mut();
    headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if encoded {
        headers.insert(
            header::CONTENT_ENCODING,
            HeaderValue::from_static(Encoding::Gzip.name()),
        );
    }
    response
}

fn trace_id() -> String {
    super::secrets::random(16)
        .map(|bytes| bytes.iter().map(|byte| format!("{byte:02x}")).collect())
        .unwrap_or_else(|_| "0".repeat(32))
}

/// Where own mode describes itself without a session.
pub const DESCRIPTOR_ROUTES: [&str; 2] = [
    "/.well-known/tern/environment",
    // Where it was before #910.
    "/.well-known/t3/environment",
];

/// `GET /.well-known/tern/environment`. Anyone may ask, so a remote client is not told what
/// this computer is called until it has a session.
pub fn descriptor(request: &Request<Incoming>, own: &Own, reach: Reach) -> Response<Body> {
    match own.environment() {
        Some(environment) if request.method() == Method::GET => {
            let descriptor = match reach {
                Reach::Local => environment.descriptor(),
                Reach::Remote => environment.public_descriptor(),
            };
            json(StatusCode::OK, &descriptor)
        }
        _ => not_found(),
    }
}

pub(super) fn not_found() -> Response<Body> {
    error(
        StatusCode::NOT_FOUND,
        "EnvironmentResourceNotFoundError",
        "not_found",
        "route_not_found",
        None,
    )
}

/// What an auth route answers, as a response.
pub fn respond(answer: access::http::Answer) -> Response<Body> {
    let (body, content_type) = match answer.body {
        access::http::Body::Json(value) => {
            (Bytes::from(value.to_string()), Some("application/json"))
        }
        access::http::Body::Text(text) => (Bytes::from(text), None),
        access::http::Body::Empty => (Bytes::new(), None),
    };
    let mut response = Response::new(Full::new(body).map_err(|never| match never {}).boxed());
    *response.status_mut() =
        StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if let Some(content_type) = content_type {
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    }
    for (name, value) in answer.headers {
        if let Ok(value) = HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

/// The asset and upload routes. A URL's signature opens it, for as long as the session it was made
/// for may use the server.
pub async fn asset(request: Request<Incoming>, own: &Own) -> Response<Body> {
    let access = own.access.clone();
    let live = Arc::new(move |session: &str| access.is_live(session, now_ms()));
    super::assets::http::answer(request, own.assets.clone(), live).await
}

/// The largest body [`small_body`] reads, and how long it waits for one.
const BODY_LIMIT: usize = 64 * 1024;
const BODY_TIMEOUT: Duration = Duration::from_secs(10);

/// The body of a request that needs no more than a few fields. `None` for one that is larger or
/// does not come.
pub(super) async fn small_body(body: Incoming) -> Option<Bytes> {
    let body = http_body_util::Limited::new(body, BODY_LIMIT).collect();
    let body = tokio::time::timeout(BODY_TIMEOUT, body).await;
    Some(body.ok()?.ok()?.to_bytes())
}

/// The auth routes (`access::http`) and, on the listener for this computer, the ones that
/// administer devices (`access::admin`).
pub async fn auth_route(
    request: Request<Incoming>,
    own: Arc<Own>,
    peer: IpAddr,
    reach: Reach,
) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let Some(body) = small_body(body).await else {
        return schema_error();
    };
    let access = own.access.clone();
    let answer = tokio::task::spawn_blocking(move || {
        let path_and_query = parts
            .uri
            .path_and_query()
            .map_or(parts.uri.path(), |path| path.as_str());
        access::http::answer(
            &access,
            &access::http::Request {
                method: parts.method.as_str(),
                path_and_query,
                headers: &parts.headers,
                body: &body,
                peer: Some(peer),
                reach,
            },
            now_ms(),
        )
    })
    .await;
    match answer {
        Ok(answer) => respond(answer),
        Err(_) => respond(access::http::internal("internal_error")),
    }
}

/// An `Environment…Error` body.
pub(super) fn error(
    status: StatusCode,
    tag: &str,
    code: &str,
    reason: &str,
    detail: Option<String>,
) -> Response<Body> {
    let mut body = Map::new();
    body.insert("_tag".into(), tag.into());
    body.insert("code".into(), code.into());
    body.insert("reason".into(), reason.into());
    if let Some(detail) = detail {
        body.insert("detail".into(), detail.into());
    }
    body.insert("traceId".into(), trace_id().into());
    json(status, &Value::Object(body))
}

/// An input the endpoint's schemas refuse, as `HttpApi` answers it: 400 with no body.
pub(super) fn schema_error() -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::new())
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = StatusCode::BAD_REQUEST;
    response
}

/// The scope the history route requires.
const READ_SCOPE: &str = "orchestration:read";

/// `EnvironmentAuthInvalidError` for `refusal`, with the DPoP challenge when the request used
/// DPoP (`failEnvironmentAuthInvalidForRequest`).
pub(super) fn refused(
    headers: &header::HeaderMap,
    refusal: &crate::auth::Refusal,
) -> Response<Body> {
    let dpop = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.get(..5))
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("dpop "));
    let mut response = respond(access::http::auth_invalid(refusal));
    if dpop {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("DPoP"));
    }
    response
}

/// `EnvironmentScopeRequiredError`: a session without the scope a route requires.
pub(super) fn scope_required(scope: &str) -> Response<Body> {
    respond(access::http::Answer::scope_required(scope))
}

/// Why the session a request authenticates may not do what needs `scope`, as the answer that says
/// so. `None` when it may.
pub(super) async fn refusal(
    request: &Request<Incoming>,
    own: &Own,
    reach: Reach,
    scope: &str,
) -> Option<Response<Body>> {
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or(request.uri().path(), |path| path.as_str());
    let upgrade = Upgrade::read(request.headers(), path_and_query);
    let method = request.method().clone();
    let access = own.access.clone();
    let verdict = tokio::task::spawn_blocking(move || {
        let (verified, _) =
            awaited(|| access.authenticate_request(&upgrade, method.as_str(), now_ms()))?;
        reach.admit(verified).map_err(access::Error::Refused)
    })
    .await;
    match verdict {
        Ok(Ok(verified)) if verified.scopes.iter().any(|held| held == scope) => None,
        Ok(Ok(_)) => Some(scope_required(scope)),
        Ok(Err(access::Error::Refused(why))) => Some(refused(request.headers(), &why)),
        Ok(Err(access::Error::Store(_))) | Err(_) => {
            Some(respond(access::http::internal("internal_error")))
        }
    }
}

pub async fn history(
    request: Request<Incoming>,
    own: Arc<Own>,
    thread_id: String,
    reach: Reach,
) -> Response<Body> {
    if request.method() != Method::GET {
        return error(
            StatusCode::NOT_FOUND,
            "EnvironmentResourceNotFoundError",
            "not_found",
            "route_not_found",
            None,
        );
    }
    if let Some(refused) = refusal(&request, &own, reach, READ_SCOPE).await {
        return refused;
    }
    let protocol = PROTOCOL_HEADERS
        .iter()
        .find_map(|name| request.headers().get(*name))
        .and_then(|value| value.to_str().ok());
    if protocol != Some(ORCHESTRATION_PROTOCOL_VERSION.to_string().as_str()) {
        return schema_error();
    }
    let thread_id = js_trim(&thread_id).to_owned();
    let cursor = request.uri().query().and_then(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "cursor")
            .map(|(_, value)| js_trim(&value).to_owned())
    });
    let (Some(cursor), false) = (
        cursor.filter(|cursor| !cursor.is_empty()),
        thread_id.is_empty(),
    ) else {
        return schema_error();
    };
    let reads = own.reads.clone();
    let gzip = Encoding::Gzip.accepted(request.headers());
    let page = tokio::task::spawn_blocking(move || {
        awaited(|| reads.history(&thread_id, &cursor)).map(|page| large_json(&page, gzip))
    })
    .await;
    match page {
        Ok(Ok(page)) => page,
        Ok(Err(PageError::InvalidCursor)) => error(
            StatusCode::BAD_REQUEST,
            "EnvironmentRequestInvalidError",
            "invalid_request",
            "invalid_history_cursor",
            None,
        ),
        Ok(Err(PageError::Read(super::reads::ReadError::NotFound))) => error(
            StatusCode::NOT_FOUND,
            "EnvironmentResourceNotFoundError",
            "not_found",
            "thread_not_found",
            None,
        ),
        Ok(Err(PageError::Read(super::reads::ReadError::Unsupported(what)))) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "EnvironmentInternalError",
            "internal_error",
            "orchestration_thread_history_failed",
            Some(format!("tern-server does not read {what} yet.")),
        ),
        Ok(Err(PageError::Import(crate::own::legacy::ImportError::NotApplied(what)))) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "EnvironmentInternalError",
            "internal_error",
            "orchestration_thread_history_failed",
            Some(crate::own::legacy::ImportError::NotApplied(what).to_string()),
        ),
        Ok(Err(PageError::Read(_) | PageError::Import(_))) | Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "EnvironmentInternalError",
            "internal_error",
            "orchestration_thread_history_failed",
            None,
        ),
    }
}
