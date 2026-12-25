//! What a session records about its client (`deriveAuthClientMetadata` in
//! `apps/server/src/auth/utils.ts`): what the client says about itself, else what its
//! `User-Agent` suggests, and its address.

use std::net::IpAddr;
use std::sync::LazyLock;

use hyper::HeaderMap;
use regex::Regex;

use tern_server_files::wire::js_trim;

/// `AuthClientMetadata`, as a session row stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub label: Option<String>,
    pub ip_address: Option<String>,
    pub user_agent: Option<String>,
    /// `desktop`, `mobile`, `tablet`, `bot` or `unknown`.
    pub device_type: String,
    pub os: Option<String>,
    pub browser: Option<String>,
}

impl Default for Client {
    /// `createDefaultClientMetadata`.
    fn default() -> Self {
        Self {
            label: None,
            ip_address: None,
            user_agent: None,
            device_type: "unknown".into(),
            os: None,
            browser: None,
        }
    }
}

/// What a client presents with a token exchange.
#[derive(Debug, Default, Clone)]
pub struct Presented {
    pub label: Option<String>,
    pub device_type: Option<String>,
    pub os: Option<String>,
}

#[expect(
    clippy::expect_used,
    reason = "the fixed bot pattern alternates six short literal words"
)]
static BOT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("bot|crawler|spider|slurp|curl|wget").expect("valid bot user-agent regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed tablet pattern alternates two short literal words"
)]
static TABLET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("ipad|tablet").expect("valid tablet user-agent regex"));
#[expect(
    clippy::expect_used,
    reason = "the fixed mobile pattern alternates literal words and a branch with + applied to a single wildcard"
)]
static MOBILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("iphone|android.+mobile|mobile").expect("valid mobile user-agent regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed Edge pattern uses a balanced optional group of literal suffixes followed by a literal slash"
)]
static EDGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"edg(?:e|a|ios)?/").expect("valid Edge user-agent regex"));

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(js_trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn normalize_ip(value: &str) -> Option<String> {
    let value = js_trim(value);
    if value.is_empty() {
        return None;
    }
    Some(value.strip_prefix("::ffff:").unwrap_or(value).to_owned())
}

fn is_loopback(address: &str) -> bool {
    match address.parse::<IpAddr>() {
        Ok(IpAddr::V4(_)) => address.starts_with("127."),
        Ok(IpAddr::V6(ip)) => ip.is_loopback(),
        Err(_) => false,
    }
}

/// The address a request came from, as [`Client::ip_address`] records it.
pub fn address(headers: &HeaderMap, peer: IpAddr) -> IpAddr {
    client_ip(Some(peer), forwarded_for(headers))
        .and_then(|address| address.parse().ok())
        .unwrap_or(peer)
}

/// The last `X-Forwarded-For`: a proxy may add its own after the one a visitor sent, which
/// Node reads as one list.
fn forwarded_for(headers: &HeaderMap) -> Option<&str> {
    let last = headers.get_all("x-forwarded-for").iter().next_back()?;
    last.to_str().ok()
}

/// `resolveClientIpAddress`: the peer, or behind a loopback proxy the address it appended.
fn client_ip(peer: Option<IpAddr>, forwarded_for: Option<&str>) -> Option<String> {
    let peer = normalize_ip(&peer?.to_string())?;
    if !is_loopback(&peer) {
        return Some(peer);
    }
    let forwarded = forwarded_for
        .and_then(|value| value.split(',').next_back())
        .and_then(normalize_ip)
        .filter(|address| address.parse::<IpAddr>().is_ok());
    Some(forwarded.unwrap_or(peer))
}

fn device_type(user_agent: Option<&str>) -> &'static str {
    let Some(agent) = user_agent else {
        return "unknown";
    };
    let agent = agent.to_lowercase();
    if BOT.is_match(&agent) {
        "bot"
    } else if TABLET.is_match(&agent) {
        "tablet"
    } else if MOBILE.is_match(&agent) {
        "mobile"
    } else {
        "desktop"
    }
}

fn browser(user_agent: Option<&str>) -> Option<&'static str> {
    let agent = user_agent?.to_lowercase();
    if EDGE.is_match(&agent) {
        Some("Edge")
    } else if agent.contains("opr/") || agent.contains("opios/") {
        Some("Opera")
    } else if agent.contains("firefox/") || agent.contains("fxios/") {
        Some("Firefox")
    } else if agent.contains("electron/") {
        Some("Electron")
    } else if agent.contains("chrome/") || agent.contains("crios/") {
        Some("Chrome")
    } else if agent.contains("safari/") && !agent.contains("chrome/") {
        Some("Safari")
    } else {
        None
    }
}

