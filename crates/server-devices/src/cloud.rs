mod credential;
pub(crate) mod eas;
pub(crate) mod simlock;

use std::{io, path::Path, time::Duration};

use bytes::Bytes;
use hyper::{HeaderMap, Method, Request, StatusCode, Uri, header};
use serde_json::{Value, json};
use url::Url;

use crate::DevicePlatform;
use crate::host::{Detail, HostKind, HostSummary, PlatformAvailability, operation};
use crate::hub::{ClientTransport, body_bytes, client, empty, full};

#[derive(Clone)]
pub(crate) struct Http(ClientTransport);

impl Default for Http {
    fn default() -> Self {
        Self(client())
    }
}

impl Http {
    pub(crate) async fn request(
        &self,
        method: Method,
        uri: Uri,
        headers: HeaderMap,
        body: Option<&Value>,
        limit: usize,
    ) -> Result<(StatusCode, Bytes), ()> {
        let request = match body {
            Some(body) => full(Bytes::from(body.to_string())),
            None => empty(),
        };
        let mut request = Request::new(request);
        *request.method_mut() = method;
        *request.uri_mut() = uri;
        *request.headers_mut() = headers;
        if body.is_some() {
            request.headers_mut().insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("application/json"),
            );
        }
        tokio::time::timeout(Duration::from_secs(20), async {
            let response = self.0.request(request).await.map_err(|_| ())?;
            let status = response.status();
            Ok((status, body_bytes(response.into_body(), limit).await?))
        })
        .await
        .map_err(|_| ())?
    }

    async fn json(
        &self,
        method: Method,
        uri: Uri,
        headers: HeaderMap,
        body: Option<&Value>,
    ) -> Result<Value, ()> {
        let (status, bytes) = self
            .request(method, uri, headers, body, 4 * 1024 * 1024)
            .await?;
        if !status.is_success() {
            return Err(());
        }
        serde_json::from_slice(&bytes).map_err(|_| ())
    }
}

pub(crate) fn bearer(token: &str) -> Option<HeaderMap> {
    let mut value = header::HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
    value.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, value);
    Some(headers)
}

pub(crate) fn origin(raw: &str, https: bool) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && (!https || url.scheme() == "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn valid_host_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    id.len() <= 128
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        && id != "local"
}

pub(crate) fn platform_name(platform: DevicePlatform) -> &'static str {
    match platform {
        DevicePlatform::Ios => "ios",
        DevicePlatform::Android => "android",
    }
}

fn summary(kind: HostKind, id: &str, label: &str, agent_installed: bool) -> HostSummary {
    HostSummary {
        id: id.into(),
        kind,
        label: label.into(),
        platforms: [DevicePlatform::Ios, DevicePlatform::Android]
            .into_iter()
            .map(|platform| PlatformAvailability {
                platform,
                available: true,
                reason: None,
            })
            .collect(),
        hub_installed: true,
        agent_device_installed: agent_installed,
        tools: None,
        tool_inspection_error: None,
    }
}

fn host_detail() -> Detail {
    Detail {
        settings: json!({}),
        foreground_app: Value::Null,
    }
}

fn host_action() -> Value {
    operation(
        "action",
        "request_failed",
        json!("Device settings are unavailable on this host."),
    )
}

/// Ledger entries and connection files are replaced atomically with mode 0600.
pub(crate) fn private_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

fn opaque_id() -> io::Result<String> {
    use aws_lc_rs::rand::{SecureRandom, SystemRandom};
    use std::fmt::Write;
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("random bytes unavailable"))?;
    let mut id = String::with_capacity(32);
    for byte in bytes {
        let _ = write!(id, "{byte:02x}");
    }
    Ok(id)
}

fn segment(value: &str) -> String {
    // Keep IDs inside one path segment, including literal percent signs.
    const ENCODE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'~');
    percent_encoding::utf8_percent_encode(value, ENCODE).to_string()
}

async fn cancelled(signal: &tokio::sync::watch::Receiver<bool>) {
    let mut signal = signal.clone();
    if signal.wait_for(|stopping| *stopping).await.is_err() {
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod fake;
