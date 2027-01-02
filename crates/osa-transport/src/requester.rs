//! Notices lost packets and asks the sender for them again.
//!
//! Like the player, this gets the time from its caller, so that tests can
//! simulate it. After `new`, nothing here allocates.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use osa_protocol::{Header, MAX_PACKET_LEN, MediaPacket, ResendRequest, SequenceRange};

use crate::StreamReceiver;
use crate::player::STREAM_TIMEOUT;

/// A gap may only be packets that overtook each other, so wait a moment first.
const PATIENCE: f64 = 0.002;
/// Time to wait for an answer: at first, and the limits once it is measured.
const FIRST_INTERVAL: f64 = 0.02;
const INTERVALS: (f64, f64) = (0.005, 0.1);
/// More ranges than this wait for the next request.
const MAX_RANGES: usize = 64;
/// The fastest packet is found over the last one to two of these.
const WINDOW_SECONDS: f64 = 1.0;

/// While answers keep coming at least this often, the sender is still working
/// through earlier requests.
const ANSWER_GAP: f64 = 0.005;

/// Each repeated request for the same packet waits this much longer.
const BACK_OFF: f64 = 1.5;

/// Asking adds traffic, which hurts if the network is already full. So stop for a
/// while when, over at least this many seconds and packets, fewer than half came
/// in time. Each pause in a row is twice as long as the one before.
const TRIAL_SECONDS: f64 = 1.0;
const TRIAL_PACKETS: u32 = 300;
const PAUSES: (f64, f64) = (2.0, 30.0);
/// After this many seconds without a pause, the next one is short again.
const FORGET_PAUSES: f64 = 60.0;

/// Live counters, readable from any thread.
#[derive(Default)]
pub struct RequesterStats {
    /// Lost packets asked for, each counted once.
    pub asked: AtomicU64,
    /// Asked for, and arrived in time to be played.
    pub recovered: AtomicU64,
    /// Whether asking is paused because it was not helping.
    pub paused: AtomicBool,
    /// Whether nothing at all came back in time lately.
    pub unanswered: AtomicBool,
}

struct Missing {
    sequence: u32,
    /// When its audio is played, after which it is useless.
    due: f64,
    next_ask: f64,
    first_ask: f64,
    last_ask: f64,
    asks: i32,
}

impl Missing {
    /// Whether it was last asked for after the given request.
    fn is_behind(&self, (time, sequence): (f64, u32)) -> bool {
        self.last_ask > time || self.last_ask == time && distance(self.sequence, sequence) > 0
    }
}

struct Stream {
    ids: (u64, u16),
    session: u32,
    previous_session: Option<u32>,
    last_packet: f64,
    newest: u32,
    newest_timestamp: u64,
    /// Lowest arrival time less timestamp, in this window and the last one.
    fastest: [f64; 2],
    window_start: f64,
}

/// Decides until when a missing packet is useful.
#[derive(Clone, Copy)]
enum Deadline {
    /// The player plays this many seconds behind the fastest packets, and only
    /// at this sample rate.
    Player { delay: f64, sample_rate: u32 },
    /// `StreamReceiver` waits this many seconds behind the newest audio.
    Receiver(f64),
}

pub struct Requester {
    deadline: Deadline,
    stream: Option<Stream>,
    /// Oldest first, which is also the order in which they are due.
    missing: VecDeque<Missing>,
    /// No packet needs asking for before this.
    wake: f64,
    /// Smoothed time until an answer arrives, and how much it varies.
    round_trip: Option<(f64, f64)>,
    shortest_round_trip: f64,
    /// When the last answer came, and the latest request it can belong to, as
    /// the time it was sent and the sequence number.
    last_answer: f64,
    answered: (f64, u32),
    last_first_ask: f64,
    trial: Trial,
    paused_until: f64,
    next_pause: f64,
    stats: Arc<RequesterStats>,
}

#[derive(Default)]
struct Trial {
    start: f64,
    recovered: u32,
    useless: u32,
}

/// Whether sequence number `a` comes after `b`, and by how much.
fn distance(a: u32, b: u32) -> i32 {
    a.wrapping_sub(b) as i32
}

impl Requester {
    /// The most missing packets to follow at once.
    const CAPACITY: usize = ResendRequest::MAX_PACKETS as usize;

    /// For use with a `Player` that needs audio `delay` seconds after the
    /// fastest packets, and ignores streams with another sample rate.
    pub fn for_player(delay: f64, sample_rate: u32) -> Self {
        Self::new(Deadline::Player { delay, sample_rate })
    }

    /// Follows a player whose delay has changed.
    pub fn set_delay(&mut self, new: f64) {
        if let Deadline::Player { delay, .. } = &mut self.deadline {
            *delay = new;
        }
    }

