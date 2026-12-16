use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use http_body_util::BodyExt;
use hyper::body::{Frame, Incoming};
use hyper::header::{self, HeaderName, HeaderValue};
use hyper::{HeaderMap, Method, Request, Response, StatusCode, Uri};
use hyper_util::rt::TokioIo;
use percent_encoding::percent_decode_str;
use tern_server_wire::Body;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::{derive_accept_key, server};

use super::{
    ClientTransport, HubQuery, HubReady, HubRoute, Invalidation, client, empty, full, mjpeg,
};
use crate::{DeviceService, LOCAL_HOST_ID};

const HEADERS_TIMEOUT: Duration = Duration::from_secs(45);
const UPGRADE_TIMEOUT: Duration = Duration::from_secs(10);
const CACHE_CONTROL: &str = "no-store, no-transform";

/// A helper id is one path segment. Do not let an encoded segment turn into path syntax
/// when the selected host parses its URL.
pub fn safe_path(path: &str) -> bool {
    path.split('/').all(|segment| {
        let decoded = percent_decode_str(segment).decode_utf8();
        decoded.is_ok_and(|segment| {
            !matches!(segment.as_ref(), "." | "..")
                && !segment.contains(['/', '\\', '%'])
                && !segment.chars().any(char::is_control)
        })
    })
}

pub struct HubProxy {
    transport: ClientTransport,
}

impl Default for HubProxy {
    fn default() -> Self {
        Self {
            transport: client(),
        }
    }
}

