//! The other programs that were heard of lately.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddrV4};

use osa_protocol::{Announcement, StreamRef};

/// Programs announce themselves every 2 seconds, and some of that gets lost.
pub(crate) const GONE_AFTER: f64 = 7.0;
const MAX_PEERS: usize = 64;
const MAX_ADDRESSES: usize = 8;
/// How many goodbyes to remember, and how many runs of one program.
const MAX_GONE: usize = 64;
const MAX_RUNS: usize = 64;

/// A network connection of this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub address: Ipv4Addr,
    /// How many bits of the address are the same for the whole network.
    pub prefix: u8,
    pub wireless: bool,
    /// In bits per second.
    pub speed: u64,
}

impl Adapter {
    /// Programs on the same computer find each other through this one.
    pub const THIS_COMPUTER: Self = Self {
        address: Ipv4Addr::LOCALHOST,
        prefix: 8,
        wireless: false,
        speed: u64::MAX,
    };

    fn mask(&self) -> u32 {
        u32::MAX
            .checked_shl(32 - u32::from(self.prefix.min(32)))
            .unwrap_or(0)
    }

    pub fn reaches(&self, address: Ipv4Addr) -> bool {
        (self.address.to_bits() ^ address.to_bits()) & self.mask() == 0
    }

    /// The address that everybody on this network listens to.
    pub fn broadcast(&self) -> Option<Ipv4Addr> {
        let usable = (1..=30).contains(&self.prefix);
        usable.then(|| Ipv4Addr::from_bits(self.address.to_bits() | !self.mask()))
    }

    /// Lower is better: this computer, then a cable, then Wi-Fi, then the unknown.
    pub(crate) fn rank(adapters: &[Self], address: Ipv4Addr) -> u8 {
        let rank = |adapter: &Self| match adapter {
            _ if adapter.address.is_loopback() => 0,
            _ if !adapter.wireless => 1,
            _ => 2,
        };
        let reaching = adapters.iter().filter(|adapter| adapter.reaches(address));
        reaching.map(rank).min().unwrap_or(3)
    }
}

/// A running program of this system.
pub(crate) struct Peer {
    pub device_id: u64,
    pub port: u16,
    /// The runs that were heard of lately, and when. All but one are over, or only
    /// recordings. Nobody can tell which, so each of them only ends itself.
    runs: Vec<(u32, f64)>,
    pub sources: u16,
    pub sinks: u16,
    pub name: String,
    pub heard: f64,
    /// When we last sent it something, so that our firewall lets its packets in.
    pub knocked: f64,
    addresses: Vec<(Ipv4Addr, f64)>,
}

impl Peer {
    pub fn addresses(&self) -> impl Iterator<Item = SocketAddrV4> {
        let addresses = self.addresses.iter();
        addresses.map(|&(ip, _)| SocketAddrV4::new(ip, self.port))
    }
}

#[derive(Default)]
pub(crate) struct Peers {
    list: Vec<Peer>,
    /// Runs that said goodbye, by device, port and run ID. Whatever else comes from
    /// them is late, or a recording.
    gone: VecDeque<(u64, u16, u32)>,
}

/// Notes when something was heard, and forgets what was not heard lately, or the
/// oldest if there are too many. Returns whether it is new.
fn note<T: PartialEq>(list: &mut Vec<(T, f64)>, value: T, now: f64, most: usize) -> bool {
    list.retain(|(other, heard)| *other == value || now - heard < GONE_AFTER);
    if let Some((_, heard)) = list.iter_mut().find(|(known, _)| *known == value) {
        *heard = now;
        return false;
    }
    if list.len() == most {
        let heard = list.iter().enumerate();
        let oldest = heard.min_by(|(_, a), (_, b)| a.1.total_cmp(&b.1));
        list.remove(oldest.map_or(0, |(index, _)| index));
    }
    list.push((value, now));
    true
}

