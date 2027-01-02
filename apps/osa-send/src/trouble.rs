//! Writes down when audio is lost before it gets to the network. Receivers cannot tell,
//! since all packets that were sent arrive.

use std::time::{Duration, Instant};

use osa_live::journal::{self, Severity};
use osa_live::report::span;
use serde_json::{Value, json};

/// Trouble that goes on is one event for each of these.
const EVERY: Duration = Duration::from_secs(10);

/// What went wrong since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counts {
    /// Reported by the audio device.
    pub glitches: u64,
    /// Captured, but lost because this computer was too busy.
    pub lost_ms: u64,
    /// Packets that could not be sent to anybody.
    pub unsent: u64,
    /// Times that sending stood still.
    pub pauses: u64,
}

pub struct Trouble {
    looked: Instant,
    before: Counts,
}

impl Trouble {
    pub fn new() -> Self {
        Self {
            looked: Instant::now(),
            before: Counts::default(),
        }
    }

    pub fn note(&mut self, now: Counts) {
        if self.looked.elapsed() < EVERY {
            return;
        }
        self.looked = Instant::now();
        if let Some((message, data)) = describe(&self.before, &now) {
            journal::write(Severity::Warning, "audio-skipped", message, data);
        }
        self.before = now;
    }
}

fn describe(before: &Counts, now: &Counts) -> Option<(String, Value)> {
    let new = Counts {
        glitches: now.glitches - before.glitches,
        lost_ms: now.lost_ms - before.lost_ms,
        unsent: now.unsent - before.unsent,
        pauses: now.pauses - before.pauses,
    };
    let mut parts = Vec::new();
    if new.glitches > 0 {
        parts.push(format!(
            "The audio device reported {} glitches",
            new.glitches
        ));
    }
    if new.lost_ms > 0 {
        let lost = span(new.lost_ms.try_into().unwrap_or(u32::MAX));
        parts.push(format!(
            "This computer was too busy, and lost {lost} of audio"
        ));
    } else if new.pauses > 0 {
        parts.push("This computer was too busy, and sending stood still for a moment".into());
    }
    if new.unsent > 0 {
        parts.push(format!(
            "{} packets could not be sent, because the network was down",
            new.unsent
        ));
    }
    let data = json!({"glitches": new.glitches, "lost_ms": new.lost_ms,
        "packets_unsent": new.unsent, "pauses": new.pauses});
    (!parts.is_empty()).then(|| (parts.join(". "), data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_trouble_counts() {
        let before = Counts {
            glitches: 2,
            pauses: 1,
            ..Counts::default()
        };
        assert_eq!(describe(&before, &before), None);
        let now = Counts {
            glitches: 5,
            lost_ms: 40,
            pauses: 2,
            ..before
        };
        let (text, data) = describe(&before, &now).unwrap();
        assert_eq!(
            text,
            "The audio device reported 3 glitches. This computer was too busy, and lost 40 ms of \
             audio"
        );
        assert_eq!(data["pauses"], 1);
    }
}