    /// For use with a `StreamReceiver`.
    pub fn for_receiver() -> Self {
        Self::new(Deadline::Receiver(StreamReceiver::WINDOW_SECONDS))
    }

    fn new(deadline: Deadline) -> Self {
        Self {
            deadline,
            stream: None,
            missing: VecDeque::with_capacity(Self::CAPACITY),
            wake: f64::INFINITY,
            round_trip: None,
            shortest_round_trip: 0.0,
            last_answer: f64::NEG_INFINITY,
            answered: (f64::NEG_INFINITY, 0),
            last_first_ask: f64::NEG_INFINITY,
            trial: Trial::default(),
            paused_until: f64::NEG_INFINITY,
            next_pause: PAUSES.0,
            stats: Arc::default(),
        }
    }

    pub fn stats(&self) -> Arc<RequesterStats> {
        Arc::clone(&self.stats)
    }

    /// Forgets the stream, so that another one can be followed at once.
    pub fn forget(&mut self) {
        self.stream = None;
        self.missing.clear();
    }

    /// Notes a datagram that arrived at `now`. Returns whether it belongs to the
    /// stream being followed, whose sender is the one to ask.
    pub fn receive(&mut self, datagram: &[u8], now: f64) -> bool {
        let Ok(MediaPacket { header, .. }) = MediaPacket::parse(datagram) else {
            return false;
        };
        if let Deadline::Player { sample_rate, .. } = self.deadline
            && sample_rate != header.sample_rate
        {
            return false;
        }
        let offset = now - header.timestamp as f64 / f64::from(header.sample_rate);
        let ids = (header.device_id, header.stream_id);
        let silent = |stream: &Stream| now - stream.last_packet > STREAM_TIMEOUT;
        if self.stream.as_ref().is_some_and(silent) {
            self.stream = None;
        }

        let previous_session = match &self.stream {
            Some(stream) if stream.ids != ids => return false,
            Some(stream) if stream.previous_session == Some(header.session_id) => return false,
            Some(stream) if stream.session != header.session_id => Some(stream.session),
            Some(_) => {
                self.follow(&header, offset, now);
                return true;
            }
            None => None,
        };
        self.missing.clear();
        self.stream = Some(Stream {
            ids,
            session: header.session_id,
            previous_session,
            last_packet: now,
            newest: header.sequence,
            newest_timestamp: header.timestamp,
            fastest: [offset; 2],
            window_start: now,
        });
        true
    }

    fn follow(&mut self, header: &Header, offset: f64, now: f64) {
        let Some(stream) = &mut self.stream else {
            return;
        };
        stream.last_packet = now;
        if now - stream.window_start >= WINDOW_SECONDS {
            stream.window_start = now;
            stream.fastest = [offset, stream.fastest[0]];
        }
        stream.fastest[0] = stream.fastest[0].min(offset);

        let ahead = distance(header.sequence, stream.newest);
        if ahead <= 0 {
            self.arrived_late(header, now);
            return;
        }
        // Packets are evenly spread in time, so the ones around a gap tell when
        // each missing one is due.
        let step = (header.timestamp as f64 - stream.newest_timestamp as f64) / f64::from(ahead);
        let rate = f64::from(header.sample_rate);
        let play_offset = match self.deadline {
            Deadline::Player { delay, .. } => stream.fastest[0].min(stream.fastest[1]) + delay,
            Deadline::Receiver(window) => offset + window,
        };
        stream.newest = header.sequence;
        stream.newest_timestamp = header.timestamp;
        if now < self.paused_until {
            return;
        }
        self.stats.paused.store(false, Relaxed);
        for back in (1..ahead.min(Self::CAPACITY as i32)).rev() {
            let timestamp = header.timestamp as f64 - step * f64::from(back);
            let due = timestamp / rate + play_offset;
            if due <= now {
                continue;
            }
            if self.missing.len() == Self::CAPACITY {
                self.missing.pop_front();
            }
            self.missing.push_back(Missing {
                sequence: header.sequence.wrapping_sub(back as u32),
                due,
                next_ask: now + PATIENCE,
                first_ask: 0.0,
                last_ask: 0.0,
                asks: 0,
            });
            self.wake = self.wake.min(now + PATIENCE);
        }
    }

