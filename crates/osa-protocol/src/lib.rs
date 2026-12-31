//! The OSA Protocol. `docs/protocol.md` is the specification.
//!
//! Nothing here allocates, so it can be used on time-critical threads.

mod media;
mod resend;
mod sequence;

pub use media::{EncodeError, Header, MediaPacket, ParseError, SampleFormat, mark_resent};
pub use resend::{ResendRequest, SequenceRange};
pub use sequence::{Arrival, SequenceTracker};

pub const VERSION: u8 = 1;
/// Size of the header this version sends.
pub const HEADER_LEN: usize = 52;
/// Largest packet that is never fragmented on standard Ethernet.
pub const MAX_PACKET_LEN: usize = 1452;
pub const MAX_CHANNELS: u16 = 1024;
