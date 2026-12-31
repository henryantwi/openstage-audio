use std::time::Instant;

use osa_protocol::{Arrival, Header, MediaPacket, SequenceTracker};

use crate::{Assembler, Audio};

const MAX_GAP_SECONDS: u64 = 10;
/// Keeps a bad packet from making the receiver allocate huge buffers.
const MAX_RECEIVED_CHANNELS: u16 = 256;
/// Delays are measured for this many packets: 10 minutes of 48 channels.
const MAX_DELAYS: usize = 3_600_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Accepted,
    /// A valid packet that is late, repeated or from another stream.
    Ignored,
    /// Not a valid OSA packet.
    Invalid,
    /// The sender started a new session, so this one is over.
    Restarted,
}

/// What happened to a stream's packets.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Report {
    pub received: u64,
    pub missing: u64,
    pub out_of_order: u64,
    /// Sent again by request, and not received before.
    pub resent: u64,
    pub duplicates: u64,
    /// Arrived, but after their audio had already been passed on.
    pub too_late: u64,
    pub invalid: u64,
    pub other_streams: u64,
    pub skipped_frames: u64,
    /// Extra delay compared with the fastest packet, in milliseconds.
    pub delay_median_ms: f64,
    pub delay_99_ms: f64,
    pub delay_max_ms: f64,
}

struct Stream {
    info: Header,
    assembler: Assembler,
    tracker: SequenceTracker,
}

/// Receives one stream: the first valid one it sees.
#[derive(Default)]
pub struct StreamReceiver {
    stream: Option<Stream>,
    counts: Report,
    first_arrival: Option<(Instant, u64)>,
    delays: Vec<i64>,
}

impl StreamReceiver {
    /// How long audio is held back to wait for late packets.
    pub const WINDOW_SECONDS: f64 = 0.2;

    pub fn new() -> Self {
        Self::default()
    }

    /// The first packet's header, once a stream has started.
    pub fn info(&self) -> Option<&Header> {
        self.stream.as_ref().map(|stream| &stream.info)
    }

    /// Handles one datagram. Audio that is ready goes to `out`, in order.
    pub fn handle(&mut self, datagram: &[u8], now: Instant, out: impl FnMut(Audio)) -> Outcome {
        let Ok(packet) = MediaPacket::parse(datagram) else {
            self.counts.invalid += 1;
            return Outcome::Invalid;
        };
        let header = packet.header;
        if header.total_channels > MAX_RECEIVED_CHANNELS {
            self.counts.invalid += 1;
            return Outcome::Invalid;
        }

        let stream = self.stream.get_or_insert_with(|| Stream {
            info: header,
            tracker: SequenceTracker::new(),
            // Start with the next instant, because some of this one's packets
            // may have gone by before we started listening.
            assembler: Assembler::new(
                header.total_channels.into(),
                (f64::from(header.sample_rate) * Self::WINDOW_SECONDS) as usize,
                u64::from(header.sample_rate) * MAX_GAP_SECONDS,
                header.timestamp + u64::from(header.frames),
            ),
        });
        let info = &stream.info;
        if (header.device_id, header.stream_id) != (info.device_id, info.stream_id) {
            self.counts.other_streams += 1;
            return Outcome::Ignored;
        }
        if header.session_id != info.session_id {
            return Outcome::Restarted;
        }
        if (header.sample_rate, header.total_channels, header.format)
            != (info.sample_rate, info.total_channels, info.format)
        {
            self.counts.invalid += 1;
            return Outcome::Invalid;
        }

        match stream.tracker.track(header.session_id, header.sequence) {
            Arrival::Late if header.resent => self.counts.resent += 1,
            Arrival::Late => self.counts.out_of_order += 1,
            Arrival::Duplicate => {
                self.counts.duplicates += 1;
                return Outcome::Ignored;
            }
            Arrival::TooOld | Arrival::OldSession => {
                self.counts.too_late += 1;
                return Outcome::Ignored;
            }
            Arrival::NewSession | Arrival::Next | Arrival::AfterGap(_) => {}
        }
        let started_before = header.timestamp < info.timestamp + u64::from(info.frames);
        let rate = header.sample_rate;
        let usable = stream.assembler.insert(&packet, out);
        // A resent packet says how fast repairs are, not how fast the network is.
        if !header.resent {
            self.note_delay(now, header.timestamp, rate);
        }
        if !usable && !started_before {
            self.counts.too_late += 1;
        }
        if usable {
            Outcome::Accepted
        } else {
            Outcome::Ignored
        }
    }

    /// Passes on the audio still waiting in the window.
    pub fn finish(&mut self, out: impl FnMut(Audio)) {
        if let Some(stream) = &mut self.stream {
            stream.assembler.finish(out);
        }
    }

    pub fn report(&self) -> Report {
        let mut report = self.counts;
        if let Some(stream) = &self.stream {
            report.received = stream.tracker.received();
            report.missing = stream.tracker.missing();
            report.skipped_frames = stream.assembler.skipped_frames();
        }
        let mut delays = self.delays.clone();
        delays.sort_unstable();
        if let (Some(&fastest), Some(&slowest)) = (delays.first(), delays.last()) {
            let extra = |delay: i64| (delay - fastest) as f64 / 1000.0;
            report.delay_median_ms = extra(delays[delays.len() / 2]);
            report.delay_99_ms = extra(delays[delays.len() * 99 / 100]);
            report.delay_max_ms = extra(slowest);
        }
        report
    }

    /// Notes how late a packet is, in microseconds, compared with the first one.
    fn note_delay(&mut self, now: Instant, timestamp: u64, rate: u32) {
        let (start, first) = *self.first_arrival.get_or_insert((now, timestamp));
        let elapsed = now.duration_since(start).as_micros() as i64;
        let frames = timestamp.wrapping_sub(first) as i64;
        let expected = (i128::from(frames) * 1_000_000 / i128::from(rate)) as i64;
        if self.delays.len() < MAX_DELAYS {
            self.delays.push(elapsed - expected);
        }
    }
}
