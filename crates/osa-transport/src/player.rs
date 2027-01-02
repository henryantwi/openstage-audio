//! Plays a stream live, at the speed of the sender's clock.
//!
//! No two clocks run at exactly the same speed, so a receiver that plays at its own
//! speed slowly runs out of audio or falls behind. This player measures the
//! sender's clock and tells its caller how fast to ask for audio, so samples are
//! never altered or resampled.
//!
//! The caller passes in the time, which lets tests simulate hours in seconds.
//! After `new`, nothing here allocates, locks or does I/O.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use osa_protocol::{Arrival, MediaPacket, SequenceTracker};

use crate::Controls;

/// Frames the buffer can hold. Also limits the longest usable delay.
const CAPACITY: usize = 1 << 15;
/// The stream counts as stopped after this many seconds without a packet.
pub(crate) const STREAM_TIMEOUT: f64 = 2.0;
/// The clock is compared once per window, using its fastest packet.
const WINDOW_SECONDS: f64 = 1.0;
/// How strongly to react to a timing error, and to one that persists. The second
/// is the first squared over four, which settles as fast as possible without
/// swinging back and forth: within 10% of the right speed in under 3 minutes.
const PROPORTIONAL: f64 = 0.05;
const INTEGRAL: f64 = 0.000625;
/// Real audio clocks differ by far less than this (0.1%).
const MAX_CORRECTION: f64 = 0.001;
/// Playing this many seconds later than intended is worth a jump to fix.
const MAX_EXCESS: f64 = 0.05;

/// Live counters, readable from any thread.
#[derive(Default)]
pub struct PlayerStats {
    pub playing: AtomicBool,
    pub channels: AtomicU64,
    pub received: AtomicU64,
    pub lost: AtomicU64,
    /// Packets that arrived after their audio should have been played.
    pub late: AtomicU64,
    /// Not OSA packets, or in a format the player cannot play.
    pub rejected: AtomicU64,
    pub played_frames: AtomicU64,
    /// Frames played with at least one channel missing.
    pub silent_frames: AtomicU64,
    /// Times playback had to jump because the timing changed suddenly.
    pub jumps: AtomicU64,
    /// Sender's clock speed compared with ours, in parts per billion.
    pub clock_ppb: AtomicI64,
}

struct Live {
    source: (u64, u16),
    session: u32,
    first_timestamp: u64,
    /// How many channels of the stream are stored.
    channels: usize,
    tracker: SequenceTracker,
    last_packet: f64,
    /// Position after the newest frame received.
    end: i64,
    /// Local time at which the fastest packets arrive, less their position.
    offset: f64,
    window_start: f64,
    window_offset: f64,
    bad_windows: u32,
    /// Next position to play, once playback has been lined up.
    position: Option<i64>,
    /// What comes before this was played already, before the delay grew.
    played_until: i64,
    integral: f64,
    speed: f64,
    /// Missing frames at the end of what we have. They only count as silence if
    /// the stream goes on.
    pending_silence: u64,
}

pub struct Player {
    /// The most channels of a stream that are stored, and how many are played.
    channels: usize,
    outputs: usize,
    rate: f64,
    controls: Arc<Controls>,
    delay: f64,
    samples: Vec<i32>,
    /// The position each stored sample belongs to, so old audio is never replayed.
    tags: Vec<u32>,
    live: Option<Live>,
    stats: Arc<PlayerStats>,
}

impl Player {
    /// Plays up to `channels` channels, `delay` seconds after the fastest packets.
    pub fn new(channels: usize, sample_rate: u32, delay: f64) -> Self {
        let delay = Duration::from_secs_f64(delay);
        let controls = Arc::new(Controls::new(channels, delay));
        Self::with_controls(channels, sample_rate, controls)
    }

