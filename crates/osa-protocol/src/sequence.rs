//! Detecting lost, late, repeated and restarted packets.

/// How a packet relates to the ones before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrival {
    /// The first packet of a session.
    NewSession,
    Next,
    /// Newer than expected. This many packets before it have not arrived yet.
    AfterGap(u32),
    /// One of the missing packets, arriving late.
    Late,
    /// Already received, so it must be discarded.
    Duplicate,
    /// Too old to tell whether it was already received. Discard it.
    TooOld,
    /// Left over from the session before this one. Discard it.
    OldSession,
}

impl Arrival {
    /// Whether the packet's audio should be used.
    pub fn is_usable(self) -> bool {
        !matches!(self, Self::Duplicate | Self::TooOld | Self::OldSession)
    }
}

#[derive(Clone, Copy, Debug)]
struct Current {
    session: u32,
    newest: u32,
    /// One bit for each recent sequence number, stored at `number % WINDOW`.
    seen: [u64; SequenceTracker::WINDOW as usize / 64],
}

impl Current {
    fn has_seen(&self, sequence: u32) -> bool {
        let bit = sequence % SequenceTracker::WINDOW;
        self.seen[bit as usize / 64] & (1 << (bit % 64)) != 0
    }

    fn set_seen(&mut self, sequence: u32, seen: bool) {
        let bit = sequence % SequenceTracker::WINDOW;
        let word = &mut self.seen[bit as usize / 64];
        if seen {
            *word |= 1 << (bit % 64);
        } else {
            *word &= !(1 << (bit % 64));
        }
    }
}

/// Follows the sequence numbers of one stream.
#[derive(Clone, Debug, Default)]
pub struct SequenceTracker {
    current: Option<Current>,
    previous_session: Option<u32>,
    received: u64,
    missing: u64,
}

impl SequenceTracker {
    /// How many packets back a late packet can still be recognised.
    ///
    /// This must cover at least as long as the receiver waits for late packets.
    /// At 32,000 packets a second (256 channels) it is 256 ms.
    pub const WINDOW: u32 = 8192;

    pub fn new() -> Self {
        Self::default()
    }

    /// Usable packets received, over all sessions.
    pub fn received(&self) -> u64 {
        self.received
    }

    /// Packets that have not arrived, over all sessions. Goes down again when one
    /// turns out to be late.
    pub fn missing(&self) -> u64 {
        self.missing
    }

    pub fn track(&mut self, session: u32, sequence: u32) -> Arrival {
        let arrival = self.classify(session, sequence);
        if arrival.is_usable() {
            self.received += 1;
        }
        match arrival {
            Arrival::AfterGap(count) => self.missing += u64::from(count),
            Arrival::Late => self.missing -= 1,
            _ => {}
        }
        arrival
    }

    fn classify(&mut self, session: u32, sequence: u32) -> Arrival {
        let current = match &mut self.current {
            Some(current) if current.session == session => current,
            _ if self.previous_session == Some(session) => return Arrival::OldSession,
            current => {
                self.previous_session = current.map(|old| old.session);
                *current = Some(Current {
                    session,
                    newest: sequence,
                    // Nothing before the first packet counts as missing.
                    seen: [u64::MAX; Self::WINDOW as usize / 64],
                });
                return Arrival::NewSession;
            }
        };

        // Wrapping subtraction read as signed keeps working when numbers wrap.
        let ahead = sequence.wrapping_sub(current.newest) as i32;
        if ahead > 0 {
            let ahead = ahead as u32;
            if ahead >= Self::WINDOW {
                current.seen.fill(0);
            } else {
                for skipped in 1..ahead {
                    current.set_seen(current.newest.wrapping_add(skipped), false);
                }
            }
            current.set_seen(sequence, true);
            current.newest = sequence;
            return match ahead {
                1 => Arrival::Next,
                _ => Arrival::AfterGap(ahead - 1),
            };
        }
        let behind = ahead.unsigned_abs();
        if behind >= Self::WINDOW {
            Arrival::TooOld
        } else if current.has_seen(sequence) {
            Arrival::Duplicate
        } else {
            current.set_seen(sequence, true);
            Arrival::Late
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Arrival::*;

    fn arrivals(tracker: &mut SequenceTracker, session: u32, numbers: &[u32]) -> Vec<Arrival> {
        numbers.iter().map(|&n| tracker.track(session, n)).collect()
    }

    #[test]
    fn gaps_late_packets_and_duplicates_are_told_apart() {
        let mut tracker = SequenceTracker::new();
        let seen = arrivals(&mut tracker, 1, &[10, 11, 14, 12, 12, 14, 15]);
        let expected = [
            NewSession,
            Next,
            AfterGap(2),
            Late,
            Duplicate,
            Duplicate,
            Next,
        ];
        assert_eq!(seen, expected);
        assert_eq!(tracker.missing(), 1); // packet 13
        assert_eq!(tracker.received(), 5);
    }

    #[test]
    fn numbers_wrap_around() {
        let mut tracker = SequenceTracker::new();
        let seen = arrivals(&mut tracker, 1, &[u32::MAX - 1, 0, u32::MAX, 1]);
        assert_eq!(seen, [NewSession, AfterGap(1), Late, Next]);
        assert_eq!(tracker.missing(), 0);
    }

    #[test]
    fn a_restart_is_not_mistaken_for_loss() {
        let mut tracker = SequenceTracker::new();
        arrivals(&mut tracker, 1, &[500, 501]);
        assert_eq!(tracker.track(2, 0), NewSession);
        assert_eq!(tracker.track(1, 502), OldSession);
        assert_eq!(tracker.track(2, 1), Next);
        assert_eq!(tracker.missing(), 0);
    }

    #[test]
    fn packets_before_the_first_one_are_not_used() {
        let mut tracker = SequenceTracker::new();
        assert_eq!(
            arrivals(&mut tracker, 1, &[100, 99]),
            [NewSession, Duplicate]
        );
    }

    #[test]
    fn a_long_outage_is_counted_and_old_packets_are_dropped() {
        let mut tracker = SequenceTracker::new();
        let seen = arrivals(&mut tracker, 1, &[0, 9000, 9000 - 8191, 9000 - 8192]);
        assert_eq!(seen, [NewSession, AfterGap(8999), Late, TooOld]);
        assert_eq!(tracker.missing(), 8998);
    }
}
