//! Whether an address leads to this computer. It opens nothing, so the browser
//! build has it too, unlike [`crate::transport`].

use std::net::IpAddr;

use http::Uri;

/// Whether `address`, such as `ws://127.0.0.1:3773`, is on this computer: its
/// host is `localhost` or a loopback IP address. No other name counts, since
/// only a lookup could tell where it leads.
pub fn is_loopback(address: &str) -> bool {
    address
        .parse::<Uri>()
        .is_ok_and(|uri| uri.scheme().is_some() && on_this_computer(&uri))
}

pub(crate) fn on_this_computer(uri: &Uri) -> bool {
    let host = uri.host().unwrap_or_default();
    let bare = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    match bare.parse::<IpAddr>() {
        Ok(ip) => ip.to_canonical().is_loopback(),
        Err(_) => host.eq_ignore_ascii_case("localhost"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_localhost_and_loopback_addresses_are_on_this_computer() {
        for address in [
            "ws://localhost:3773",
            "http://LOCALHOST:3773",
            "ws://127.0.0.1:3773",
            "ws://127.0.0.1",
            "http://127.255.255.254:3773/path?query",
            "https://127.0.0.1:3773",
            "ws://[::1]:3773",
            "ws://[0:0:0:0:0:0:0:1]:3773",
            "ws://[::ffff:127.0.0.1]:3773",
            "ws://user:password@localhost:3773",
        ] {
            assert!(is_loopback(address), "{address}");
        }
        for address in [
            // Every interface, a private network, link-local and the next block.
            "ws://0.0.0.0:3773",
            "ws://[::]:3773",
            "ws://192.168.0.2:3773",
            "ws://10.0.0.1:3773",
            "ws://169.254.0.1:3773",
            "ws://128.0.0.1:3773",
            "ws://126.255.255.255:3773",
            "ws://[fe80::1]:3773",
            "ws://[::ffff:192.168.0.2]:3773",
            "ws://[::127.0.0.1]:3773",
            // Names that only look local, or that a lookup decides.
            "ws://127.0.0.1.example.com:3773",
            "ws://127.example.com:3773",
            "ws://localhost.example.com:3773",
            "ws://server.localhost:3773",
            "ws://localhost.:3773",
            "ws://mylocalhost:3773",
            "ws://studio.local:3773",
            "ws://127.1:3773",
            "ws://2130706433:3773",
            // The host comes after the user's name.
            "ws://localhost@server.example:3773",
            "ws://127.0.0.1:3773@server.example",
            // No address of a server.
            "localhost:3773",
            "localhost",
            "ws://",
            "not a url",
            "",
        ] {
            assert!(!is_loopback(address), "{address}");
        }
    }
}
