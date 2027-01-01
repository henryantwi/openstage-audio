//! Building and reading media packets.

use std::fmt;
use std::ops::RangeInclusive;

use crate::{HEADER_LEN, MAX_CHANNELS, MAX_PACKET_LEN, VERSION};

pub(crate) const MAGIC: [u8; 4] = *b"OSAP";
const TYPE_MEDIA: u8 = 1;
/// Set in byte 23, the low half of the flags.
const FLAG_RESENT: u8 = 1;
const SAMPLE_RATES: RangeInclusive<u32> = 8_000..=384_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleFormat {
    Int24,
    Int32,
}

impl SampleFormat {
    pub const fn bytes(self) -> usize {
        match self {
            Self::Int24 => 3,
            Self::Int32 => 4,
        }
    }

    const fn code(self) -> u8 {
        match self {
            Self::Int24 => 1,
            Self::Int32 => 2,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Int24),
            2 => Some(Self::Int32),
            _ => None,
        }
    }
}

/// What a media packet says about its audio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub device_id: u64,
    pub session_id: u32,
    pub stream_id: u16,
    pub sequence: u32,
    pub sample_rate: u32,
    /// Position of the first frame since the session started.
    pub timestamp: u64,
    pub total_channels: u16,
    pub first_channel: u16,
    pub channels: u16,
    pub frames: u16,
    pub format: SampleFormat,
    /// This is another copy, sent because a receiver asked for it.
    pub resent: bool,
}

/// Why a received packet was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    PacketSize,
    NotOsa,
    Version(u8),
    PacketType(u8),
    HeaderLength,
    SampleRate,
    SampleFormat(u8),
    Channels,
    Frames,
    Timestamp,
    AudioLength,
    /// A resend request asks for nothing, for too much, or is cut short.
    Ranges,
    /// A name is too long, or is not plain text.
    Name,
    /// An unknown kind of control message.
    Message(u16),
    /// A control message is cut short or contains impossible values.
    Body,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PacketSize => write!(f, "packet is too short or too long"),
            Self::NotOsa => write!(f, "not an OSA packet"),
            Self::Version(version) => write!(f, "unsupported protocol version {version}"),
            Self::PacketType(kind) => write!(f, "unsupported packet type {kind}"),
            Self::HeaderLength => write!(f, "invalid header length"),
            Self::SampleRate => write!(f, "invalid sample rate"),
            Self::SampleFormat(code) => write!(f, "unsupported sample format {code}"),
            Self::Channels => write!(f, "invalid channel range"),
            Self::Frames => write!(f, "packet has no frames"),
            Self::Timestamp => write!(f, "timestamp is out of range"),
            Self::AudioLength => write!(f, "audio does not match the header"),
            Self::Ranges => write!(f, "invalid list of packets to resend"),
            Self::Name => write!(f, "invalid name"),
            Self::Message(kind) => write!(f, "unsupported control message {kind}"),
            Self::Body => write!(f, "invalid control message"),
        }
    }
}

impl std::error::Error for ParseError {}

/// Why a packet could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    /// The header describes a packet that receivers would reject.
    Header(ParseError),
    /// The number of samples is not `channels x frames`.
    SampleCount,
    /// The output buffer is too small.
    BufferSize,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Header(err) => write!(f, "invalid header: {err}"),
            Self::SampleCount => write!(f, "sample count does not match the header"),
            Self::BufferSize => write!(f, "output buffer is too small"),
        }
    }
}

impl std::error::Error for EncodeError {}

impl Header {
    /// Checks every rule that does not depend on the packet's bytes.
    fn validate(&self) -> Result<(), ParseError> {
        let last = u32::from(self.first_channel) + u32::from(self.channels);
        if !SAMPLE_RATES.contains(&self.sample_rate) {
            Err(ParseError::SampleRate)
        } else if self.channels == 0
            || self.total_channels > MAX_CHANNELS
            || last > u32::from(self.total_channels)
        {
            Err(ParseError::Channels)
        } else if self.frames == 0 {
            Err(ParseError::Frames)
        } else if self.timestamp.checked_add(self.frames.into()).is_none() {
            Err(ParseError::Timestamp)
        } else {
            Ok(())
        }
    }

    fn audio_len(&self) -> usize {
        usize::from(self.channels) * usize::from(self.frames) * self.format.bytes()
    }

