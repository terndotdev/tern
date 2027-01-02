//! What a client on another computer may do. The server takes such clients on a listener of
//! their own, behind whatever ends TLS on this computer, and these rules hold there whatever
//! a session was granted:
//!
//! - It reads threads, runs agents, and uses terminals, files and Git as far as its session
//!   says ([`DeviceAccess`]). It never administers the server: settings, providers and their
//!   accounts, updates and other devices stay with this computer ([`admit`]).
//! - A page of another site cannot use a visitor's browser to reach it ([`same_origin`]).
//! - Pairing codes and credentials are not there to be guessed ([`limits`]).
//! - Behind tern's tailnet helper, a visitor is who the helper says it is ([`proxy_header`]).

pub mod limits;
pub mod proxy_header;

use std::net::IpAddr;

use hyper::HeaderMap;
use hyper::header;

use crate::access::APP_SUBJECT;
use crate::access::client;
use crate::{Cause, Refusal, Verified};

/// How a client reached the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// On the listener for this computer.
    Local,
    /// On the listener for other computers.
    Remote,
}

impl Reach {
    /// The session as it may be used here, or why it may not.
    pub fn admit(self, verified: Verified) -> Result<Verified, Refusal> {
        match self {
            Self::Local => Ok(verified),
            Self::Remote => admit(verified),
        }
    }
}

/// What a person lets a device on another computer do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeviceAccess {
    /// Read projects and threads. What a device gets unless told otherwise.
    #[default]
    Read,
    /// Also start threads, send messages and answer approvals. Agents it starts work in
    /// whatever mode it picks, so this lets it run code on this computer.
    Reply,
    /// Also use terminals, files, Git and the browser tab: all a remote client may.
    Full,
}

impl DeviceAccess {
    pub const ALL: [Self; 3] = [Self::Read, Self::Reply, Self::Full];

    /// What `tern-server auth pairing create --access` calls it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Reply => "reply",
            Self::Full => "full",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|access| access.name() == name)
    }

    /// The one that grants exactly `scopes`, whatever their order.
    pub fn of(scopes: &[String]) -> Option<Self> {
        Self::ALL.into_iter().find(|access| {
            let granted = access.scopes();
            granted.len() == scopes.len()
                && granted
                    .iter()
                    .all(|scope| scopes.iter().any(|held| held == scope))
        })
    }

    pub fn scopes(self) -> &'static [&'static str] {
        match self {
            Self::Read => &["orchestration:read"],
            Self::Reply => &["orchestration:read", "orchestration:operate"],
            Self::Full => &[
                "orchestration:read",
                "orchestration:operate",
                "preview:operate",
                "diagnostics:read",
                "terminal:read",
                "terminal:operate",
                "source-control:write",
                "filesystem:read",
                "filesystem:write",
            ],
        }
    }
}

/// Whether a remote client may hold `scope` at all.
fn grantable(scope: &str) -> bool {
    DeviceAccess::Full.scopes().contains(&scope)
}

/// The scopes a code traded by a remote client may grant: those of `requested`, or any when it
/// asked for none, that a remote client may hold.
pub fn grantable_scopes(requested: Option<&[String]>) -> Vec<String> {
    match requested {
        Some(requested) => requested
            .iter()
            .filter(|scope| grantable(scope))
            .cloned()
            .collect(),
        None => DeviceAccess::Full
            .scopes()
            .iter()
            .map(|&scope| scope.to_owned())
            .collect(),
    }
}

/// A session as a remote client may use it: without the scopes that administer the server.
/// The session tern's app has on this computer is refused, since the server lets it do more
/// than its scopes say.
fn admit(mut verified: Verified) -> Result<Verified, Refusal> {
    if verified.subject == APP_SUBJECT {
        return Err(Refusal::new(Cause::LocalOnly));
    }
    verified.scopes.retain(|scope| grantable(scope));
    Ok(verified)
}

/// Whether an RPC is the tern app's on the server's own computer, whatever the session's
/// scopes: it shares that Mac's windows with agents and answers their requests for them.
pub fn local_only(tag: &str) -> bool {
    matches!(
        tag,
        "macApp.subscribeAgentRequests" | "macApp.share" | "macApp.respond"
    )
}

/// Whether the page that sent a request, if a browser did, is the server's own. Browsers name
/// the page's origin; other clients name none. TLS ends in front of the listener, so the
/// server's origin is always `https`.
pub fn same_origin(headers: &HeaderMap) -> bool {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next() else {
        return true;
    };
    let text = |value: &header::HeaderValue| value.to_str().ok().map(str::to_owned);
    let own = headers
        .get(header::HOST)
        .and_then(text)
        .and_then(|host| url::Url::parse(&format!("https://{host}")).ok());
    let page = text(origin).and_then(|origin| url::Url::parse(&origin).ok());
    // An opaque origin, such as a sandboxed page's `null`, equals no other.
    origins.next().is_none()
        && matches!((own, page), (Some(own), Some(page)) if own.origin() == page.origin())
}

