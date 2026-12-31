//! Asking for lost packets to be sent again.

use crate::media::{MAGIC, ParseError, check_start, u16_at, u32_at, u64_at};
use crate::{MAX_PACKET_LEN, VERSION};

pub(crate) const TYPE_RESEND: u8 = 2;
const HEADER_LEN: usize = 24;
const RANGE_LEN: usize = 8;

/// A run of consecutive sequence numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequenceRange {
    pub first: u32,
    pub count: u16,
}

/// A request to send some packets of a stream again.
#[derive(Clone, Copy, Debug)]
pub struct ResendRequest<'a> {
    pub device_id: u64,
    pub session_id: u32,
    pub stream_id: u16,
    ranges: &'a [u8],
}

impl<'a> ResendRequest<'a> {
    /// The most packets one request may ask for. Limits the work it can cause.
    pub const MAX_PACKETS: u32 = 4096;
    pub const MAX_RANGES: usize = (MAX_PACKET_LEN - HEADER_LEN) / RANGE_LEN;

    /// Writes a request into `out` and returns its length, or None if the ranges
    /// break a limit or do not fit.
    pub fn encode(
        device_id: u64,
        session_id: u32,
        stream_id: u16,
        ranges: &[SequenceRange],
        out: &mut [u8],
    ) -> Option<usize> {
        if !ranges_are_valid(ranges.iter().copied()) || ranges.len() > Self::MAX_RANGES {
            return None;
        }
        let length = HEADER_LEN + ranges.len() * RANGE_LEN;
        let out = out.get_mut(..length)?;
        out.fill(0);
        out[0..4].copy_from_slice(&MAGIC);
        out[4] = VERSION;
        out[5] = TYPE_RESEND;
        out[6..8].copy_from_slice(&(HEADER_LEN as u16).to_be_bytes());
        out[8..16].copy_from_slice(&device_id.to_be_bytes());
        out[16..20].copy_from_slice(&session_id.to_be_bytes());
        out[20..22].copy_from_slice(&stream_id.to_be_bytes());
        for (bytes, range) in out[HEADER_LEN..]
            .as_chunks_mut::<RANGE_LEN>()
            .0
            .iter_mut()
            .zip(ranges)
        {
            bytes[0..4].copy_from_slice(&range.first.to_be_bytes());
            bytes[4..6].copy_from_slice(&range.count.to_be_bytes());
        }
        Some(length)
    }

    pub fn parse(packet: &'a [u8]) -> Result<Self, ParseError> {
        let header_len = check_start(packet, TYPE_RESEND, HEADER_LEN)?;
        let request = Self {
            device_id: u64_at(packet, 8),
            session_id: u32_at(packet, 16),
            stream_id: u16_at(packet, 20),
            ranges: &packet[header_len..],
        };
        if !request.ranges.len().is_multiple_of(RANGE_LEN) || !ranges_are_valid(request.ranges()) {
            return Err(ParseError::Ranges);
        }
        Ok(request)
    }

    pub fn ranges(&self) -> impl Iterator<Item = SequenceRange> + 'a {
        self.ranges
            .as_chunks::<RANGE_LEN>()
            .0
            .iter()
            .map(|bytes| SequenceRange {
                first: u32_at(bytes, 0),
                count: u16_at(bytes, 4),
            })
    }
}

fn ranges_are_valid(ranges: impl Iterator<Item = SequenceRange>) -> bool {
    let mut total = 0;
    for range in ranges {
        if range.count == 0 {
            return false;
        }
        total += u32::from(range.count);
    }
    (1..=ResendRequest::MAX_PACKETS).contains(&total)
}
