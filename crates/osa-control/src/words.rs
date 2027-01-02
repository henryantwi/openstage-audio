//! Explains how things are going, in the same words everywhere.

use osa_protocol::{Level, NO_LEVEL, Outcome, SinkStatus, StreamRef};

use crate::NodeStatus;

/// What the streams of each computer are called, by stream ID.
const STREAMS: [&str; 2] = ["console", "mix"];
/// What the destinations of each computer are called, by sink ID.
const SINKS: [&str; 2] = ["inputs", "speakers"];

fn name(names: &[&str], id: u16) -> String {
    let known = names.get(usize::from(id));
    known.map_or_else(|| id.to_string(), |name| (*name).to_owned())
}

pub fn stream_name(stream_id: u16) -> String {
    name(&STREAMS, stream_id)
}

pub fn sink_name(sink_id: u16) -> String {
    name(&SINKS, sink_id)
}

/// Turns a peak, where 2^31 is full scale, into a level.
pub fn level_of(peak: u32) -> Level {
    if peak == 0 {
        return NO_LEVEL;
    }
    let decibels = 20.0 * (f64::from(peak) / f64::from(1_u32 << 31)).log10();
    (-2.0 * decibels)
        .round()
        .clamp(0.0, f64::from(NO_LEVEL - 1)) as Level
}

/// Decibels, where 0 is full scale, or None for complete silence.
pub fn level_in_db(level: Level) -> Option<f32> {
    (level != NO_LEVEL).then(|| f32::from(level) / -2.0)
}

/// Why an instruction or a request was refused.
pub fn explain_outcome(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Ok => "it worked",
        Outcome::Unknown => "the other computer does not have that any more",
        Outcome::Busy => "the other computer already sends to as many receivers as it can",
        Outcome::Changed => "somebody else changed it in the meantime",
        Outcome::Locked => "that computer is locked. To unlock it, run \"osa unlock\" there",
        Outcome::Manual => "an address in that computer's settings decides what it plays",
        Outcome::Protected => "that leads into a mixing console, which has to be allowed there",
        Outcome::Unsupported => "that computer runs a version that cannot do this",
        Outcome::NotSaved => "that computer could not save it. Is its disk full?",
        Outcome::TooSlow => "the other computer's network is too slow for one more receiver",
        Outcome::Duplicate => {
            "two computers have the same identity. Was one copied from the other? \
             Delete device-id.txt on the copy"
        }
    }
}

/// How a destination is doing, where `source` is what it is connected to.
pub fn explain_sink(status: SinkStatus, reason: Outcome, source: &str) -> String {
    match status {
        SinkStatus::Idle => "not connected".into(),
        SinkStatus::Looking => format!("looking for {source}"),
        SinkStatus::Playing => format!("playing {source}"),
        SinkStatus::NoDevice => {
            format!("connected to {source}, which has no audio device running")
        }
        SinkStatus::NoAudio => {
            format!(
                "connected to {source}, but its audio does not arrive. Is a firewall in the way?"
            )
        }
        SinkStatus::Refused => format!("refused by {source}: {}", explain_outcome(reason)),
        SinkStatus::Manual => "set by an address in the settings".into(),
        SinkStatus::Unreadable => {
            "the system code or the saved connection on that computer cannot be read. \
             Enter the system code there again in OSA Controller, and connect it again"
                .into()
        }
    }
}

/// Such as `Stage/console`.
pub fn place(computer: &str, part: &str) -> String {
    let computer = if computer.is_empty() { "?" } else { computer };
    format!("{computer}/{part}")
}

impl NodeStatus {
    /// What the destination wants to hear.
    pub fn source(&self) -> Option<String> {
        let wanted = self.sink.wanted.as_ref()?;
        let StreamRef { stream_id, .. } = wanted.stream;
        let computer = self.source_name.as_deref().unwrap_or(&wanted.name);
        Some(place(computer, &stream_name(stream_id)))
    }

    /// How this program's destination is doing.
    pub fn explain(&self) -> String {
        let source = self.source().unwrap_or_default();
        let reason = self.sink.reason.unwrap_or(Outcome::Ok);
        let special = matches!(
            self.sink.status,
            SinkStatus::Manual | SinkStatus::Unreadable
        );
        match self.has_key {
            false if self.is_starting => "starting".into(),
            false if !special => {
                "waiting for audio from any computer. To connect computers by name, \
                 give them a system code in OSA Controller, or with \"osa pair\""
                    .into()
            }
            _ if self.sink.status == SinkStatus::Idle => {
                "not connected. Choose what to play in OSA Controller, or with \"osa connect\""
                    .into()
            }
            _ => explain_sink(self.sink.status, reason, &source),
        }
    }

    /// Who gets this program's audio.
    pub fn explain_listeners(&self) -> Vec<String> {
        let listeners = self.listeners.iter();
        let describe = |(_, name, address): &(u64, Option<String>, _)| match name {
            Some(name) if !name.is_empty() => format!("{name} ({address})"),
            _ => format!("{address}"),
        };
        listeners.map(describe).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SinkView, Wanted};

    #[test]
    fn a_connection_is_explained() {
        let mut status = NodeStatus {
            sink: SinkView {
                status: SinkStatus::Refused,
                reason: Some(Outcome::Busy),
                wanted: Some(Wanted {
                    stream: StreamRef {
                        device_id: 1,
                        stream_id: 0,
                    },
                    name: "Old".into(),
                    address: None,
                }),
                address: None,
            },
            has_key: true,
            ..NodeStatus::default()
        };
        assert!(status.explain().starts_with("refused by Old/console: "));
        status.source_name = Some("Stage".into());
        status.sink.status = SinkStatus::Playing;
        assert_eq!(status.explain(), "playing Stage/console");
        status.has_key = false;
        assert!(status.explain().contains("osa pair"));
        status.sink.status = SinkStatus::Unreadable;
        assert!(status.explain().contains("cannot be read"));
        assert_eq!(place("", &sink_name(7)), "?/7");
    }
}