    /// Plays what `controls` say. They can choose from the first `channels` channels of
    /// a stream.
    pub fn with_controls(channels: usize, sample_rate: u32, controls: Arc<Controls>) -> Self {
        let rate = f64::from(sample_rate);
        Self {
            channels,
            outputs: controls.channels(),
            rate,
            delay: usable_delay(&controls, rate),
            controls,
            samples: vec![0; CAPACITY * channels],
            tags: vec![u32::MAX; CAPACITY * channels],
            live: None,
            stats: Arc::default(),
        }
    }

    pub fn stats(&self) -> Arc<PlayerStats> {
        Arc::clone(&self.stats)
    }

    /// How fast to ask for audio, compared with the local clock. Close to 1.
    pub fn speed(&self) -> f64 {
        self.live.as_ref().map_or(1.0, |live| live.speed)
    }

    /// Forgets the stream, so that another one can start at once.
    pub fn forget(&mut self) {
        self.live = None;
        self.stats.playing.store(false, Relaxed);
    }

    /// Stores a datagram that arrived at `arrival` seconds.
    pub fn receive(&mut self, datagram: &[u8], arrival: f64) {
        let packet = match MediaPacket::parse(datagram) {
            Ok(packet) if f64::from(packet.header.sample_rate) == self.rate => packet,
            _ => {
                self.stats.rejected.fetch_add(1, Relaxed);
                return;
            }
        };
        let header = packet.header;
        let source = (header.device_id, header.stream_id);
        if self.live.as_ref().is_some_and(|live| live.source != source) {
            return; // another stream, while one is already playing
        }
        if self
            .live
            .as_ref()
            .is_none_or(|live| live.session != header.session_id)
        {
            // A delayed packet from the session before must not restart it.
            let tracker = match &self.live {
                Some(live) => live.tracker.clone(),
                None => SequenceTracker::new(),
            };
            if tracker.clone().track(header.session_id, header.sequence) == Arrival::OldSession {
                return;
            }
            self.tags.fill(u32::MAX);
            self.live = Some(Live {
                source,
                session: header.session_id,
                first_timestamp: header.timestamp,
                channels: usize::from(header.total_channels).min(self.channels),
                tracker,
                last_packet: arrival,
                end: 0,
                offset: arrival,
                window_start: arrival,
                window_offset: f64::INFINITY,
                bad_windows: 0,
                position: None,
                played_until: 0,
                integral: 0.0,
                speed: 1.0,
                pending_silence: 0,
            });
            self.stats.playing.store(true, Relaxed);
            let channels = u64::from(header.total_channels);
            self.stats.channels.store(channels, Relaxed);
        }
        let Some(live) = &mut self.live else { return };

        let lost_before = live.tracker.missing();
        let usable = live
            .tracker
            .track(header.session_id, header.sequence)
            .is_usable();
        let lost = live.tracker.missing();
        if lost >= lost_before {
            self.stats.lost.fetch_add(lost - lost_before, Relaxed);
        } else {
            self.stats.lost.fetch_sub(lost_before - lost, Relaxed);
        }
        if !usable {
            return;
        }
        self.stats.received.fetch_add(1, Relaxed);
        live.last_packet = arrival;

        let start = header.timestamp.wrapping_sub(live.first_timestamp) as i64;
        let end = start + i64::from(header.frames);
        let offset = arrival - start as f64 / self.rate;
        live.window_offset = live.window_offset.min(offset);
        if live.position.is_none() {
            live.offset = live.offset.min(offset);
        }
        if end > live.end {
            live.end = end;
            let silence = std::mem::take(&mut live.pending_silence);
            self.stats.silent_frames.fetch_add(silence, Relaxed);
        }

        let next = live.position.unwrap_or(start);
        if end <= next {
            self.stats.late.fetch_add(1, Relaxed);
            return;
        }
        if end - next > CAPACITY as i64 {
            return; // too far ahead to store; the clock check will jump there
        }
        let first = usize::from(header.first_channel);
        let count = usize::from(header.channels);
        let mut samples = packet.samples();
        for position in start..end {
            let at = position.rem_euclid(CAPACITY as i64) as usize * self.channels;
            for channel in first..first + count {
                let Some(sample) = samples.next() else { return };
                if channel < self.channels && position >= next {
                    self.samples[at + channel] = sample;
                    self.tags[at + channel] = position as u32;
                }
            }
        }
    }

