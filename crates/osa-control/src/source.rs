//! What a program sends, and to whom.

use std::net::SocketAddrV4;

use osa_protocol::{Grant, Outcome};

use crate::call::LinkId;
use crate::peers::Adapter;

/// How long audio is sent without being asked for again.
pub(crate) const LEASE_SECONDS: f64 = 15.0;
/// Four copies of 48 channels are about 250 Mbit/s.
pub const MAX_LISTENERS: usize = 4;
/// Receivers ask again every 2 seconds. One that has been quiet for longer than this
/// may have been restarted somewhere else.
const QUIET: f64 = 5.0;
/// What a mixing console has.
const USUAL_CHANNELS: u64 = 48;

#[derive(Clone, Debug, PartialEq)]
pub struct SourceConfig {
    pub stream_id: u16,
    /// What people call it, such as `console`.
    pub name: String,
    pub channels: u16,
    pub sample_rate: u32,
}

/// A receiver that audio goes to, until the given time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub address: SocketAddrV4,
    pub until: f64,
}

pub(crate) struct Lease {
    pub device_id: u64,
    pub sink_id: u16,
    pub link: LinkId,
    run_id: u32,
    address: SocketAddrV4,
    renewed: f64,
}

pub(crate) struct Source {
    pub config: SourceConfig,
    /// The session of the audio, or 0 while the device gives none.
    pub session_id: u32,
    pub leases: Vec<Lease>,
}

/// The network traffic of one copy of a stream, in bits per second.
fn traffic(config: &SourceConfig) -> u64 {
    // Each packet holds 1 ms of up to 8 channels, and needs 118 bytes besides.
    let channels = match config.channels {
        0 => USUAL_CHANNELS, // the device is not open yet
        channels => u64::from(channels),
    };
    let packets = channels.div_ceil(8) * 1000;
    packets * 118 * 8 + channels * u64::from(config.sample_rate) * 24
}

/// The adapter that the audio leaves by. The system lists those first that it prefers.
fn way_to(address: SocketAddrV4, adapters: &[Adapter]) -> Option<&Adapter> {
    adapters.iter().find(|a| a.reaches(*address.ip()))
}

impl Source {
    pub fn new(config: SourceConfig) -> Self {
        Self {
            config,
            session_id: 0,
            leases: Vec::new(),
        }
    }

    /// Whether the adapter on the way to `address` can carry a copy for `who`, besides
    /// those for the others.
    fn has_room(&self, who: (u64, u16), address: SocketAddrV4, adapters: &[Adapter]) -> bool {
        let Some(adapter) = way_to(address, adapters) else {
            return true;
        };
        let others = self.leases.iter().filter(|lease| {
            (lease.device_id, lease.sink_id) != who
                && way_to(lease.address, adapters) == Some(adapter)
        });
        let others = others.count() as u64;
        // Wi-Fi carries about half of what it promises.
        let percent = if adapter.wireless { 40 } else { 80 };
        others == 0 || traffic(&self.config) * (others + 1) <= adapter.speed / 100 * percent
    }

    /// Starts or extends a lease.
    pub fn lease(
        &mut self,
        link: LinkId,
        sink_id: u16,
        run_id: u32,
        address: SocketAddrV4,
        now: f64,
        adapters: &[Adapter],
    ) -> Outcome {
        let lease = Lease {
            device_id: link.device_id,
            sink_id,
            link,
            run_id,
            address,
            renewed: now,
        };
        // By who it is and not by where, so that a receiver whose address changes
        // takes over its own place.
        let who = (link.device_id, sink_id);
        let same = |l: &&mut Lease| (l.device_id, l.sink_id) == who;
        let has_room = self.has_room(who, address, adapters);
        if let Some(old) = self.leases.iter_mut().find(same) {
            let is_it = old.run_id == run_id || old.address == address;
            if !is_it && now - old.renewed < QUIET {
                // Two copied computers must not keep taking it from each other.
                return Outcome::Duplicate;
            }
            // Two copies on a cable that carries only one would break up both. Until it
            // is clear that the old way is gone, the audio stays there.
            if !has_room && way_to(address, adapters) != way_to(old.address, adapters) {
                return Outcome::TooSlow;
            }
            *old = lease;
            return Outcome::Ok;
        }
        if self.leases.len() == MAX_LISTENERS {
            return Outcome::Busy;
        }
        if !has_room {
            return Outcome::TooSlow;
        }
        self.leases.push(lease);
        Outcome::Ok
    }

    /// Ends a lease, if it belongs to this conversation. Returns whether it did.
    pub fn release(&mut self, link: LinkId, sink_id: u16) -> bool {
        let before = self.leases.len();
        self.leases
            .retain(|lease| lease.link != link || lease.sink_id != sink_id);
        self.leases.len() != before
    }

    /// Ends leases that were not extended. Returns whether there were any.
    pub fn expire(&mut self, now: f64) -> bool {
        let before = self.leases.len();
        self.leases
            .retain(|lease| now - lease.renewed < LEASE_SECONDS);
        self.leases.len() != before
    }

    pub fn targets(&self) -> Vec<Target> {
        let leases = self.leases.iter();
        leases
            .map(|lease| Target {
                address: lease.address,
                until: lease.renewed + LEASE_SECONDS,
            })
            .collect()
    }

    pub fn grant(&self, request: u32, sink_id: u16, outcome: Outcome, run_id: u32) -> Grant {
        Grant {
            request,
            stream_id: self.config.stream_id,
            sink_id,
            outcome,
            seconds: LEASE_SECONDS as u16,
            session_id: self.session_id,
            sample_rate: self.config.sample_rate,
            channels: self.config.channels,
            running: self.session_id != 0,
            run_id,
        }
    }
}