impl HubProxy {
    /// Forwards an admitted and authenticated device hub request. Route admission and its
    /// scopes are shared with the bridge path, before either transport is selected.
    pub fn forward<'a>(
        &'a self,
        devices: &'a DeviceService,
        request: Request<Incoming>,
        path: &'a str,
        upgrade: bool,
        invalidated: Invalidation,
    ) -> BoxFuture<'a, Response<Body>> {
        Box::pin(self.forward_inner(devices, request, path, upgrade, invalidated))
    }

    async fn forward_inner(
        &self,
        devices: &DeviceService,
        request: Request<Incoming>,
        path: &str,
        upgrade: bool,
        mut invalidated: Invalidation,
    ) -> Response<Body> {
        // TRACE could reflect host credentials, and CONNECT cannot serve a device route.
        if !upgrade
            && !matches!(
                *request.method(),
                Method::GET
                    | Method::HEAD
                    | Method::POST
                    | Method::PUT
                    | Method::PATCH
                    | Method::DELETE
                    | Method::OPTIONS
            )
        {
            return text(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
        }
        let (host_id, query) = HubQuery::parse(request.uri().query().unwrap_or(""));
        let host_id = host_id.as_deref().unwrap_or(LOCAL_HOST_ID);
        let Ok((_, host)) = devices.host(host_id) else {
            return unavailable();
        };
        let route = async {
            let Some(ready) = host.hub_ready().await else {
                return Err(unavailable());
            };
            if matches!(
                path,
                "/vendor/serve-sim/api/screenshot" | "/vendor/serve-emu/api/screenshot"
            ) && let Some(device) = query.get("device").filter(|id| !id.is_empty())
            {
                let Ok(png) = devices.screenshot(host_id, device).await else {
                    return Err(text(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                    ));
                };
                let mut response = Response::new(full(png));
                response
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
                secure_response(response.headers_mut());
                return Err(response);
            }
            match ready {
                HubReady::Direct(endpoint) => endpoint.route(path, &query).ok_or_else(unavailable),
                HubReady::Routed => match host.route_hub(path, &query).await {
                    Ok(Some(route)) => Ok(route),
                    Ok(None) => Err(text(StatusCode::NOT_FOUND, "Not Found")),
                    Err(_) => Err(text(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                    )),
                },
            }
        };
        let route = tokio::select! {
            biased;
            () = &mut invalidated => return expired(),
            result = tokio::time::timeout(Duration::from_secs(120), route) => match result {
                Ok(Ok(route)) => route,
                Ok(Err(response)) => return response,
                Err(_) => return gateway(),
            },
        };
        if !valid_target(&route.uri) {
            return gateway();
        }
        if upgrade {
            self.websocket(request, route, invalidated).await
        } else {
            self.http(request, route, invalidated).await
        }
    }

    async fn http(
        &self,
        request: Request<Incoming>,
        route: HubRoute,
        mut invalidated: Invalidation,
    ) -> Response<Body> {
        let (parts, body) = request.into_parts();
        let read_only = matches!(parts.method, Method::GET | Method::HEAD);
        let had_origin = parts.headers.contains_key(header::ORIGIN);
        let mut headers = request_headers(parts.headers);
        if had_origin {
            let origin = format!(
                "{}://{}",
                route.uri.scheme_str().unwrap_or_default(),
                route.uri.authority().map_or("", |value| value.as_str())
            );
            if let Ok(origin) = HeaderValue::from_str(&origin) {
                headers.insert(header::ORIGIN, origin);
            }
        }
        if !read_only && !headers.contains_key(header::CONTENT_TYPE) {
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
        }
        headers.extend(host_headers(route.headers));
        let body = if read_only {
            empty()
        } else {
            body.map_frame(|frame| {
                if frame.is_trailers() {
                    Frame::data(Bytes::new())
                } else {
                    frame
                }
            })
            .boxed()
        };
        let mut request = Request::new(body);
        *request.uri_mut() = route.uri;
        *request.method_mut() = parts.method;
        *request.headers_mut() = headers;
        let response = tokio::select! {
            biased;
            () = &mut invalidated => return expired(),
            result = tokio::time::timeout(HEADERS_TIMEOUT, self.transport.request(request)) => {
                let Ok(Ok(response)) = result else { return gateway() };
                response
            }
        };
        if response.status() == StatusCode::SWITCHING_PROTOCOLS {
            return gateway();
        }
        let (mut parts, body) = response.into_parts();
        let has_no_encoding = parts
            .headers
            .get(header::CONTENT_ENCODING)
            .is_none_or(|value| value.as_bytes().eq_ignore_ascii_case(b"identity"));
        let frames = has_no_encoding
            && parts
                .headers
                .get(header::CONTENT_TYPE)
                .is_some_and(|value| value.as_bytes().starts_with(b"multipart/x-mixed-replace"));
        secure_response(&mut parts.headers);
        let body = if frames {
            mjpeg::RepeatStill::new(body).boxed()
        } else {
            body.boxed()
        };
        Response::from_parts(parts, until_invalidated(body, invalidated))
    }

    async fn websocket(
        &self,
        mut request: Request<Incoming>,
        route: HubRoute,
        mut invalidated: Invalidation,
    ) -> Response<Body> {
        // Each side gets a separate handshake. The host's upstream subprotocol can carry a
        // credential and is never copied into the downstream response.
        let Ok(accepted) = server::create_response_with_body(&request, empty) else {
            return text(StatusCode::BAD_REQUEST, "Bad Request");
        };
        let downstream = hyper::upgrade::on(&mut request);
        let key = generate_key();
        let expected = derive_accept_key(key.as_bytes());
        let mut upstream = Request::new(empty());
        *upstream.uri_mut() = route.uri;
        *upstream.headers_mut() = host_headers(route.headers);
        let headers = upstream.headers_mut();
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        headers.insert(
            header::SEC_WEBSOCKET_VERSION,
            HeaderValue::from_static("13"),
        );
        let Ok(key) = HeaderValue::from_str(&key) else {
            return gateway();
        };
        headers.insert(header::SEC_WEBSOCKET_KEY, key);
        if !route.protocols.is_empty() {
            let Ok(mut protocols) = HeaderValue::from_str(&route.protocols.join(", ")) else {
                return gateway();
            };
            protocols.set_sensitive(true);
            headers.insert(header::SEC_WEBSOCKET_PROTOCOL, protocols);
        }
        let mut response = tokio::select! {
            biased;
            () = &mut invalidated => return expired(),
            result = tokio::time::timeout(UPGRADE_TIMEOUT, self.transport.request(upstream)) => {
                let Ok(Ok(response)) = result else { return gateway() };
                response
            }
        };
        let headers = response.headers();
        if response.status() != StatusCode::SWITCHING_PROTOCOLS
            || !header_token(headers, header::UPGRADE, "websocket")
            || !header_token(headers, header::CONNECTION, "upgrade")
            || headers
                .get(header::SEC_WEBSOCKET_ACCEPT)
                .is_none_or(|value| value != expected.as_str())
            || headers.contains_key(header::SEC_WEBSOCKET_EXTENSIONS)
        {
            return gateway();
        }
        if let Some(protocol) = headers.get(header::SEC_WEBSOCKET_PROTOCOL)
            && !route
                .protocols
                .iter()
                .any(|offered| protocol == offered.as_str())
        {
            return gateway();
        }
        let upstream = hyper::upgrade::on(&mut response);
        tokio::spawn(async move {
            let pump = async {
                let Ok(Ok((downstream, upstream))) = tokio::time::timeout(UPGRADE_TIMEOUT, async {
                    tokio::try_join!(downstream, upstream)
                })
                .await
                else {
                    return;
                };
                let (mut downstream, mut upstream) =
                    (TokioIo::new(downstream), TokioIo::new(upstream));
                let _ = tokio::io::copy_bidirectional(&mut downstream, &mut upstream).await;
            };
            tokio::select! {
                () = invalidated => {}
                () = pump => {}
            }
        });
        accepted
    }
}