/// The address a request came from: the one the proxy in front of the listener appended to
/// `X-Forwarded-For`, or the proxy's own when it appends none.
pub fn source(headers: &HeaderMap, peer: IpAddr) -> IpAddr {
    client::address(headers, peer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{GRANT_SCOPES, STANDARD_SCOPES};

    fn owned(scopes: &[&str]) -> Vec<String> {
        scopes.iter().map(|&scope| scope.to_owned()).collect()
    }

    fn session(subject: &str) -> Verified {
        Verified {
            session_id: "session".into(),
            subject: subject.into(),
            scopes: owned(GRANT_SCOPES),
        }
    }

    #[test]
    fn a_remote_session_never_administers_the_server() {
        let admitted = Reach::Remote.admit(session("one-time-token")).unwrap();
        for scope in [
            "settings:write",
            "providers:manage",
            "environment:maintain",
            "access:read",
            "access:write",
            "relay:read",
            "relay:write",
            "relay:configure",
        ] {
            assert!(!admitted.scopes.iter().any(|held| held == scope), "{scope}");
        }
        assert_eq!(admitted.scopes.len(), DeviceAccess::Full.scopes().len());
        let local = Reach::Local.admit(session("one-time-token")).unwrap();
        assert_eq!(local.scopes, owned(GRANT_SCOPES));
    }

    #[test]
    fn the_apps_own_session_works_on_this_computer_only() {
        assert!(Reach::Local.admit(session(APP_SUBJECT)).is_ok());
        assert_eq!(
            Reach::Remote.admit(session(APP_SUBJECT)).unwrap_err().cause,
            Cause::LocalOnly
        );
    }

    #[test]
    fn each_access_holds_the_ones_before_it() {
        for pair in DeviceAccess::ALL.windows(2) {
            assert!(
                pair[0]
                    .scopes()
                    .iter()
                    .all(|scope| pair[1].scopes().contains(scope))
            );
            assert!(pair[0].scopes().len() < pair[1].scopes().len());
        }
        for access in DeviceAccess::ALL {
            assert_eq!(DeviceAccess::parse(access.name()), Some(access));
            assert!(
                access
                    .scopes()
                    .iter()
                    .all(|scope| GRANT_SCOPES.contains(scope))
            );
        }
        for access in DeviceAccess::ALL {
            let mut scopes = owned(access.scopes());
            scopes.reverse();
            assert_eq!(DeviceAccess::of(&scopes), Some(access));
            scopes.push("access:read".to_owned());
            assert_eq!(DeviceAccess::of(&scopes), None);
        }
        assert_eq!(DeviceAccess::parse("admin"), None);
        assert_eq!(DeviceAccess::default().scopes(), ["orchestration:read"]);
    }

    #[test]
    fn a_code_traded_remotely_grants_no_more_than_a_remote_client_may_hold() {
        assert_eq!(
            grantable_scopes(None),
            owned(DeviceAccess::Full.scopes()),
            "a client that asks for nothing in particular"
        );
        let asked = owned(STANDARD_SCOPES);
        let granted = grantable_scopes(Some(&asked));
        assert_eq!(granted.len(), DeviceAccess::Full.scopes().len());
        assert!(!granted.contains(&"settings:write".to_owned()));
        assert!(grantable_scopes(Some(&owned(&["access:write"]))).is_empty());
    }

    #[test]
    fn only_the_servers_own_page_may_ask() {
        let asks = |host: Option<&str>, origins: &[&str]| {
            let mut headers = HeaderMap::new();
            if let Some(host) = host {
                headers.insert(header::HOST, host.parse().unwrap());
            }
            for origin in origins {
                headers.append(header::ORIGIN, origin.parse().unwrap());
            }
            same_origin(&headers)
        };
        let host = Some("box.example.ts.net");
        assert!(asks(host, &[]), "an app names no origin");
        assert!(asks(host, &["https://box.example.ts.net"]));
        assert!(asks(host, &["https://box.example.ts.net:443"]));
        assert!(asks(
            Some("box.example:8443"),
            &["https://box.example:8443"]
        ));
        for origin in [
            "https://evil.example",
            "http://box.example.ts.net",
            "https://box.example.ts.net:8443",
            "https://box.example.ts.net.evil.example",
            "null",
            "",
        ] {
            assert!(!asks(host, &[origin]), "{origin}");
        }
        assert!(!asks(None, &["https://box.example.ts.net"]));
        assert!(!asks(
            host,
            &["https://box.example.ts.net", "https://evil.example"]
        ));
    }

    #[test]
    fn a_source_is_the_address_the_proxy_appended() {
        let proxy: IpAddr = "127.0.0.1".parse().unwrap();
        let from = |forwarded: &[&str]| {
            let mut headers = HeaderMap::new();
            for forwarded in forwarded {
                headers.append("x-forwarded-for", forwarded.parse().unwrap());
            }
            source(&headers, proxy).to_string()
        };
        assert_eq!(from(&[]), "127.0.0.1");
        // What the visitor claims comes first; the proxy appends what it saw, to the same
        // header or as one more.
        assert_eq!(from(&["10.0.0.1, 203.0.113.7"]), "203.0.113.7");
        assert_eq!(from(&["10.0.0.1", "203.0.113.7"]), "203.0.113.7");
        assert_eq!(from(&["203.0.113.7, unknown"]), "127.0.0.1");
    }
}
