//! This computer's network connections.

use osa_control::Adapter;
use osa_transport::DISCOVERY_PORT;

/// Keeps everything on this computer, and uses this port for announcements. Tests use
/// it to leave the real network alone.
const TEST_NETWORK: &str = "OSA_TEST_NETWORK";

fn test_port() -> Option<u16> {
    std::env::var(TEST_NETWORK).ok()?.parse().ok()
}

/// The port on which programs announce themselves.
pub fn discovery_port() -> u16 {
    test_port().unwrap_or(DISCOVERY_PORT)
}

/// All connections that work now. This can take a while.
pub fn adapters() -> Vec<Adapter> {
    let mut found = vec![Adapter::THIS_COMPUTER];
    if test_port().is_none() {
        found.extend(list());
    }
    found
}

#[cfg(windows)]
fn list() -> Vec<Adapter> {
    use std::net::Ipv4Addr;

    use windows_sys::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IF_TYPE_IEEE80211, IF_TYPE_SOFTWARE_LOOPBACK,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    const FLAGS: u32 = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut bytes = 16_384_u32;
    let mut found = Vec::new();
    for _ in 0..4 {
        // Of 64-bit numbers, so that the structures are aligned.
        let mut memory = vec![0_u64; bytes.div_ceil(8) as usize];
        let first = memory.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `bytes` is no more than the size of `memory`.
        let result = unsafe {
            GetAdaptersAddresses(AF_INET.into(), FLAGS, std::ptr::null(), first, &mut bytes)
        };
        if result == ERROR_BUFFER_OVERFLOW {
            continue; // `bytes` now says how much it takes
        }
        if result != 0 {
            break;
        }
        let mut next = first.cast_const();
        // SAFETY: after success, `memory` holds linked lists that end with null, and
        // all of their pointers point into it.
        while let Some(adapter) = unsafe { next.as_ref() } {
            next = adapter.Next;
            if adapter.OperStatus != IfOperStatusUp || adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }
            let mut next_address = adapter.FirstUnicastAddress.cast_const();
            // SAFETY: as above.
            while let Some(address) = unsafe { next_address.as_ref() } {
                next_address = address.Next;
                let socket = address.Address.lpSockaddr;
                // SAFETY: only IPv4 addresses were asked for, and the family is checked.
                let ip = unsafe {
                    if socket.is_null() || (*socket).sa_family != AF_INET {
                        continue;
                    }
                    (*socket.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr
                };
                found.push(Adapter {
                    address: Ipv4Addr::from(ip.to_ne_bytes()),
                    prefix: address.OnLinkPrefixLength,
                    wireless: adapter.IfType == IF_TYPE_IEEE80211,
                    speed: adapter.TransmitLinkSpeed,
                });
            }
        }
        break;
    }
    found
}

/// Elsewhere, only the network that is used by default, and with a usual size.
#[cfg(not(windows))]
fn list() -> Vec<Adapter> {
    let Some(std::net::IpAddr::V4(address)) = crate::local_address() else {
        return Vec::new();
    };
    vec![Adapter {
        address,
        prefix: 24,
        wireless: false,
        speed: 1_000_000_000,
    }]
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_default_network_is_listed() {
        let found = list();
        println!("{found:#?}");
        let Some(std::net::IpAddr::V4(default)) = crate::local_address() else {
            return; // this computer has no network now
        };
        let adapter = found.iter().find(|adapter| adapter.address == default);
        assert!(adapter.is_some_and(|a| a.speed > 0 && (8..=32).contains(&a.prefix)));
    }
}
