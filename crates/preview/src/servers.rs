//! The local servers an empty preview tab offers, as upstream's
//! `useDiscoveredLocalServers` lists them: one card per host and port, the
//! thread's own first, then by port, and the address each opens from here.

use std::net::IpAddr;

use tern_protocol::ids::ThreadId;
use tern_protocol::preview::DiscoveredLocalServer;
use url::{Host, Url};

use crate::address::{is_loopback, is_loopback_url};

/// The servers to list, in order: those the thread's terminals or agent
/// started first, then the rest, each group by port. A server listening on
/// several loopback addresses shows once.
pub fn ordered(
    servers: &[DiscoveredLocalServer],
    thread: Option<&ThreadId>,
) -> Vec<DiscoveredLocalServer> {
    let mut seen = std::collections::HashSet::new();
    let mut listed: Vec<DiscoveredLocalServer> = servers
        .iter()
        .filter(|server| seen.insert(key(server)))
        .cloned()
        .collect();
    listed.sort_by_key(|server| (!is_threads(server, thread), server.port));
    listed
}

/// The thread's terminal or agent started it.
pub fn is_threads(server: &DiscoveredLocalServer, thread: Option<&ThreadId>) -> bool {
    let Some(thread) = thread else {
        return false;
    };
    server
        .terminal
        .as_ref()
        .is_some_and(|owner| &owner.thread_id == thread)
        || server
            .agent
            .as_ref()
            .is_some_and(|owner| &owner.thread_id == thread)
}

/// The server's host and port, with every loopback host as one.
fn key(server: &DiscoveredLocalServer) -> (String, u16) {
    let host = server.host.to_ascii_lowercase();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let loopback = match host.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback() || ip.is_unspecified(),
        Err(_) => host == "localhost" || host == "*",
    };
    let host = if loopback { "loopback" } else { host };
    (host.to_owned(), server.port)
}

/// The address `url` opens from this Mac. A server that runs here reaches
/// its own loopback. Another machine's loopback server is reached at that
/// machine's address when it is on a private network, as upstream's
/// `resolveDiscoveredServerUrl` does without a tunnel; otherwise the address
/// stays as the server gave it.
pub fn reachable(url: &str, server_host: Option<&str>) -> String {
    let Some(server_host) = server_host else {
        return url.to_owned();
    };
    let Ok(mut parsed) = Url::parse(url) else {
        return url.to_owned();
    };
    let loopback = parsed.host().is_some_and(|host| is_loopback(&host));
    let bare = server_host.trim_start_matches('[').trim_end_matches(']');
    let server = match bare.contains(':') {
        true => Host::parse(&format!("[{bare}]")),
        false => Host::parse(bare),
    };
    let Ok(server) = server else {
        return url.to_owned();
    };
    if !loopback || is_loopback(&as_ref(&server)) || !is_private(&server) {
        return url.to_owned();
    }
    let host = match &server {
        Host::Ipv6(ip) => format!("[{ip}]"),
        other => other.to_string(),
    };
    match parsed.set_host(Some(&host)) {
        Ok(()) => parsed.into(),
        Err(_) => url.to_owned(),
    }
}

/// `url` is a page of this machine or of its private network, as one a person
/// is developing is.
pub fn is_local_url(url: &str) -> bool {
    is_loopback_url(url)
        || Url::parse(url)
            .is_ok_and(|url| url.host().is_some_and(|host| is_private(&host.to_owned())))
}

fn as_ref(host: &Host<String>) -> Host<&str> {
    match host {
        Host::Domain(name) => Host::Domain(name.as_str()),
        Host::Ipv4(ip) => Host::Ipv4(*ip),
        Host::Ipv6(ip) => Host::Ipv6(*ip),
    }
}

/// A host on a private network: the private, shared (CGNAT, as Tailscale
/// uses) and link-local IPv4 ranges, unique and link-local IPv6, and
/// `.local` names.
fn is_private(host: &Host<String>) -> bool {
    match host {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name.ends_with(".local") || name.ends_with(".ts.net")
        }
        Host::Ipv4(ip) => {
            let [a, b, ..] = ip.octets();
            ip.is_private() || ip.is_link_local() || (a == 100 && (64..=127).contains(&b))
        }
        Host::Ipv6(ip) => {
            let first = ip.segments()[0];
            (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::preview::{AgentOwner, TerminalOwner};

    fn server(host: &str, port: u16) -> DiscoveredLocalServer {
        DiscoveredLocalServer {
            host: host.into(),
            port,
            url: format!("http://localhost:{port}/"),
            process_name: None,
            pid: Some(u32::from(port)),
            terminal: None,
            agent: None,
        }
    }

    #[test]
    fn the_threads_servers_come_first_then_by_port() {
        let thread = ThreadId("t1".into());
        let mut by_terminal = server("127.0.0.1", 8080);
        by_terminal.terminal = Some(TerminalOwner {
            thread_id: thread.clone(),
            terminal_id: "term-1".into(),
        });
        let mut by_agent = server("::1", 9000);
        by_agent.agent = Some(AgentOwner {
            thread_id: thread.clone(),
        });
        let mut other = server("127.0.0.1", 3000);
        other.agent = Some(AgentOwner {
            thread_id: ThreadId("t2".into()),
        });
        let listed = ordered(
            &[server("localhost", 5173), by_agent, other, by_terminal],
            Some(&thread),
        );
        let ports: Vec<u16> = listed.iter().map(|server| server.port).collect();
        assert_eq!(ports, [8080, 9000, 3000, 5173]);
    }

    #[test]
    fn a_server_on_two_loopback_addresses_shows_once() {
        let listed = ordered(
            &[
                server("127.0.0.1", 5173),
                server("[::1]", 5173),
                server("*", 5173),
            ],
            None,
        );
        assert_eq!(listed.len(), 1);
    }

    #[test]
    fn only_a_page_of_this_machine_or_its_network_is_local() {
        for url in [
            "http://localhost:3000/a",
            "https://app.localhost/",
            "http://127.0.0.1:8080/",
            "http://[::1]:8080/",
            "http://192.168.0.10:5173/",
            "https://studio.local/",
            "http://box.tail1234.ts.net:3000/",
        ] {
            assert!(is_local_url(url), "{url}");
        }
        for url in [
            "https://example.com/",
            "https://localhost.example.com/",
            "http://8.8.8.8/",
            "about:blank",
            "file:///home/me/page.html",
            "",
        ] {
            assert!(!is_local_url(url), "{url}");
        }
    }

    #[test]
    fn another_machines_loopback_is_reached_at_its_private_address() {
        let url = "http://localhost:5173/app?x=1";
        assert_eq!(reachable(url, None), url);
        assert_eq!(
            reachable(url, Some("192.168.1.20")),
            "http://192.168.1.20:5173/app?x=1"
        );
        assert_eq!(
            reachable(url, Some("mac-mini.local")),
            "http://mac-mini.local:5173/app?x=1"
        );
        assert_eq!(
            reachable(url, Some("fd7a::1")),
            "http://[fd7a::1]:5173/app?x=1"
        );
        // A public address would need upstream's gateway, which tern lacks.
        assert_eq!(reachable(url, Some("example.com")), url);
        assert_eq!(
            reachable("http://10.0.0.5:3000/", Some("192.168.1.20")),
            "http://10.0.0.5:3000/"
        );
    }
}
