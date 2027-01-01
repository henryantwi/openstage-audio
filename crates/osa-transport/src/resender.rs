//! Keeps recent packets, and sends them again when a receiver asks.

use std::collections::VecDeque;

use osa_protocol::{MAX_PACKET_LEN, ResendRequest, SequenceTracker, mark_resent};

use crate::StreamConfig;

/// Receivers cannot use anything older than this.
const HISTORY: usize = SequenceTracker::WINDOW as usize;
/// Each new packet allows this much resending, so that a bad network is not
/// flooded: a quarter more traffic at most, over time.
const CREDIT_PER_PACKET: f64 = 0.25;
/// Credit saved up for a dropout: 330 ms of 48 channels.
const MAX_CREDIT: f64 = 2000.0;

struct Slot {
    sequence: u32,
    length: usize,
    bytes: [u8; MAX_PACKET_LEN],
}

/// What one receiver has asked for. Each receiver has its own, so that one with a
/// bad network takes nothing away from the others.
pub struct ResendQueue {
    queue: VecDeque<u32>,
    /// The sequence number that waits in the queue, for each place in the history.
    queued: Vec<Option<u32>>,
    credit: f64,
    /// How many packets had been stored when the credit was last counted.
    counted: u64,
}

impl Default for ResendQueue {
    fn default() -> Self {
        Self {
            queue: VecDeque::with_capacity(HISTORY),
            queued: vec![None; HISTORY],
            credit: MAX_CREDIT,
            counted: 0,
        }
    }
}

pub struct Resender {
    ids: (u64, u32, u16),
    history: Vec<Slot>,
    /// The next sequence number to be stored.
    next: u32,
    stored: u64,
}

impl Resender {
    pub fn new(config: &StreamConfig) -> Self {
        let empty = || Slot {
            sequence: 0,
            length: 0,
            bytes: [0; MAX_PACKET_LEN],
        };
        Self {
            ids: (config.device_id, config.session_id, config.stream_id),
            history: std::iter::repeat_with(empty).take(HISTORY).collect(),
            next: 0,
            stored: 0,
        }
    }

    /// Keeps a copy of a packet that has just been sent for the first time.
    /// Every packet of the stream must be stored, in order.
    pub fn store(&mut self, sequence: u32, packet: &[u8]) {
        let slot = &mut self.history[sequence as usize % HISTORY];
        slot.sequence = sequence;
        slot.length = packet.len();
        slot.bytes[..packet.len()].copy_from_slice(packet);
        self.next = sequence.wrapping_add(1);
        self.stored += 1;
    }

    /// Queues the packets a receiver asks for. Returns false if the datagram is
    /// not a valid request for this stream.
    pub fn request(&self, receiver: &mut ResendQueue, datagram: &[u8]) -> bool {
        let Ok(request) = ResendRequest::parse(datagram) else {
            return false;
        };
        if (request.device_id, request.session_id, request.stream_id) != self.ids {
            return false;
        }
        for range in request.ranges() {
            for n in 0..range.count.into() {
                let sequence = range.first.wrapping_add(n);
                let age = self.next.wrapping_sub(sequence);
                let queued = &mut receiver.queued[sequence as usize % HISTORY];
                let kept = self.stored.min(HISTORY as u64) as u32;
                if (1..=kept).contains(&age) && *queued != Some(sequence) {
                    *queued = Some(sequence);
                    receiver.queue.push_back(sequence);
                }
            }
        }
        true
    }

    /// Sends up to `limit` packets that a receiver asked for. Returns how many.
    pub fn resend(
        &mut self,
        receiver: &mut ResendQueue,
        limit: usize,
        mut send: impl FnMut(&[u8]),
    ) -> usize {
        let fresh = (self.stored - receiver.counted) as f64;
        receiver.credit = (receiver.credit + fresh * CREDIT_PER_PACKET).min(MAX_CREDIT);
        receiver.counted = self.stored;
        let mut sent = 0;
        while sent < limit {
            let Some(sequence) = receiver.queue.pop_front() else {
                break;
            };
            let place = sequence as usize % HISTORY;
            if receiver.queued[place] != Some(sequence) {
                continue; // a newer packet took its place while it waited
            }
            receiver.queued[place] = None;
            let slot = &mut self.history[place];
            if slot.sequence != sequence {
                continue; // overwritten while it waited
            }
            if receiver.credit < 1.0 {
                // Forget the rest too. Receivers ask again for what they still
                // need, which is better than sending what is out of date.
                receiver.queue.clear();
                receiver.queued.fill(None);
                break;
            }
            receiver.credit -= 1.0;
            mark_resent(&mut slot.bytes[..slot.length]);
            send(&slot.bytes[..slot.length]);
            sent += 1;
        }
        sent
    }
}