    /// Fills `out` with interleaved audio to be played at `now` seconds.
    pub fn render(&mut self, now: f64, out: &mut [i32]) {
        out.fill(0);
        if self
            .live
            .as_ref()
            .is_some_and(|l| now - l.last_packet > STREAM_TIMEOUT)
        {
            self.live = None;
            self.stats.playing.store(false, Relaxed);
        }
        let Some(live) = &mut self.live else { return };

        let delay = usable_delay(&self.controls, self.rate);
        if delay != self.delay {
            self.delay = delay;
            live.bad_windows = 0;
            live.played_until = live.played_until.max(live.position.take().unwrap_or(0));
        }
        if now - live.window_start >= WINDOW_SECONDS {
            follow_clock(live, now, self.rate, self.delay, &self.stats);
        }
        let start = *live
            .position
            .get_or_insert_with(|| ((now - live.offset - self.delay) * self.rate).round() as i64);
        let mut position = start;
        let mut silent = 0;
        // Of channels that the stream does not have, there is nothing to miss.
        let source_of = |output| self.controls.source_of(output);
        let source_of = |output| source_of(output).filter(|&source| source < live.channels);
        for frame in out.chunks_exact_mut(self.outputs) {
            let at = position.rem_euclid(CAPACITY as i64) as usize * self.channels;
            let mut complete = true;
            for (output, sample) in frame.iter_mut().enumerate() {
                let Some(channel) = source_of(output) else {
                    continue;
                };
                if self.tags[at + channel] == position as u32 && position >= 0 {
                    *sample = self.samples[at + channel];
                } else {
                    complete = false;
                }
            }
            if position < live.played_until {
                // Silence sounds better than hearing the same again.
                frame.fill(0);
            } else if !complete && position >= live.end {
                live.pending_silence += 1;
            } else if !complete && position >= 0 {
                silent += 1;
            }
            position += 1;
        }
        live.position = Some(position);
        self.stats.silent_frames.fetch_add(silent, Relaxed);
        let played = (position.max(0) - start.max(0)) as u64;
        self.stats.played_frames.fetch_add(played, Relaxed);
    }
}

fn usable_delay(controls: &Controls, rate: f64) -> f64 {
    let delay = controls.delay().as_secs_f64();
    delay.clamp(0.001, CAPACITY as f64 * 0.75 / rate)
}

/// Compares playback with the sender's clock and adjusts the speed.
///
/// Only the fastest packet of each window counts, because network delays can
/// make packets late but never early.
fn follow_clock(live: &mut Live, now: f64, rate: f64, delay: f64, stats: &PlayerStats) {
    live.window_start = now;
    let fastest = std::mem::replace(&mut live.window_offset, f64::INFINITY);
    let Some(position) = live.position else {
        return;
    };
    if !fastest.is_finite() {
        return; // nothing arrived, so keep the current speed
    }
    // Positive when playing later than intended.
    let error = (now - position as f64 / rate) - (fastest + delay);
    if error < -delay / 2.0 || error > MAX_EXCESS {
        // One slow second can be a passing network problem, but two are not.
        live.bad_windows += 1;
        if live.bad_windows >= 2 {
            live.bad_windows = 0;
            live.offset = fastest;
            live.position = None;
            // If it jumps back, silence sounds better than hearing the same again.
            live.played_until = live.played_until.max(position.min(live.end));
            stats.jumps.fetch_add(1, Relaxed);
        }
        return;
    }
    live.bad_windows = 0;
    live.offset = fastest;
    let limit = |value: f64| value.clamp(-MAX_CORRECTION, MAX_CORRECTION);
    live.integral = limit(live.integral + INTEGRAL * error);
    live.speed = 1.0 + limit(PROPORTIONAL * error + live.integral);
    stats.clock_ppb.store((live.integral * 1e9) as i64, Relaxed);
}
