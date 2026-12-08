//! A normal SSH alias that resolves entirely to this machine presents the local host already.
//! A forwarded port or proxy must stay a distinct host, even when its configured IP is loopback.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use super::command::Ssh;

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
    let local = local_addresses();
    !addresses.is_empty()
        && addresses.into_iter().all(|address| {
            let address = address.to_canonical();
            address.is_loopback() || local.contains(&address)
        })
}

fn local_addresses() -> BTreeSet<IpAddr> {
    #[cfg(unix)]
    {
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
    #[cfg(not(unix))]
    BTreeSet::new()
}
