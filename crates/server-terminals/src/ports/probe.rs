//! Web probing of discovered and configured preview URLs.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use http_body_util::Empty;
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use url::Url;

use crate::util::LockExt;

use super::{DiscoveredLocalServer, PortDiscovery};

const MAX_PREVIEW_URL_LEN: usize = 2048;

const MAX_CONFIGURED_URLS: usize = 32;

const WEB_PROBE_CACHE_TTL: Duration = Duration::from_secs(15);

const WEB_PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// How long one address of `localhost` has to answer alone.
const CONNECT_STAGGER: Duration = Duration::from_millis(250);

#[derive(Clone, Debug)]
pub(super) struct WebProbeCacheEntry {
    pub(super) pid: Option<u32>,
    pub(super) is_web: bool,
    pub(super) expires_at: Instant,
}

pub(super) struct WebProbeSnapshot {
    pub(super) discovered: Vec<DiscoveredLocalServer>,
    pub(super) configured: HashMap<String, DiscoveredLocalServer>,
}

struct WebProbeGroup {
    pub(super) server: DiscoveredLocalServer,
    pub(super) url: String,
    pub(super) configured_key: String,
}

fn make_web_probe_groups(
    servers: &[DiscoveredLocalServer],
    configured_urls: &[String],
) -> Vec<WebProbeGroup> {
    let by_key: HashMap<String, &DiscoveredLocalServer> = servers
        .iter()
        .map(|s| (local_server_key(&s.host, s.port), s))
        .collect();
    let mut groups = Vec::new();
    let mut seen_resources = HashSet::new();
    for raw in configured_urls {
        let Ok(url) = Url::parse(raw) else {
            continue;
        };
        let port = url_port(&url);
        let host = url.host_str().unwrap_or("localhost");
        let server_key = local_server_key(host, port);
        let resource_key = web_probe_cache_key(&url);
        if !seen_resources.insert(resource_key.clone()) {
            continue;
        }
        let server = by_key
            .get(&server_key)
            .copied()
            .cloned()
            .unwrap_or_else(|| DiscoveredLocalServer {
                host: host.to_owned(),
                port,
                url: raw.clone(),
                process_name: None,
                pid: None,
                terminal: None,
                agent: None,
            });
        groups.push(WebProbeGroup {
            server,
            url: raw.clone(),
            configured_key: resource_key,
        });
    }
    groups
}

pub(super) fn tls_config() -> &'static Arc<rustls::ClientConfig> {
    static TLS: LazyLock<Arc<rustls::ClientConfig>> = LazyLock::new(|| {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[expect(
            clippy::expect_used,
            reason = "aws-lc-rs defaults include TLS 1.3 AES suites and X25519, and ECDHE groups for its TLS 1.2 suites"
        )]
        let builder = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("aws-lc-rs supports the default TLS versions");
        Arc::new(builder.with_root_certificates(roots).with_no_client_auth())
    });
    &TLS
}

pub(super) async fn probe_web_url_with_tls(raw: &str, tls: &Arc<rustls::ClientConfig>) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let port = url_port(&url);
    // `localhost` can be served on either loopback family, as fetch resolves it upstream.
    let addrs = match host {
        "localhost" | "0.0.0.0" => vec![
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
        ],
        other => match format!("{other}:{port}").parse::<SocketAddr>() {
            Ok(addr) => vec![addr],
            Err(_) => return false,
        },
    };
    let path_and_query = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    };
    let host_header = if url.port().is_some() {
        format!("{host}:{port}")
    } else {
        host.to_owned()
    };
    let secure = url.scheme() == "https";
    let hostname = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let tls = tls.clone();
    let future = async move {
        let stream = connect_first(&addrs).await?;
        if secure {
            let name = rustls_pki_types::ServerName::try_from(hostname).ok()?;
            let stream = tokio_rustls::TlsConnector::from(tls)
                .connect(name, stream)
                .await
                .ok()?;
            probe_http(stream, &path_and_query, &host_header).await
        } else {
            probe_http(stream, &path_and_query, &host_header).await
        }
    };
    tokio::time::timeout(WEB_PROBE_TIMEOUT, future)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Connects to the first of `addrs` that answers. The next one is tried once one fails, and after
/// [`CONNECT_STAGGER`] beside one that has not answered: Windows takes two seconds to say that
/// nothing listens on a port of this computer.
async fn connect_first(addrs: &[SocketAddr]) -> Option<TcpStream> {
    let mut untried = addrs.iter().copied();
    let mut attempts = JoinSet::new();
    loop {
        if let Some(addr) = untried.next() {
            attempts.spawn(TcpStream::connect(addr));
        }
        let answered = if untried.len() == 0 {
            attempts.join_next().await?
        } else {
            match tokio::time::timeout(CONNECT_STAGGER, attempts.join_next()).await {
                Ok(answered) => answered?,
                Err(_) => continue,
            }
        };
        if let Ok(Ok(stream)) = answered {
            return Some(stream);
        }
    }
}

async fn probe_http<S>(stream: S, path: &str, host: &str) -> Option<bool>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = http1::handshake(TokioIo::new(stream)).await.ok()?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = hyper::Request::builder()
        .method("GET")
        .uri(path)
        .header("host", host)
        .header("connection", "close")
        .body(Empty::<Bytes>::new())
        .ok()?;
    let res = sender.send_request(req).await.ok()?;
    let status = res.status().as_u16();
    if matches!(status, 301 | 302 | 303 | 307 | 308)
        && res
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| !v.trim().is_empty())
    {
        return Some(true);
    }
    if !(200..300).contains(&status) || status == 204 || status == 205 {
        return Some(false);
    }
    let ct = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase());
    Some(matches!(
        ct.as_deref(),
        Some("text/html" | "application/xhtml+xml")
    ))
}

