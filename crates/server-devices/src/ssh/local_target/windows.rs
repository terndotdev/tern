//! Unicast addresses assigned to this Windows host.

// IP Helper returns a variable-length table of socket address unions.
// Read each row by family before releasing the table with FreeMibTable.
#![allow(unsafe_code)]

use std::collections::BTreeSet;
use std::net::IpAddr;

use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetUnicastIpAddressTable, MIB_UNICASTIPADDRESS_ROW,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, IpDadStateDeprecated, IpDadStatePreferred,
};

pub(super) fn local_addresses() -> BTreeSet<IpAddr> {
    let mut table = std::ptr::null_mut();
    // SAFETY: the output pointer is writable. On success Windows owns the
    // rows until FreeMibTable, and NumEntries gives their count.
    unsafe {
        if GetUnicastIpAddressTable(AF_UNSPEC, &mut table) != 0 || table.is_null() {
            return BTreeSet::new();
        }
        let rows = std::slice::from_raw_parts(
            (&raw const (*table).Table).cast::<MIB_UNICASTIPADDRESS_ROW>(),
            (*table).NumEntries as usize,
        );
        let addresses = rows.iter().filter_map(address).collect();
        FreeMibTable(table.cast());
        addresses
    }
}

fn address(row: &MIB_UNICASTIPADDRESS_ROW) -> Option<IpAddr> {
    // A tentative or duplicate address may belong to another host.
    if row.DadState != IpDadStatePreferred && row.DadState != IpDadStateDeprecated {
        return None;
    }
    // SAFETY: the family is common to both union variants. The address
    // bytes are in network order in memory for both families.
    unsafe {
        let family = row.Address.si_family;
        match family {
            AF_INET => Some(row.Address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes().into()),
            AF_INET6 => Some(IpAddr::from(row.Address.Ipv6.sin6_addr.u.Byte).to_canonical()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Networking::WinSock::IpDadStateDuplicate;

    #[test]
    fn reads_both_address_families_in_network_order_and_skips_duplicates() {
        let mut row = MIB_UNICASTIPADDRESS_ROW {
            DadState: IpDadStatePreferred,
            ..Default::default()
        };
        row.Address.Ipv4.sin_family = AF_INET;
        let v4 = [192, 0, 2, 12];
        row.Address.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(v4);
        assert_eq!(address(&row), Some(v4.into()));
        row.Address.Ipv6.sin6_family = AF_INET6;
        let v6 = "2001:db8::12".parse::<std::net::Ipv6Addr>().unwrap();
        row.Address.Ipv6.sin6_addr.u.Byte = v6.octets();
        assert_eq!(address(&row), Some(v6.into()));
        row.DadState = IpDadStateDuplicate;
        assert_eq!(address(&row), None);
    }
}
