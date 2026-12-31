use osa_protocol::{EncodeError, HEADER_LEN, Header, MAX_PACKET_LEN, SampleFormat};

/// Groups of 8 match how consoles arrange channels, and 6 packets carry 48.
const MAX_GROUP: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct StreamConfig {
    pub device_id: u64,
    /// Must be different each time a stream starts.
    pub session_id: u32,
    pub stream_id: u16,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames_per_packet: u16,
    pub format: SampleFormat,
}

/// Turns blocks of audio into packets.
pub struct Packetizer {
    header: Header,
    group: usize,
    buffer: [u8; MAX_PACKET_LEN],
    group_samples: Vec<i32>,
}

impl Packetizer {
    pub fn new(config: StreamConfig) -> Self {
        let frame_bytes = usize::from(config.frames_per_packet) * config.format.bytes();
        let fits = (MAX_PACKET_LEN - HEADER_LEN) / frame_bytes.max(1);
        Self {
            header: Header {
                device_id: config.device_id,
                session_id: config.session_id,
                stream_id: config.stream_id,
                sequence: 0,
                sample_rate: config.sample_rate,
                timestamp: 0,
                total_channels: config.channels,
                first_channel: 0,
                channels: 0,
                frames: config.frames_per_packet,
                format: config.format,
                resent: false,
            },
            // If nothing fits, encoding reports the error.
            group: fits.clamp(1, MAX_GROUP),
            buffer: [0; MAX_PACKET_LEN],
            group_samples: Vec::with_capacity(MAX_PACKET_LEN),
        }
    }

    /// Splits one block of interleaved audio into packets and sends each one.
    /// The block must hold exactly `frames_per_packet` frames.
    pub fn send_block(
        &mut self,
        block: &[i32],
        mut send: impl FnMut(&[u8]),
    ) -> Result<(), EncodeError> {
        let total = usize::from(self.header.total_channels);
        if block.len() != total * usize::from(self.header.frames) {
            return Err(EncodeError::SampleCount);
        }
        for first in (0..total).step_by(self.group) {
            let count = self.group.min(total - first);
            self.group_samples.clear();
            for frame in block.chunks_exact(total) {
                self.group_samples
                    .extend_from_slice(&frame[first..first + count]);
            }
            self.header.first_channel = first as u16;
            self.header.channels = count as u16;
            let length = self.header.encode(&self.group_samples, &mut self.buffer)?;
            send(&self.buffer[..length]);
            self.header.sequence = self.header.sequence.wrapping_add(1);
        }
        self.header.timestamp += u64::from(self.header.frames);
        Ok(())
    }

    /// Leaves out audio that was lost before it could be sent, so that what comes
    /// next stays in the right place.
    pub fn skip(&mut self, frames: u64) {
        self.header.timestamp += frames;
    }
}
