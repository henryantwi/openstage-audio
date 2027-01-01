//! How programs tell others that they are there.

use crate::media::{MAGIC, ParseError, check_start, u16_at, u32_at, u64_at};
use crate::{VERSION, name_is_valid};
use std::net::{Ipv4Addr, SocketAddrV4};

const TYPE_ANNOUNCE: u8 = 3;
const HEADER_LEN: usize = 40;
pub const MAC_LEN: usize = 16;
pub type Mac = [u8; MAC_LEN];

/// Asks everyone who hears this to announce themselves soon.
const FLAG_ASKING: u16 = 1;
/// The program is closing.
const FLAG_LEAVING: u16 = 2;

/// Says that an OSA program is running, and where to reach it.
///
/// It can be a recording of an old one, so it is only a hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Announcement {
    pub device_id: u64,
    /// Which system code the sender uses, or 0 if it has none.
    pub key_tag: u32,
    /// Chosen at random each time the program starts.
    pub run_id: u32,
    /// Where the program can be reached.
    pub address: SocketAddrV4,
    pub asking: bool,
    pub leaving: bool,
    /// The streams it offers: bit 0 for stream 0, and so on.
    pub sources: u16,
    /// The destinations it has: bit 0 for destination 0, and so on.
    pub sinks: u16,
    /// Changes whenever anything about its connections does.
    pub revision: u32,
    /// The computer's name, for people.
    pub name: String,
}

/// A packet with a code at its end that proves who made it.
#[derive(Clone, Copy, Debug)]
pub struct Signed<'a> {
    pub content: &'a [u8],
    pub mac: &'a Mac,
}

impl Announcement {
    /// Builds the packet. `sign` gets everything before the code. Returns None if
    /// the name is not valid.
    pub fn encode(&self, sign: impl FnOnce(&[u8]) -> Mac) -> Option<Vec<u8>> {
        if !name_is_valid(&self.name) {
            return None;
        }
        let mut flags = 0;
        if self.asking {
            flags |= FLAG_ASKING;
        }
        if self.leaving {
            flags |= FLAG_LEAVING;
        }
        let mut out = start(TYPE_ANNOUNCE, HEADER_LEN);
        out.extend(self.device_id.to_be_bytes());
        out.extend(self.key_tag.to_be_bytes());
        out.extend(self.run_id.to_be_bytes());
        out.extend(self.address.ip().octets());
        out.extend(self.address.port().to_be_bytes());
        out.extend(flags.to_be_bytes());
        out.extend(self.sources.to_be_bytes());
        out.extend(self.sinks.to_be_bytes());
        out.extend(self.revision.to_be_bytes());
        debug_assert_eq!(out.len(), HEADER_LEN);
        out.extend(self.name.as_bytes());
        out.extend(sign(&out));
        Some(out)
    }

    /// Reads a packet. Whether its code is right is for the caller to check.
    pub fn parse(packet: &[u8]) -> Result<(Self, Signed<'_>), ParseError> {
        let header_len = check_start(packet, TYPE_ANNOUNCE, HEADER_LEN)?;
        let signed = split_mac(packet, header_len)?;
        let flags = u16_at(packet, 30);
        let announcement = Self {
            device_id: u64_at(packet, 8),
            key_tag: u32_at(packet, 16),
            run_id: u32_at(packet, 20),
            address: SocketAddrV4::new(Ipv4Addr::from(u32_at(packet, 24)), u16_at(packet, 28)),
            asking: flags & FLAG_ASKING != 0,
            leaving: flags & FLAG_LEAVING != 0,
            sources: u16_at(packet, 32),
            sinks: u16_at(packet, 34),
            revision: u32_at(packet, 36),
            name: read_name(&signed.content[header_len..])?,
        };
        Ok((announcement, signed))
    }
}

pub(crate) fn start(kind: u8, header_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    out.extend(MAGIC);
    out.extend([VERSION, kind]);
    out.extend((header_len as u16).to_be_bytes());
    out
}

pub(crate) fn split_mac(packet: &[u8], header_len: usize) -> Result<Signed<'_>, ParseError> {
    match packet.split_last_chunk() {
        Some((content, mac)) if content.len() >= header_len => Ok(Signed { content, mac }),
        _ => Err(ParseError::PacketSize),
    }
}

pub(crate) fn read_name(bytes: &[u8]) -> Result<String, ParseError> {
    match std::str::from_utf8(bytes) {
        Ok(name) if name_is_valid(name) => Ok(name.to_owned()),
        _ => Err(ParseError::Name),
    }
}