fn is_loopback_host(host: &str) -> bool {
    matches!(
        host,
        "localhost" | "127.0.0.1" | "0.0.0.0" | "::1" | "[::1]"
    )
}

fn local_server_key(host: &str, port: u16) -> String {
    let prefix = if is_loopback_host(host) {
        "loopback".to_owned()
    } else {
        host.to_ascii_lowercase()
    };
    format!("{prefix}:{port}")
}

fn url_port(url: &Url) -> u16 {
    url.port_or_known_default().unwrap_or(80)
}

fn web_probe_cache_key(url: &Url) -> String {
    let mut copy = url.clone();
    copy.set_fragment(None);
    copy.into()
}

pub fn normalize_configured_urls(urls: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in urls.iter().take(MAX_CONFIGURED_URLS) {
        if raw.len() > MAX_PREVIEW_URL_LEN {
            continue;
        }
        let Ok(mut url) = Url::parse(raw) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        let Some(host) = url.host_str() else {
            continue;
        };
        if !is_loopback_host(host) {
            continue;
        }
        if host == "0.0.0.0" {
            let _ = url.set_host(Some("localhost"));
        }
        let href: String = url.into();
        if href.len() <= MAX_PREVIEW_URL_LEN && seen.insert(href.clone()) {
            out.push(href);
        }
    }
    out
}

pub(super) fn project_web_probe_snapshot(
    snapshot: &WebProbeSnapshot,
    configured_urls: &[String],
) -> Vec<DiscoveredLocalServer> {
    let mut visible_by_server: HashMap<String, DiscoveredLocalServer> = HashMap::new();
    let mut first_configured_by_server: HashMap<String, String> = HashMap::new();
    for raw in normalize_configured_urls(configured_urls) {
        let Ok(url) = Url::parse(&raw) else {
            continue;
        };
        let port = url_port(&url);
        let server_key = local_server_key(url.host_str().unwrap_or("localhost"), port);
        first_configured_by_server
            .entry(server_key.clone())
            .or_insert_with(|| raw.clone());
        if visible_by_server.contains_key(&server_key) {
            continue;
        }
        if let Some(configured) = snapshot.configured.get(&web_probe_cache_key(&url)) {
            let mut srv = configured.clone();
            srv.url = raw;
            visible_by_server.insert(server_key, srv);
        }
    }
    for server in &snapshot.discovered {
        let key = local_server_key(&server.host, server.port);
        if visible_by_server.contains_key(&key) {
            continue;
        }
        let mut srv = server.clone();
        if let Some(configured_url) = first_configured_by_server.get(&key) {
            srv.url = configured_url.clone();
        }
        visible_by_server.insert(key, srv);
    }
    let mut out: Vec<DiscoveredLocalServer> = visible_by_server.into_values().collect();
    out.sort_by_key(|s| s.port);
    out
}

impl PortDiscovery {
    pub(super) async fn probe_web_servers(
        &self,
        servers: &[DiscoveredLocalServer],
        configured_urls: &[String],
    ) -> WebProbeSnapshot {
        self.probe_web_servers_with_tls(servers, configured_urls, tls_config())
            .await
    }

    pub(super) async fn probe_web_servers_with_tls(
        &self,
        servers: &[DiscoveredLocalServer],
        configured_urls: &[String],
        tls: &Arc<rustls::ClientConfig>,
    ) -> WebProbeSnapshot {
        let now = Instant::now();
        let cached = self.web_probe_cache.lock_unpoisoned().clone();
        let groups = make_web_probe_groups(servers, configured_urls);
        let mut results = Vec::with_capacity(groups.len());
        let mut to_probe = Vec::new();
        for group in groups {
            if let Some(entry) = cached.get(&group.configured_key)
                && entry.pid == group.server.pid
                && entry.expires_at > now
            {
                results.push((group, entry.clone(), false));
            } else {
                to_probe.push(group);
            }
        }
        for group in to_probe {
            let pid = group.server.pid;
            let is_web = probe_web_url_with_tls(&group.url, tls).await;
            results.push((
                group,
                WebProbeCacheEntry {
                    pid,
                    is_web,
                    expires_at: Instant::now() + WEB_PROBE_CACHE_TTL,
                },
                true,
            ));
        }
        let completed = Instant::now();
        let mut next_cache: HashMap<String, WebProbeCacheEntry> = cached
            .into_iter()
            .filter(|(_, entry)| entry.expires_at > completed)
            .collect();
        let mut configured = HashMap::new();
        for (group, mut entry, fresh) in results {
            if fresh {
                entry.expires_at = completed + WEB_PROBE_CACHE_TTL;
            }
            let is_web = entry.is_web;
            next_cache.insert(group.configured_key.clone(), entry);
            if is_web {
                let mut srv = group.server;
                srv.url = group.url;
                configured.insert(group.configured_key, srv);
            }
        }
        *self.web_probe_cache.lock_unpoisoned() = next_cache;
        WebProbeSnapshot {
            discovered: servers.iter().filter(|s| s.is_owned()).cloned().collect(),
            configured,
        }
    }
}
