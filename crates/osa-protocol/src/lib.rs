//! The OSA Protocol. `docs/protocol.md` is the specification.
//!
//! Nothing for audio allocates, so it can be used on time-critical threads.
//! Announcements and control messages do, since they are rare.

mod announce;
mod control;
mod media;
mod resend;
mod sequence;

pub use announce::{Announcement, MAC_LEN, Mac, Signed};
pub use control::{
    Connect, Envelope, Grant, Health, Level, LevelsOf, Message, NO_LEVEL, Outcome, Patch, Program,
    Record, SILENT, Setting, SinkRecord, SinkStatus, StreamRef,
};
pub use media::{EncodeError, Header, MediaPacket, ParseError, SampleFormat, mark_resent};
pub use resend::{ResendRequest, SequenceRange};
pub use sequence::{Arrival, SequenceTracker};

pub const VERSION: u8 = 1;
/// Size of the header this version sends.
pub const HEADER_LEN: usize = 52;
/// Largest packet that is never fragmented on standard Ethernet.
pub const MAX_PACKET_LEN: usize = 1452;
pub const MAX_CHANNELS: u16 = 1024;
/// The longest name of a computer or stream, in bytes.
pub const MAX_NAME_LEN: usize = 63;

/// Names are shown to people, so they must not hide any commands for a terminal.
pub fn name_is_valid(name: &str) -> bool {
    name.len() <= MAX_NAME_LEN && !name.chars().any(char::is_control)
}

/// The longest name of a channel, in bytes.
pub const MAX_LABEL_LEN: usize = 31;

pub fn label_is_valid(label: &str) -> bool {
    label.len() <= MAX_LABEL_LEN && name_is_valid(label)
}

/// What a received packet claims to be. Everything else about it is unchecked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketKind {
    Media,
    Resend,
    Announcement,
    Control,
}

impl PacketKind {
    pub fn of(packet: &[u8]) -> Option<Self> {
        if packet.len() < 8 || packet[0..4] != media::MAGIC || packet[4] != VERSION {
            return None;
        }
        match packet[5] {
            1 => Some(Self::Media),
            2 => Some(Self::Resend),
            3 => Some(Self::Announcement),
            4 => Some(Self::Control),
            _ => None,
        }
    }
}