    /// Writes a packet into `out` and returns its length.
    ///
    /// Samples are interleaved and use the full 32-bit range. The 24-bit format
    /// keeps the top 24 bits, which is exact for audio that started as 24-bit.
    pub fn encode(&self, samples: &[i32], out: &mut [u8]) -> Result<usize, EncodeError> {
        self.validate().map_err(EncodeError::Header)?;
        let length = HEADER_LEN + self.audio_len();
        if length > MAX_PACKET_LEN {
            return Err(EncodeError::Header(ParseError::PacketSize));
        }
        if samples.len() != usize::from(self.channels) * usize::from(self.frames) {
            return Err(EncodeError::SampleCount);
        }
        let out = out.get_mut(..length).ok_or(EncodeError::BufferSize)?;
        let (header, audio) = out.split_at_mut(HEADER_LEN);

        header.fill(0);
        header[0..4].copy_from_slice(&MAGIC);
        header[4] = VERSION;
        header[5] = TYPE_MEDIA;
        header[6..8].copy_from_slice(&(HEADER_LEN as u16).to_be_bytes());
        header[8..16].copy_from_slice(&self.device_id.to_be_bytes());
        header[16..20].copy_from_slice(&self.session_id.to_be_bytes());
        header[20..22].copy_from_slice(&self.stream_id.to_be_bytes());
        header[23] = if self.resent { FLAG_RESENT } else { 0 };
        header[24..28].copy_from_slice(&self.sequence.to_be_bytes());
        header[28..32].copy_from_slice(&self.sample_rate.to_be_bytes());
        header[32..40].copy_from_slice(&self.timestamp.to_be_bytes());
        header[40..42].copy_from_slice(&self.total_channels.to_be_bytes());
        header[42..44].copy_from_slice(&self.first_channel.to_be_bytes());
        header[44..46].copy_from_slice(&self.channels.to_be_bytes());
        header[46..48].copy_from_slice(&self.frames.to_be_bytes());
        header[48] = self.format.code();

        let width = self.format.bytes();
        for (bytes, sample) in audio.chunks_exact_mut(width).zip(samples) {
            bytes.copy_from_slice(&sample.to_be_bytes()[..width]);
        }
        Ok(length)
    }
}

/// Marks a finished media packet as another copy. Nothing else changes.
pub fn mark_resent(packet: &mut [u8]) {
    if let Some(flags) = packet.get_mut(23) {
        *flags |= FLAG_RESENT;
    }
}

pub(crate) fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

pub(crate) fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from(u16_at(bytes, at)) << 16 | u32::from(u16_at(bytes, at + 2))
}

pub(crate) fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from(u32_at(bytes, at)) << 32 | u64::from(u32_at(bytes, at + 4))
}

/// Checks what every packet type starts with. Returns the header length, which
/// is at least `least` and within the packet.
pub(crate) fn check_start(packet: &[u8], kind: u8, least: usize) -> Result<usize, ParseError> {
    if !(least..=MAX_PACKET_LEN).contains(&packet.len()) {
        return Err(ParseError::PacketSize);
    }
    if packet[0..4] != MAGIC {
        return Err(ParseError::NotOsa);
    }
    if packet[4] != VERSION {
        return Err(ParseError::Version(packet[4]));
    }
    if packet[5] != kind {
        return Err(ParseError::PacketType(packet[5]));
    }
    let header_len = usize::from(u16_at(packet, 6));
    if header_len < least || !header_len.is_multiple_of(4) || header_len > packet.len() {
        return Err(ParseError::HeaderLength);
    }
    Ok(header_len)
}

/// A received packet that has passed every check.
#[derive(Clone, Copy, Debug)]
pub struct MediaPacket<'a> {
    pub header: Header,
    audio: &'a [u8],
}

impl<'a> MediaPacket<'a> {
    pub fn parse(packet: &'a [u8]) -> Result<Self, ParseError> {
        let header_len = check_start(packet, TYPE_MEDIA, HEADER_LEN)?;
        let audio = &packet[header_len..];

        let header = Header {
            device_id: u64_at(packet, 8),
            session_id: u32_at(packet, 16),
            stream_id: u16_at(packet, 20),
            sequence: u32_at(packet, 24),
            sample_rate: u32_at(packet, 28),
            timestamp: u64_at(packet, 32),
            total_channels: u16_at(packet, 40),
            first_channel: u16_at(packet, 42),
            channels: u16_at(packet, 44),
            frames: u16_at(packet, 46),
            format: SampleFormat::from_code(packet[48])
                .ok_or(ParseError::SampleFormat(packet[48]))?,
            resent: packet[23] & FLAG_RESENT != 0,
        };
        header.validate()?;
        if audio.len() != header.audio_len() {
            return Err(ParseError::AudioLength);
        }
        Ok(Self { header, audio })
    }

    /// The interleaved samples, scaled to the full 32-bit range.
    pub fn samples(&self) -> impl ExactSizeIterator<Item = i32> + 'a {
        let width = self.header.format.bytes();
        self.audio.chunks_exact(width).map(move |bytes| {
            let mut sample = [0; 4];
            sample[..width].copy_from_slice(bytes);
            i32::from_be_bytes(sample)
        })
    }
}
