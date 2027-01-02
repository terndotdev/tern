//! Hub HTTP transport, proxy and device operations shared by the local and SSH hosts.

mod mjpeg;
mod operations;
mod proxy;

use std::pin::Pin;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{HeaderMap, Uri};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use tern_protocol::device::extract_png;
use tern_server_wire::Body;
use url::{Position, Url, form_urlencoded};

use crate::DeviceService;
use crate::host::{HostResult, operation};

pub use operations::{Discovery, HubCommands, HubOperations, ProcessLimits, ProcessOutput};
pub use proxy::{HubProxy, safe_path, until_invalidated};

pub type Invalidation = Pin<Box<dyn Future<Output = ()> + Send>>;

pub(crate) type ClientTransport = Client<HttpsConnector<HttpConnector>, Body>;

pub(crate) fn client() -> ClientTransport {
    let mut tcp = HttpConnector::new();
    tcp.enforce_http(false);
    tcp.set_connect_timeout(Some(Duration::from_secs(10)));
    #[expect(
        clippy::expect_used,
        reason = "aws-lc-rs's provider has cipher suites for both of rustls's default TLS versions"
    )]
    let transport = HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
        .expect("aws-lc-rs supports the default TLS versions")
        .https_or_http()
        .enable_http1()
        .wrap_connector(tcp);
    Client::builder(TokioExecutor::new())
        .pool_timer(TokioTimer::new())
        .pool_max_idle_per_host(4)
        .build(transport)
}

#[derive(Clone)]
pub struct HubEndpoint {
    origin: Url,
    authorization: Option<HeaderValue>,
}

impl HubEndpoint {
    /// A host supplies an origin and its own credentials. The request sent by the browser
    /// never selects an origin or supplies an upstream credential.
    pub fn new(origin: Url, bearer: Option<&str>) -> Option<Self> {
        if !matches!(origin.scheme(), "http" | "https")
            || origin.host().is_none()
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return None;
        }
        let authorization = match bearer {
            Some(token) => {
                let mut value = HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
                value.set_sensitive(true);
                Some(value)
            }
            None => None,
        };
        Some(Self {
            origin,
            authorization,
        })
    }

    fn route(&self, path: &str, query: &HubQuery) -> Option<HubRoute> {
        let search = query.search();
        let uri = format!("{}{path}{search}", &self.origin[..Position::BeforePath])
            .parse()
            .ok()?;
        let mut headers = HeaderMap::new();
        if let Some(value) = &self.authorization {
            headers.insert(header::AUTHORIZATION, value.clone());
        }
        Some(HubRoute {
            uri,
            headers,
            protocols: Vec::new(),
        })
    }
}

/// Direct hubs use their origin for all paths. Routed hosts resolve each URL using their
/// authenticated session, and may refuse a path even when the public proxy allows it.
pub enum HubReady {
    Direct(HubEndpoint),
    Routed,
}

pub struct HubRoute {
    pub uri: Uri,
    pub headers: HeaderMap,
    /// Upstream only. Some hosts use a subprotocol that carries a credential.
    pub protocols: Vec<String>,
}

#[derive(Default)]
pub struct HubQuery(Vec<(String, String)>);

impl HubQuery {
    fn parse(raw: &str) -> (Option<String>, Self) {
        let mut host = None;
        let mut fields = Vec::new();
        for (key, value) in form_urlencoded::parse(raw.as_bytes()) {
            match key.as_ref() {
                "hostId" => {
                    host.get_or_insert_with(|| value.into_owned());
                }
                "wsTicket" | "dpop" => {}
                _ => fields.push((key.into_owned(), value.into_owned())),
            }
        }
        (host, Self(fields))
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }

    pub(crate) fn for_device(device: &str) -> Self {
        Self(vec![("device".into(), device.into())])
    }

    fn search(&self) -> String {
        if self.0.is_empty() {
            return String::new();
        }
        let mut query = form_urlencoded::Serializer::for_suffix("?".to_owned(), 1);
        query.extend_pairs(self.pairs());
        query.finish()
    }
}

impl DeviceService {
    async fn screenshot(&self, host_id: &str, device_id: &str) -> HostResult<Bytes> {
        let _lifecycle = self.lifecycle.lock().await;
        let (host, device) = self.resolve_device(host_id, device_id).await?;
        capture(host.as_ref(), &device).await
    }

    /// Screenshots requested by an agent are limited to the thread's live claims.
    pub async fn agent_screenshot(
        &self,
        thread_id: &str,
        host_id: &str,
        device_id: &str,
    ) -> HostResult<serde_json::Value> {
        let _lifecycle = self.lifecycle.lock().await;
        self.sync_config().await?;
        self.check_agent_access()?;
        let state = self.state.snapshot();
        if !state.sessions.iter().any(|claim| {
            claim.thread_id == thread_id && claim.host_id == host_id && claim.device_id == device_id
        }) {
            return Err(operation(
                "screenshot",
                "request_failed",
                serde_json::json!("This thread has no open claim on the device."),
            ));
        }
        let listed = state
            .devices
            .into_iter()
            .find(|device| device.host_id == host_id && device.device.id == device_id)
            .ok_or_else(|| {
                operation(
                    "screenshot",
                    "request_failed",
                    serde_json::json!("The claimed device is no longer listed."),
                )
            })?;
        let (_, host) = self.host(host_id)?;
        let png = capture(host.as_ref(), &listed.device).await?;
        Ok(serde_json::json!({
            "device": listed, "png": tern_server_wire::encoding::base64url_encode(&png),
        }))
    }
}

async fn capture(host: &dyn crate::DeviceHost, device: &crate::Device) -> HostResult<Bytes> {
    let captured = host.screenshot(device).await?;
    let Some(png) = extract_png(&captured) else {
        return Err(operation(
            "screenshot",
            "hub_rejected",
            serde_json::json!(format!(
                "The hub returned {} bytes without a complete PNG.",
                captured.len()
            )),
        ));
    };
    Ok(captured.slice_ref(png))
}

pub(crate) fn empty() -> Body {
    Empty::new().map_err(|never| match never {}).boxed()
}

pub(crate) fn full(bytes: Bytes) -> Body {
    Full::new(bytes).map_err(|never| match never {}).boxed()
}

pub(crate) async fn body_bytes(body: Incoming, limit: usize) -> Result<Bytes, ()> {
    http_body_util::Limited::new(body, limit)
        .collect()
        .await
        .map(|body| body.to_bytes())
        .map_err(|_| ())
}
