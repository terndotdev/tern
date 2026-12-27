//! A normal SSH alias that resolves entirely to this machine presents the local host already.
//! A forwarded port or proxy must stay a distinct host, even when its configured IP is loopback.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use super::command::Ssh;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::local_addresses;

pub(crate) async fn is_local(ssh: &Ssh) -> bool {
    let Ok(output) = ssh.effective_config().await else {
        return false;
    };
    if output.code != 0 {
        return false;
    }
    let config: BTreeMap<_, _> = output
        .stdout
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(char::is_whitespace)?;
            Some((key, value.trim()))
        })
        .collect();
    if config.get("port") != Some(&"22")
        || ["proxycommand", "proxyjump"]
            .iter()
            .any(|key| config.get(key).is_some_and(|value| *value != "none"))
    {
        return false;
    }
    let Some(host) = config.get("hostname").filter(|host| !host.is_empty()) else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addresses: BTreeSet<_> = match host.parse::<IpAddr>() {
        Ok(address) => [address].into_iter().collect(),
        Err(_) => {
            let Ok(Ok(results)) =
                tokio::time::timeout(Duration::from_secs(2), tokio::net::lookup_host((host, 22)))
                    .await
            else {
                return false;
            };
            results.map(|address: SocketAddr| address.ip()).collect()
        }
    };
    let local = tokio::task::spawn_blocking(local_addresses)
        .await
        .unwrap_or_default();
    all_local(addresses, &local)
}

fn all_local(addresses: BTreeSet<IpAddr>, local: &BTreeSet<IpAddr>) -> bool {
    !addresses.is_empty()
        && addresses.into_iter().all(|address| {
            let address = address.to_canonical();
            address.is_loopback() || local.contains(&address)
        })
}

#[cfg(unix)]
fn local_addresses() -> BTreeSet<IpAddr> {
    nix::ifaddrs::getifaddrs()
        .into_iter()
        .flatten()
        .filter_map(|interface| {
            let address = interface.address?;
            address
                .as_sockaddr_in()
                .map(|address| IpAddr::V4(address.ip()))
                .or_else(|| {
                    address
                        .as_sockaddr_in6()
                        .map(|address| IpAddr::V6(address.ip()))
                })
                .map(|address| address.to_canonical())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_resolved_address_must_be_loopback_or_assigned_here() {
        let addresses = |values: &[&str]| -> BTreeSet<IpAddr> {
            values.iter().map(|value| value.parse().unwrap()).collect()
        };
        let local = addresses(&["192.0.2.12", "2001:db8::12"]);
        for targets in [
            &["127.0.0.1", "::1"][..],
            &["192.0.2.12", "2001:db8::12"],
            &["::ffff:192.0.2.12"],
        ] {
            assert!(all_local(addresses(targets), &local));
        }
        for targets in [
            &[][..],
            &["192.0.2.13"],
            &["2001:db8::13"],
            &["192.0.2.12", "2001:db8::13"],
            &["::1", "::ffff:192.0.2.13"],
        ] {
            assert!(!all_local(addresses(targets), &local));
        }
        assert!(!all_local(addresses(&["192.0.2.12"]), &BTreeSet::new()));
    }
}
