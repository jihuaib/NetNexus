//! Discover an IPv4 server identifier and join DHCPv6 multicast once per
//! non-loopback interface, even if an interface has several IPv6 addresses.
use std::{collections::BTreeSet, net::Ipv4Addr};

#[derive(Default)]
pub(crate) struct Interfaces {
    pub ipv4: Option<Ipv4Addr>,
    pub ipv6: BTreeSet<u32>,
}

#[cfg(unix)]
pub(crate) fn discover() -> Interfaces {
    use nix::{
        ifaddrs::getifaddrs,
        net::if_::{if_nametoindex, InterfaceFlags},
    };

    let mut found = Interfaces::default();
    let Ok(addresses) = getifaddrs() else {
        return found;
    };
    for item in addresses {
        if item.flags.contains(InterfaceFlags::IFF_LOOPBACK) {
            continue;
        }
        let Some(addr) = item.address else { continue };
        if let Some(v4) = addr.as_sockaddr_in() {
            if !v4.ip().is_loopback() && !v4.ip().is_unspecified() {
                found.ipv4.get_or_insert(v4.ip());
            }
        } else if addr.as_sockaddr_in6().is_some() {
            if let Ok(index) = if_nametoindex(item.interface_name.as_str()) {
                found.ipv6.insert(index);
            }
        }
    }
    found
}

#[cfg(windows)]
pub(crate) fn discover() -> Interfaces {
    use std::{net::IpAddr, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::NetworkManagement::{
        IpHelper::{ConvertInterfaceAliasToLuid, ConvertInterfaceLuidToIndex},
        Ndis::NET_LUID_LH,
    };

    let mut found = Interfaces::default();
    let Ok(interfaces) = sysinfo::Networks::new_with_refreshed_list() else {
        return found;
    };
    for (name, interface) in &interfaces {
        let alias: Vec<_> = name.encode_wide().chain([0]).collect();
        let mut luid = NET_LUID_LH::default();
        let mut index = 0;
        // SAFETY: alias is a nul-terminated UTF-16 buffer and both output
        // pointers refer to live locals for the duration of these calls.
        let indexed = unsafe {
            ConvertInterfaceAliasToLuid(alias.as_ptr(), &mut luid) == 0
                && ConvertInterfaceLuidToIndex(&luid, &mut index) == 0
        };
        for network in interface.ip_networks() {
            match network.addr {
                IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => {
                    found.ipv4.get_or_insert(ip);
                }
                IpAddr::V6(ip) if !ip.is_loopback() && indexed => {
                    found.ipv6.insert(index);
                }
                _ => {}
            }
        }
    }
    found
}
