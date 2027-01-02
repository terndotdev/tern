use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::header::{self, HeaderValue};
use hyper::http::request;
use hyper::{Method, Request, Uri};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder, MaybeHttpsStream};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::connect::proxy::Tunnel;
use hyper_util::client::proxy::matcher::Matcher;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use serde_json::Value;
use tokio::net::TcpStream;
use tower_service::Service;

use super::{Error, Response};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

type BoxError = Box<dyn std::error::Error + Send + Sync>;
type Transport = HttpsConnector<HttpConnector>;
type Stream = MaybeHttpsStream<TokioIo<TcpStream>>;

#[derive(Clone)]
struct ProxyConnector {
    matcher: Arc<Matcher>,
    transport: Transport,
}

impl Service<Uri> for ProxyConnector {
    type Response = Stream;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Stream, BoxError>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, destination: Uri) -> Self::Future {
        // This connector is only used by the client selected for a proxied URI.
        let mut transport = self.transport.clone();
        let intercepted = self.matcher.intercept(&destination);
        Box::pin(async move {
            let proxy = intercepted.ok_or("missing GitHub proxy route")?;
            if !matches!(proxy.uri().scheme_str(), Some("http" | "https")) {
                return Err("unsupported GitHub proxy scheme".into());
            }
            std::future::poll_fn(|cx| transport.poll_ready(cx)).await?;
            let mut tunnel = Tunnel::new(proxy.uri().clone(), transport);
            if let Some(auth) = proxy.basic_auth() {
                tunnel = tunnel.with_auth(auth.clone());
            }
            Ok(tunnel.call(destination).await?)
        })
    }
}

/// Native roots, plus an optional CA bundle for a local proxy or enterprise forge.
pub fn load_roots(extra: Option<&Path>) -> Result<rustls::RootCertStore, Error> {
    let mut roots = rustls::RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    roots.add_parsable_certificates(native.certs);
    if let Some(path) = extra {
        let file = std::fs::File::open(path).map_err(|_| Error::TlsRoots)?;
        let mut reader = std::io::BufReader::new(file);
        let mut loaded = 0;
        for cert in rustls_pemfile::certs(&mut reader) {
            roots
                .add(cert.map_err(|_| Error::TlsRoots)?)
                .map_err(|_| Error::TlsRoots)?;
            loaded += 1;
        }
        if loaded == 0 {
            return Err(Error::TlsRoots);
        }
    }
    if roots.is_empty() {
        return Err(Error::NoTlsRoots);
    }
    Ok(roots)
}

pub struct Http {
    matcher: Arc<Matcher>,
    direct: Client<Transport, Full<Bytes>>,
    proxied: Client<HttpsConnector<ProxyConnector>, Full<Bytes>>,
}

impl Http {
    pub fn new(roots: rustls::RootCertStore, matcher: Matcher) -> Self {
        #[expect(
            clippy::expect_used,
            reason = "aws-lc-rs’s default provider includes TLS 1.3 suites and key exchange groups compatible with rustls safe defaults"
        )]
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("aws-lc-rs supports the default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();

        let direct = HttpsConnectorBuilder::new()
            .with_tls_config(config.clone())
            .https_only()
            .enable_http1()
            .build();
        let proxy_transport = HttpsConnectorBuilder::new()
            .with_tls_config(config.clone())
            .https_or_http()
            .enable_http1()
            .build();
        let matcher = Arc::new(matcher);
        let proxied = HttpsConnectorBuilder::new()
            .with_tls_config(config)
            .https_only()
            .enable_http1()
            .wrap_connector(ProxyConnector {
                matcher: matcher.clone(),
                transport: proxy_transport,
            });
        let mut clients = Client::builder(TokioExecutor::new());
        clients
            .pool_timer(TokioTimer::new())
            .pool_max_idle_per_host(4);
        Self {
            matcher,
            direct: clients.build(direct),
            proxied: clients.build(proxied),
        }
    }

    pub(super) async fn send(
        &self,
        uri: Uri,
        method: Method,
        authorization: HeaderValue,
        body: Option<Value>,
        max_bytes: usize,
    ) -> Result<Response, Error> {
        let mut request = Self::api(uri, method, authorization);
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.map(|value| value.to_string()).unwrap_or_default();
        let request = request
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| Error::InvalidRequest)?;

        self.execute(request, max_bytes).await
    }

    /// A GET that GitHub answers with `304 Not Modified` while `known` is still the entity tag of
    /// what it has there.
    pub(super) async fn get_if_changed(
        &self,
        uri: Uri,
        authorization: HeaderValue,
        known: Option<HeaderValue>,
    ) -> Result<Response, Error> {
        let mut request = Self::api(uri, Method::GET, authorization);
        if let Some(known) = known {
            request = request.header(header::IF_NONE_MATCH, known);
        }
        let request = request
            .body(Full::default())
            .map_err(|_| Error::InvalidRequest)?;
        self.execute(request, MAX_RESPONSE_BYTES).await
    }

    fn api(uri: Uri, method: Method, authorization: HeaderValue) -> request::Builder {
        Request::builder()
            .uri(uri)
            .method(method)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header(header::USER_AGENT, "tern-server")
            .header("x-github-api-version", "2022-11-28")
            .header(header::AUTHORIZATION, authorization)
    }

    /// GitHub's device-flow endpoints use forms and no Authorization header.
    pub(super) async fn oauth(&self, path: &str, fields: &[(&str, &str)]) -> Result<Value, Error> {
        let uri = Uri::builder()
            .scheme("https")
            .authority("github.com")
            .path_and_query(path)
            .build()
            .map_err(|_| Error::InvalidRequest)?;
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields.iter().copied())
            .finish();
        let request = Request::post(uri)
            .header(header::ACCEPT, "application/json")
            .header(header::USER_AGENT, "tern-server")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| Error::InvalidRequest)?;
        let response = self.execute(request, 16 * 1024).await?;
        if response.status.is_success() {
            Ok(response.body)
        } else {
            Err(Error::Response(response.status))
        }
    }

    async fn execute(
        &self,
        request: Request<Full<Bytes>>,
        max_bytes: usize,
    ) -> Result<Response, Error> {
        let use_proxy = self.matcher.intercept(request.uri()).is_some();
        tokio::time::timeout(REQUEST_TIMEOUT, async move {
            let response = if use_proxy {
                self.proxied.request(request).await
            } else {
                self.direct.request(request).await
            }
            .map_err(|_| Error::Transport)?;
            let (parts, body) = response.into_parts();
            let bytes = Limited::new(body, max_bytes)
                .collect()
                .await
                .map_err(|error| {
                    if error.is::<http_body_util::LengthLimitError>() {
                        Error::ResponseTooLarge
                    } else {
                        Error::Transport
                    }
                })?
                .to_bytes();
            let body = if bytes.is_empty() {
                Value::Null
            } else {
                match serde_json::from_slice(&bytes) {
                    Ok(value) => value,
                    Err(_) if !parts.status.is_success() => Value::Null,
                    Err(_) => return Err(Error::InvalidJson),
                }
            };
            Ok(Response {
                status: parts.status,
                headers: parts.headers,
                body,
            })
        })
        .await
        .map_err(|_| Error::Timeout)?
    }
}
