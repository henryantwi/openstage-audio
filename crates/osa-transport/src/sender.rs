use osa_protocol::EncodeError;

use crate::{Packetizer, ResendQueue, Resender, StreamConfig};

/// Packets that may always be sent again after a block. With one packet per block,
/// repairs would otherwise take as long as the dropout did, and leave no time to
/// ask twice. That is still less than the new audio of 48 channels.
const MIN_RESEND: usize = 4;

/// The sending side of a stream: new audio, and lost packets that receivers ask
/// for again. It does no networking itself.
pub struct StreamSender {
    packetizer: Packetizer,
    resender: Resender,
    next_sequence: u32,
    /// Packets in the last block.
    fresh: usize,
}

impl StreamSender {
    pub fn new(config: StreamConfig) -> Self {
        Self {
            packetizer: Packetizer::new(config),
            resender: Resender::new(&config),
            next_sequence: 0,
            fresh: 0,
        }
    }

    /// Sends one block of interleaved audio, exactly `frames_per_packet` long.
    pub fn send_block(
        &mut self,
        block: &[i32],
        mut send: impl FnMut(&[u8]),
    ) -> Result<(), EncodeError> {
        self.fresh = 0;
        self.packetizer.send_block(block, |packet| {
            send(packet);
            self.resender.store(self.next_sequence, packet);
            self.next_sequence = self.next_sequence.wrapping_add(1);
            self.fresh += 1;
        })
    }

    /// Leaves out audio that was lost before it could be sent, so that what comes
    /// next stays in the right place.
    pub fn skip(&mut self, frames: u64) {
        self.packetizer.skip(frames);
    }

    /// Takes a datagram from a receiver. Returns false if it is not a valid
    /// request for this stream.
    pub fn request(&self, receiver: &mut ResendQueue, datagram: &[u8]) -> bool {
        self.resender.request(receiver, datagram)
    }

    /// Sends some of the packets that one receiver asked for. Call this after
    /// each block, unless running late. Returns how many were sent.
    pub fn resend(&mut self, receiver: &mut ResendQueue, send: impl FnMut(&[u8])) -> usize {
        // Faster than the audio itself, to catch up after a dropout.
        let limit = (self.fresh * 3 / 2).max(MIN_RESEND);
        self.resender.resend(receiver, limit, send)
    }
}
