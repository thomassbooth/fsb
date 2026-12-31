//! The networks that this machine is part of.
use std::io;
use std::net::IpAddr;
use std::ptr;

/// This machine's address in a network, and the mask that says how far the network goes.
#[derive(Debug)]
pub struct Local {
    pub address: IpAddr,
    pub mask: Option<IpAddr>,
}

impl Local {
    /// Whether an address is this machine's, or that of one beside it.
    pub fn has(&self, ip: IpAddr) -> bool {
        let near = match (self.address, self.mask, ip) {
            (IpAddr::V4(own), Some(IpAddr::V4(mask)), IpAddr::V4(ip)) => {
                same(own.to_bits().into(), mask.to_bits().into(), ip.to_bits().into())
            }
            (IpAddr::V6(own), Some(IpAddr::V6(mask)), IpAddr::V6(ip)) => {
                same(own.to_bits(), mask.to_bits(), ip.to_bits())
            }
            _ => false,
        };
        ip == self.address || near
    }
}

/// An empty mask would take in every address there is, as some VPNs have it.
fn same(own: u128, mask: u128, ip: u128) -> bool {
    mask != 0 && own & mask == ip & mask
}

/// They can change at any time, so this is for right before they are needed.
pub fn networks() -> io::Result<Vec<Local>> {
    let mut found = Vec::new();
    let mut list = ptr::null_mut();
    // SAFETY: getifaddrs makes a list that ends with a null, and is freed once, after use.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut next = list;
        while let Some(entry) = next.as_ref() {
            if let Some(family) = entry.ifa_addr.as_ref().map(|address| address.sa_family)
                && let Some(address) = ip(entry.ifa_addr, family)
            {
                found.push(Local { address, mask: ip(entry.ifa_netmask, family) });
            }
            next = entry.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    Ok(found)
}

/// # Safety
/// `address` is null, or one that the system made, of this family.
unsafe fn ip(address: *const libc::sockaddr, family: libc::sa_family_t) -> Option<IpAddr> {
    let length = match i32::from(family) {
        libc::AF_INET => size_of::<libc::sockaddr_in>(),
        libc::AF_INET6 => size_of::<libc::sockaddr_in6>(),
        _ => return None,
    };
    if address.is_null() {
        return None;
    }
    // macOS leaves out the zeros at the end of a mask.
    #[cfg(target_os = "macos")]
    // SAFETY: it is not null.
    let length = length.min(usize::from(unsafe { (*address).sa_len }));
    let mut bytes = [0u8; size_of::<libc::sockaddr_in6>()];
    // SAFETY: the address is at least this long, and so is the buffer.
    unsafe { ptr::copy_nonoverlapping(address.cast(), bytes.as_mut_ptr(), length) };
    // The port is before an IPv4 address, and before an IPv6 one also the flow.
    if i32::from(family) == libc::AF_INET {
        Some(IpAddr::from(<[u8; 4]>::try_from(&bytes[4..8]).ok()?))
    } else {
        Some(IpAddr::from(<[u8; 16]>::try_from(&bytes[8..24]).ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    /// Every length of a mask, with the first and last address in it and those around it.
    #[test]
    fn a_network_has_its_own_addresses_and_no_others() {
        let own4 = u32::from(Ipv4Addr::new(93, 184, 77, 141));
        let own6 =
            u128::from("2a02:1234:5678:9abc:def0:1234:5678:9abd".parse::<Ipv6Addr>().unwrap());
        for length in 0..=128u32 {
            let mask = u128::MAX.checked_shl(128 - length).unwrap_or(0);
            let v6 = |bits: u128| IpAddr::from(Ipv6Addr::from(bits));
            let network = Local { address: v6(own6), mask: Some(v6(mask)) };
            check(own6, mask, u128::MAX, |bits| network.has(v6(bits)));
            if length <= 32 {
                let mask = u32::MAX.checked_shl(32 - length).unwrap_or(0);
                let v4 = |bits: u32| IpAddr::from(Ipv4Addr::from(bits));
                let network = Local { address: v4(own4), mask: Some(v4(mask)) };
                check(own4.into(), mask.into(), u32::MAX.into(), |bits| {
                    network.has(v4(bits as u32))
                });
                assert!(!network.has(v6(own4.into())), "of the other family");
            }
        }
    }

    fn check(own: u128, mask: u128, all: u128, has: impl Fn(u128) -> bool) {
        assert!(has(own), "its own address, with {mask:x}");
        let (first, last) = (own & mask, own & mask | (all & !mask));
        if mask == 0 {
            assert!(!has(own ^ 1) && !has(first) && !has(last), "an empty mask has only its own");
            return;
        }
        assert!(has(first) && has(last), "{mask:x}");
        for outside in [first.checked_sub(1), last.checked_add(1).filter(|ip| *ip <= all)] {
            assert!(outside.is_none_or(|ip| !has(ip)), "{mask:x} {outside:x?}");
        }
    }

    #[test]
    fn this_machine_is_in_its_own_networks() {
        let networks = networks().unwrap();
        let has = |ip: &str| networks.iter().any(|network| network.has(ip.parse().unwrap()));
        assert!(has("127.0.0.1") && has("127.0.0.77"), "{networks:?}");
        assert!(!has("1.1.1.1") && !has("2606:4700:4700::1111"), "{networks:?}");
    }
}