impl Peers {
    /// Takes an announcement with a valid signature. Returns the program if it runs,
    /// and whether anything about how to reach it is new.
    pub fn hear(&mut self, announcement: &Announcement, now: f64) -> Option<(&mut Peer, bool)> {
        let is_it = |peer: &Peer| {
            peer.device_id == announcement.device_id && peer.port == announcement.address.port()
        };
        let run_id = announcement.run_id;
        let run = (announcement.device_id, announcement.address.port(), run_id);
        if announcement.leaving {
            // Only this run. Anyone can repeat the goodbye of an earlier one.
            if let Some(index) = self.list.iter().position(is_it) {
                let runs = &mut self.list[index].runs;
                runs.retain(|&(id, heard)| id != run_id && now - heard < GONE_AFTER);
                if runs.is_empty() {
                    self.list.remove(index);
                }
            }
            if !self.gone.contains(&run) {
                if self.gone.len() == MAX_GONE {
                    self.gone.pop_front();
                }
                self.gone.push_back(run);
            }
            return None;
        }
        if self.gone.contains(&run) {
            return None;
        }
        let known = self.list.iter().position(is_it);
        let mut new = known.is_none();
        let index = known.unwrap_or_else(|| {
            if self.list.len() == MAX_PEERS {
                let oldest = (0..MAX_PEERS).min_by(|&a, &b| {
                    let heard = |i: usize| self.list[i].heard;
                    heard(a).total_cmp(&heard(b))
                });
                self.list.remove(oldest.unwrap_or(0));
            }
            self.list.push(Peer {
                device_id: announcement.device_id,
                port: announcement.address.port(),
                runs: Vec::new(),
                sources: 0,
                sinks: 0,
                name: String::new(),
                heard: now,
                knocked: f64::NEG_INFINITY,
                addresses: Vec::new(),
            });
            self.list.len() - 1
        });
        let peer = &mut self.list[index];
        new |= peer.sources != announcement.sources;
        new |= note(&mut peer.runs, run_id, now, MAX_RUNS);
        peer.sources = announcement.sources;
        peer.sinks = announcement.sinks;
        peer.name.clone_from(&announcement.name);
        peer.heard = now;
        let ip = *announcement.address.ip();
        new |= note(&mut peer.addresses, ip, now, MAX_ADDRESSES);
        Some((peer, new))
    }

    pub fn forget_old(&mut self, now: f64) {
        self.list.retain(|peer| now - peer.heard < GONE_AFTER);
    }

    pub fn clear(&mut self) {
        self.list.clear();
        self.gone.clear();
    }

    pub fn iter(&self) -> impl Iterator<Item = &Peer> {
        self.list.iter()
    }

    /// Where a stream may be found, best first.
    pub fn addresses_of(&self, stream: StreamRef, adapters: &[Adapter]) -> Vec<SocketAddrV4> {
        let offers = |peer: &&Peer| {
            peer.device_id == stream.device_id
                && 1_u16
                    .checked_shl(stream.stream_id.into())
                    .is_some_and(|bit| peer.sources & bit != 0)
        };
        let peers = self.list.iter().filter(offers);
        let mut addresses: Vec<_> = peers.flat_map(Peer::addresses).collect();
        addresses.sort_by_key(|address| Adapter::rank(adapters, *address.ip()));
        addresses
    }

    pub fn name_of(&self, device_id: u64) -> Option<&str> {
        let peer = self.list.iter().find(|peer| peer.device_id == device_id)?;
        Some(&peer.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    fn adapter(address: &str, prefix: u8, wireless: bool) -> Adapter {
        Adapter {
            address: ip(address),
            prefix,
            wireless,
            speed: 1,
        }
    }

    #[test]
    fn broadcast_addresses_cover_the_network() {
        let broadcast = |address, prefix| adapter(address, prefix, false).broadcast();
        assert_eq!(broadcast("192.168.1.20", 24), Some(ip("192.168.1.255")));
        assert_eq!(broadcast("169.254.7.9", 16), Some(ip("169.254.255.255")));
        assert_eq!(broadcast("10.26.168.66", 20), Some(ip("10.26.175.255")));
        let local = Adapter::THIS_COMPUTER.broadcast();
        assert_eq!(local, Some(ip("127.255.255.255")));
        assert_eq!(broadcast("10.0.0.1", 32), None);
        assert_eq!(broadcast("10.0.0.1", 0), None);
    }

    #[test]
    fn a_cable_is_tried_before_wifi() {
        let adapters = [
            adapter("192.168.1.5", 24, true),
            adapter("169.254.3.4", 16, false),
            Adapter::THIS_COMPUTER,
        ];
        let mut peers = Peers::default();
        for address in ["8.8.8.8", "192.168.1.9", "169.254.9.9"] {
            let announcement = Announcement {
                device_id: 5,
                key_tag: 1,
                run_id: 1,
                address: SocketAddrV4::new(ip(address), 9),
                asking: false,
                leaving: false,
                sources: 0b10,
                sinks: 0,
                revision: 0,
                name: String::new(),
            };
            assert!(peers.hear(&announcement, 0.0).unwrap().1);
            assert!(!peers.hear(&announcement, 0.0).unwrap().1);
        }
        let stream = |stream_id| StreamRef {
            device_id: 5,
            stream_id,
        };
        let found = peers.addresses_of(stream(1), &adapters);
        let found: Vec<_> = found.iter().map(|a| a.ip().to_string()).collect();
        assert_eq!(found, ["169.254.9.9", "192.168.1.9", "8.8.8.8"]);
        assert!(peers.addresses_of(stream(0), &adapters).is_empty());
        assert!(peers.addresses_of(stream(99), &adapters).is_empty());
        assert_eq!(Adapter::rank(&adapters, Ipv4Addr::LOCALHOST), 0);
    }
}