fn valid_target(uri: &Uri) -> bool {
    matches!(uri.scheme_str(), Some("http" | "https"))
        && uri
            .authority()
            .is_some_and(|value| !value.as_str().contains('@'))
}

fn header_token(headers: &HeaderMap, key: HeaderName, token: &str) -> bool {
    headers.get_all(key).iter().any(|value| {
        value.to_str().is_ok_and(|value| {
            value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
    })
}

fn hop_headers(headers: &mut HeaderMap) {
    let extra: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|name| name.trim().parse::<HeaderName>().ok())
        .collect();
    for name in extra {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "proxy-authorization",
        "proxy-authenticate",
        "transfer-encoding",
        "te",
        "trailer",
        "upgrade",
    ] {
        headers.remove(name);
    }
}

fn request_headers(mut headers: HeaderMap) -> HeaderMap {
    hop_headers(&mut headers);
    let remove: Vec<_> = headers
        .keys()
        .filter(|key| {
            key.as_str().starts_with("sec-websocket-")
                || key.as_str().starts_with("x-forwarded-")
                || key.as_str().starts_with("x-tern-device-hub-")
        })
        .cloned()
        .collect();
    for name in remove {
        headers.remove(name);
    }
    for name in [
        "host",
        "cookie",
        "authorization",
        "dpop",
        "forwarded",
        "referer",
        "accept-encoding",
        "content-length",
        "origin",
    ] {
        headers.remove(name);
    }
    headers
}

fn host_headers(mut headers: HeaderMap) -> HeaderMap {
    hop_headers(&mut headers);
    for name in [
        "host",
        "content-length",
        "sec-websocket-key",
        "sec-websocket-version",
        "sec-websocket-extensions",
        "sec-websocket-protocol",
    ] {
        headers.remove(name);
    }
    for (name, value) in &mut headers {
        if name == header::AUTHORIZATION || name == header::COOKIE {
            value.set_sensitive(true);
        }
    }
    headers
}

fn secure_response(headers: &mut HeaderMap) {
    hop_headers(headers);
    for name in [
        "content-length",
        "set-cookie",
        "set-cookie2",
        "clear-site-data",
        "refresh",
    ] {
        headers.remove(name);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CACHE_CONTROL),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
}

fn text(status: StatusCode, message: &'static str) -> Response<Body> {
    let mut response = Response::new(full(Bytes::from_static(message.as_bytes())));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

fn unavailable() -> Response<Body> {
    text(StatusCode::SERVICE_UNAVAILABLE, "Device hub is not running")
}

fn expired() -> Response<Body> {
    text(StatusCode::UNAUTHORIZED, "Unauthorized")
}

fn gateway() -> Response<Body> {
    text(StatusCode::BAD_GATEWAY, "Device hub did not answer")
}

struct Until {
    body: Body,
    ended: oneshot::Receiver<()>,
}

pub fn until_invalidated(body: Body, invalidated: Invalidation) -> Body {
    let (mut tell, ended) = oneshot::channel();
    tokio::spawn(async move {
        tokio::select! {
            () = invalidated => { let _ = tell.send(()); }
            () = tell.closed() => {}
        }
    });
    Until { body, ended }.boxed()
}

impl hyper::body::Body for Until {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if Pin::new(&mut self.ended).poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        let frame = Pin::new(&mut self.body).poll_frame(cx);
        // A hub can also send headers as HTTP trailers. Only its data reaches this origin.
        match frame {
            Poll::Ready(Some(Ok(frame))) if frame.is_trailers() => Poll::Ready(None),
            other => other,
        }
    }
}