fn os(user_agent: Option<&str>) -> Option<&'static str> {
    let agent = user_agent?.to_lowercase();
    if ["iphone", "ipad", "ipod"]
        .iter()
        .any(|name| agent.contains(name))
    {
        Some("iOS")
    } else if agent.contains("android") {
        Some("Android")
    } else if agent.contains("mac os x") || agent.contains("macintosh") {
        Some("macOS")
    } else if agent.contains("windows nt") {
        Some("Windows")
    } else if agent.contains("linux") {
        Some("Linux")
    } else {
        None
    }
}

impl Client {
    /// `deriveAuthClientMetadata` for a request from `peer`.
    pub fn derive(headers: &HeaderMap, peer: Option<IpAddr>, presented: &Presented) -> Self {
        let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
        let user_agent = non_empty(header("user-agent"));
        let agent = user_agent.as_deref();
        Self {
            label: presented.label.clone(),
            ip_address: client_ip(peer, forwarded_for(headers)),
            device_type: presented
                .device_type
                .clone()
                .unwrap_or_else(|| device_type(agent).into()),
            os: presented
                .os
                .clone()
                .or_else(|| os(agent).map(str::to_owned)),
            browser: browser(agent).map(str::to_owned),
            user_agent,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(text: &str) -> Client {
        let mut headers = HeaderMap::new();
        headers.insert("user-agent", text.parse().unwrap());
        Client::derive(&headers, None, &Presented::default())
    }

    #[test]
    fn reads_the_user_agent_as_upstream_does() {
        let chrome = agent(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like \
             Gecko) Chrome/131.0.0.0 Safari/537.36",
        );
        assert_eq!(
            (
                chrome.device_type.as_str(),
                chrome.os.as_deref(),
                chrome.browser.as_deref()
            ),
            ("desktop", Some("macOS"), Some("Chrome"))
        );
        let phone = agent("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0) Mobile/15E148 Safari/604.1");
        assert_eq!(
            (
                phone.device_type.as_str(),
                phone.os.as_deref(),
                phone.browser.as_deref()
            ),
            ("mobile", Some("iOS"), Some("Safari"))
        );
        assert_eq!(agent("curl/8.7.1").device_type, "bot");
        assert_eq!(
            agent("Mozilla/5.0 (iPad) Edg/120.0").browser.as_deref(),
            Some("Edge")
        );
        assert_eq!(
            Client::derive(&HeaderMap::new(), None, &Presented::default()).device_type,
            "unknown"
        );
    }

    #[test]
    fn classifies_device_types_in_priority_order() {
        for (user_agent, expected) in [
            ("Crawler/1 iPad Mobile/1", "bot"),
            ("Tablet/1 Android Mobile/1", "tablet"),
            ("iPhone/1", "mobile"),
            ("Android Mobile/1", "mobile"),
            ("Android/1", "desktop"),
        ] {
            assert_eq!(agent(user_agent).device_type, expected, "{user_agent}");
        }
    }

    #[test]
    fn recognizes_edge_variants_before_chrome() {
        for user_agent in [
            "Chrome/1 Edg/1",
            "Chrome/1 Edge/1",
            "Chrome/1 EdgA/1",
            "Chrome/1 EdgiOS/1",
        ] {
            assert_eq!(
                agent(user_agent).browser.as_deref(),
                Some("Edge"),
                "{user_agent}"
            );
        }
        assert_eq!(agent("Chrome/1 Edge").browser.as_deref(), Some("Chrome"));
    }

    #[test]
    fn trusts_the_forwarded_address_only_behind_a_loopback_peer() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "10.0.0.1, 100.64.0.7".parse().unwrap());
        let local = Client::derive(&headers, "127.0.0.1".parse().ok(), &Presented::default());
        assert_eq!(local.ip_address.as_deref(), Some("100.64.0.7"));
        let remote = Client::derive(&headers, "192.168.1.9".parse().ok(), &Presented::default());
        assert_eq!(remote.ip_address.as_deref(), Some("192.168.1.9"));
        let mapped = Client::derive(
            &HeaderMap::new(),
            "::ffff:127.0.0.1".parse().ok(),
            &Presented::default(),
        );
        assert_eq!(mapped.ip_address.as_deref(), Some("127.0.0.1"));
    }
}