    fn arrived_late(&mut self, header: &Header, now: f64) {
        let place = self
            .missing
            .binary_search_by(|missing| distance(missing.sequence, header.sequence).cmp(&0));
        let Some(missing) = place.ok().and_then(|index| self.missing.remove(index)) else {
            return;
        };
        if !header.resent || missing.asks == 0 {
            return; // only slow, not lost
        }
        // If it was asked for several times, this is probably the answer to the
        // last request, unless no answer has ever been that quick. Counting from
        // the first would make us too patient after every dropout that also lost
        // requests, and leave too few tries for the next one.
        self.last_answer = now;
        if missing.is_behind(self.answered) {
            self.answered = (missing.last_ask, missing.sequence);
        }
        let since_last = now - missing.last_ask;
        let sample = if self.round_trip.is_some() && since_last >= self.shortest_round_trip {
            since_last
        } else {
            now - missing.first_ask
        };
        self.round_trip = Some(match self.round_trip {
            None => {
                self.shortest_round_trip = sample;
                (sample, sample / 2.0)
            }
            Some((mean, spread)) => (
                mean + (sample - mean) / 8.0,
                spread + ((sample - mean).abs() - spread) / 4.0,
            ),
        });
        self.shortest_round_trip = self.shortest_round_trip.min(sample);
        if now < missing.due {
            self.stats.unanswered.store(false, Relaxed);
            self.stats.recovered.fetch_add(1, Relaxed);
            self.trial.recovered += 1;
        } else {
            self.trial.useless += 1;
        }
    }

    /// Sends a request if any packets need asking for. Call this after every
    /// packet, and now and then when there are none.
    pub fn poll(&mut self, now: f64, mut send: impl FnMut(&[u8])) {
        while self.missing.front().is_some_and(|m| m.due <= now) {
            if self.missing.pop_front().is_some_and(|m| m.asks > 0) {
                self.trial.useless += 1;
            }
        }
        self.judge(now);
        let Some(stream) = &self.stream else { return };
        if now < self.wake {
            return;
        }

        let interval = self
            .round_trip
            .map_or(FIRST_INTERVAL, |(mean, spread)| mean + 4.0 * spread)
            .clamp(INTERVALS.0, INTERVALS.1);
        let mut ranges = [SequenceRange { first: 0, count: 0 }; MAX_RANGES];
        let mut used = 0;
        self.wake = f64::INFINITY;
        // An answer that cannot arrive in time would only hold up the others.
        // Half the round trip leaves room for error.
        let hopeless = now + self.shortest_round_trip / 2.0;
        for missing in &mut self.missing {
            if missing.due <= hopeless {
                continue; // an earlier answer may still arrive
            }
            // Senders answer in order. So if answers to earlier requests are still
            // coming, this one is not lost but waiting in line.
            let line_moves = now < self.last_answer + ANSWER_GAP;
            if missing.asks > 0 && line_moves && missing.is_behind(self.answered) {
                missing.next_ask = missing.next_ask.max(self.last_answer + ANSWER_GAP);
            }
            if missing.next_ask <= now {
                let extends = used > 0 && {
                    let last = &ranges[used - 1];
                    last.first.wrapping_add(last.count.into()) == missing.sequence
                };
                if extends {
                    ranges[used - 1].count += 1;
                } else if used < MAX_RANGES {
                    ranges[used] = SequenceRange {
                        first: missing.sequence,
                        count: 1,
                    };
                    used += 1;
                } else {
                    self.wake = now; // the rest go in the next request
                    break;
                }
                if missing.asks == 0 {
                    missing.first_ask = now;
                    self.stats.asked.fetch_add(1, Relaxed);
                    let idle = now - self.last_first_ask > TRIAL_SECONDS;
                    if idle || self.trial.recovered + self.trial.useless == 0 {
                        self.trial = Trial {
                            start: now,
                            ..Trial::default()
                        };
                    }
                    self.last_first_ask = now;
                }
                missing.last_ask = now;
                // Wait longer each time, in case the network is overloaded.
                missing.next_ask = now + interval * BACK_OFF.powi(missing.asks);
                missing.asks += 1;
            }
            self.wake = self.wake.min(missing.next_ask);
        }
        let mut packet = [0; MAX_PACKET_LEN];
        let (device, id) = stream.ids;
        let ranges = &ranges[..used];
        if let Some(length) = ResendRequest::encode(device, stream.session, id, ranges, &mut packet)
        {
            send(&packet[..length]);
        }
    }

    /// Pauses if asking has not been helping.
    fn judge(&mut self, now: f64) {
        let Trial {
            start,
            recovered,
            useless,
        } = self.trial;
        if now - start < TRIAL_SECONDS || recovered + useless < TRIAL_PACKETS {
            return;
        }
        if recovered < useless {
            self.missing.clear();
            if now - self.paused_until > FORGET_PAUSES {
                self.next_pause = PAUSES.0;
            }
            self.paused_until = now + self.next_pause;
            self.next_pause = (self.next_pause * 2.0).min(PAUSES.1);
            self.stats.paused.store(true, Relaxed);
            self.stats.unanswered.store(recovered == 0, Relaxed);
        } else {
            self.next_pause = PAUSES.0;
        }
        self.trial = Trial {
            start: now,
            ..Trial::default()
        };
    }
}
