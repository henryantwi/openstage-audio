//! Everything there is to see, in a form that people, windows and scripts can read.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::str::FromStr;

use osa_control::{explain_sink, level_in_db, place, sink_name, stream_name};
use osa_live::report::{readable_patch, span, status_word};
use osa_protocol::{Health, Outcome, SILENT, SinkStatus, StreamRef};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::map::{self, Map};

/// A stream or a destination of a computer, such as `a0b1c2d3e4f50607:0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id {
    pub device: u64,
    pub number: u16,
}

impl Id {
    pub fn stream(self) -> StreamRef {
        StreamRef {
            device_id: self.device,
            stream_id: self.number,
        }
    }
}

impl From<StreamRef> for Id {
    fn from(stream: StreamRef) -> Self {
        Self {
            device: stream.device_id,
            number: stream.stream_id,
        }
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}:{}", self.device, self.number)
    }
}

impl FromStr for Id {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let parts = text.split_once(':').and_then(|(device, number)| {
            let device = u64::from_str_radix(device, 16).ok()?;
            Some((device, number.parse().ok()?))
        });
        let (device, number) = parts.ok_or_else(|| format!("{text:?} is not an ID"))?;
        Ok(Self { device, number })
    }
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// How bad something is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Warning {
    pub level: Level,
    /// What kind of problem it is. These never change.
    pub kind: &'static str,
    /// What it is about, such as `Studio/inputs`.
    pub about: String,
    pub text: String,
    /// What to do about it.
    pub advice: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Computer {
    #[serde(serialize_with = "hex")]
    pub device: u64,
    pub name: String,
    pub this_one: bool,
    pub online: bool,
    pub locked: bool,
    /// Of its OSA programs, or nothing if they are too old to say.
    pub version: Option<String>,
    pub address: Option<String>,
}

fn hex<S: Serializer>(device: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&format_args!("{device:016x}"))
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Source {
    pub id: Id,
    /// Such as `Stage/console`.
    pub name: String,
    pub computer: String,
    pub online: bool,
    /// Whether its audio device gives audio.
    pub running: bool,
    pub channels: u16,
    /// Only up to the last channel that has one.
    pub channel_names: Vec<String>,
    /// Peaks within the last second, or nothing for complete silence.
    pub levels_db: Vec<Option<f32>>,
    /// The names of the destinations that get it.
    pub listeners: Vec<String>,
    /// Whether its channels can be given names.
    pub can_be_named: bool,
}

impl Source {
    /// Such as `Kick`, or nothing if the channel has no name. The first one is 0.
    pub fn channel_name(&self, channel: u16) -> Option<&str> {
        let name = self.channel_names.get(usize::from(channel))?;
        (!name.is_empty()).then_some(name)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Destination {
    pub id: Id,
    /// Such as `Studio/inputs`.
    pub name: String,
    pub computer: String,
    pub online: bool,
    /// Its program is closed, but it is on this computer, so it can still be changed.
    pub closed: bool,
    pub locked: bool,
    pub channels: u16,
    /// Such as `playing`.
    pub status: &'static str,
    /// The same in plain words.
    pub text: String,
    pub source: Option<Id>,
    pub source_name: Option<String>,
    /// For each channel, the channel of the source that it plays, counted from 1, or 0
    /// for silence. Empty if each one plays the one with the same number.
    pub patch: Vec<u16>,
    /// Whether single channels can be patched.
    pub can_be_patched: bool,
    pub levels_db: Vec<Option<f32>>,
    pub delay_ms: Option<u16>,
    pub least_delay_ms: u16,
    pub delay_can_be_changed: bool,
    pub packets_received: u32,
    pub packets_missing: u32,
    pub packets_late: u32,
    pub packets_recovered: u32,
    /// Missing audio since its audio device started.
    pub silent_ms: u32,
    /// Missing audio within the last minute.
    pub silent_ms_lately: u32,
    pub longest_pause_ms: u16,
    pub played_seconds: u32,
}

impl Destination {
    /// The channel of the source that one of its channels plays. Both start at 0.
    pub fn source_channel(&self, channel: u16) -> Option<u16> {
        match self.patch.as_slice() {
            [] => Some(channel),
            patch => patch.get(usize::from(channel))?.checked_sub(1),
        }
    }

    /// The patch with every channel written out, where the first one is 0.
    pub fn whole_patch(&self) -> Vec<Option<u16>> {
        let channels = 0..self.channels;
        channels.map(|ch| self.source_channel(ch)).collect()
    }

    pub fn is_playing(&self) -> bool {
        self.status == status_word(SinkStatus::Playing)
    }
}

/// A computer without the same system code.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Stranger {
    pub name: String,
    pub has_code: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct View {
    /// Whether this computer has a system code. Without one, it only sees strangers.
    pub has_code: bool,
    /// Why nobody can be found at all.
    pub problem: Option<String>,
    pub computers: Vec<Computer>,
    pub sources: Vec<Source>,
    pub destinations: Vec<Destination>,
    pub strangers: Vec<Stranger>,
    /// The worst first.
    pub warnings: Vec<Warning>,
}

impl View {
    pub fn source(&self, id: Id) -> Option<&Source> {
        self.sources.iter().find(|source| source.id == id)
    }

    pub fn destination(&self, id: Id) -> Option<&Destination> {
        self.destinations.iter().find(|d| d.id == id)
    }
}

/// What is remembered of things that are not there any more.
#[derive(Default)]
pub(crate) struct Memory {
    computers: BTreeMap<u64, Computer>,
    sources: BTreeMap<Id, Source>,
    destinations: BTreeMap<Id, Destination>,
    histories: BTreeMap<Id, History>,
}

/// How much audio was missing during the last minute.
#[derive(Default)]
struct History {
    /// When, and how much there was until then.
    silent: VecDeque<(f64, u32)>,
    longest_pause: VecDeque<(f64, u16)>,
}

/// For how long trouble is shown.
const LATELY: f64 = 60.0;

impl History {
    /// Returns how much was missing lately, and the longest pause.
    fn note(&mut self, now: f64, health: &Health) -> (u32, u16) {
        if self
            .silent
            .back()
            .is_some_and(|&(_, last)| last > health.silent_ms)
        {
            self.silent.clear(); // it was started again, and counts from 0
        }
        self.silent.push_back((now, health.silent_ms));
        self.longest_pause.push_back((now, health.longest_pause_ms));
        while self
            .silent
            .front()
            .is_some_and(|&(at, _)| now - at > LATELY)
        {
            self.silent.pop_front();
        }
        while self
            .longest_pause
            .front()
            .is_some_and(|&(at, _)| now - at > LATELY)
        {
            self.longest_pause.pop_front();
        }
        let first = self.silent.front().map_or(0, |&(_, silent)| silent);
        let pauses = self.longest_pause.iter().map(|&(_, pause)| pause);
        (health.silent_ms - first, pauses.max().unwrap_or(0))
    }
}

fn levels_db(levels: &[u8]) -> Vec<Option<f32>> {
    levels.iter().map(|&level| level_in_db(level)).collect()
}

fn computer_of(name: &str) -> String {
    let computer = name.rsplit_once('/').map_or(name, |(computer, _)| computer);
    computer.to_owned()
}

fn version(version: [u16; 3]) -> String {
    version.map(|part| part.to_string()).join(".")
}

impl Memory {
    /// Forgets everything, such as when the system code changes.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn forget(&mut self, device: u64) {
        self.computers.remove(&device);
        self.sources.retain(|id, _| id.device != device);
        self.destinations.retain(|id, _| id.device != device);
    }

    /// Takes over what is there now, and returns that with everything else it knows.
    pub fn view(&mut self, map: &Map, me: u64, now: f64) -> View {
        for computer in self.computers.values_mut() {
            computer.online = false;
        }
        for source in self.sources.values_mut() {
            (source.online, source.running) = (false, false);
            source.levels_db.clear();
            source.listeners.clear();
        }
        for destination in self.destinations.values_mut() {
            (destination.online, destination.closed) = (false, false);
            (destination.status, destination.text) = ("offline", "not running".into());
            destination.levels_db.clear();
            destination.silent_ms_lately = 0;
        }
        for computer in &map.computers {
            let known = Computer {
                device: computer.device_id,
                name: computer.name.clone(),
                this_one: computer.device_id == me,
                online: true,
                locked: computer.locked,
                version: computer.version.map(version),
                address: computer.address.map(|address| address.ip().to_string()),
            };
            self.computers.insert(computer.device_id, known);
        }
        for source in &map.sources {
            let id = source.stream.into();
            self.sources.insert(id, show_source(id, source, map));
        }
        for sink in &map.sinks {
            let id = Id {
                device: sink.device_id,
                number: sink.record.sink_id,
            };
            let history = self.histories.entry(id).or_default();
            let lately = match &sink.health {
                Some(health) => history.note(now, health),
                None => (0, 0),
            };
            let destination = show_destination(id, sink, map, lately);
            self.destinations.insert(id, destination);
        }
        // A computer can have a new name while some of its programs are closed.
        for (id, source) in &mut self.sources {
            if !source.online
                && let Some(computer) = self.computers.get(&id.device)
            {
                source.name = place(&computer.name, &stream_name(id.number));
                source.computer.clone_from(&computer.name);
            }
        }
        for (id, destination) in &mut self.destinations {
            if !destination.online
                && let Some(computer) = self.computers.get(&id.device)
            {
                destination.name = place(&computer.name, &sink_name(id.number));
                destination.computer.clone_from(&computer.name);
            }
        }
        let mut view = View {
            has_code: true,
            problem: None,
            computers: self.computers.values().cloned().collect(),
            sources: self.sources.values().cloned().collect(),
            destinations: self.destinations.values().cloned().collect(),
            strangers: Vec::new(),
            warnings: Vec::new(),
        };
        view.computers.sort_by(|a, b| a.name.cmp(&b.name));
        view.sources.sort_by(|a, b| a.name.cmp(&b.name));
        view.destinations.sort_by(|a, b| a.name.cmp(&b.name));
        view
    }
}

fn show_source(id: Id, source: &map::Source, map: &Map) -> Source {
    let gets_it = |sink: &&map::Sink| {
        let sink = Id {
            device: sink.device_id,
            number: sink.record.sink_id,
        };
        source.listeners.contains(&sink)
    };
    let listeners = map.sinks.iter().filter(gets_it);
    Source {
        id,
        name: source.name.clone(),
        computer: source.computer.clone(),
        online: true,
        running: source.running,
        channels: source.channels,
        channel_names: source.labels.clone(),
        levels_db: levels_db(&source.levels),
        listeners: listeners.map(|sink| sink.name.clone()).collect(),
        can_be_named: source.modern,
    }
}

fn show_destination(id: Id, sink: &map::Sink, map: &Map, lately: (u32, u16)) -> Destination {
    let record = &sink.record;
    let health = sink.health.unwrap_or_default();
    let wanted = map.wanted(record);
    Destination {
        id,
        name: sink.name.clone(),
        computer: computer_of(&sink.name),
        online: !sink.closed,
        closed: sink.closed,
        locked: record.locked,
        channels: record.channels,
        status: if sink.closed {
            "closed"
        } else {
            status_word(record.status)
        },
        text: map.describe(sink),
        source: record.wanted.map(Id::from),
        source_name: record.wanted.map(|_| wanted),
        patch: readable_patch(sink.patch.as_deref().unwrap_or_default()),
        can_be_patched: sink.patch.is_some(),
        levels_db: levels_db(&sink.levels),
        delay_ms: sink.health.map(|health| health.delay_ms),
        least_delay_ms: if record.sink_id == 0 { 5 } else { 20 },
        delay_can_be_changed: health.adjustable,
        packets_received: health.received,
        packets_missing: health.missing,
        packets_late: health.late,
        packets_recovered: health.recovered,
        silent_ms: health.silent_ms,
        silent_ms_lately: lately.0,
        longest_pause_ms: lately.1,
        played_seconds: health.played_seconds,
    }
}

/// What is wrong, and what to do about it.
pub(crate) fn warnings(view: &View, map: &Map, silent: &[String]) -> Vec<Warning> {
    let mut warnings = Vec::new();
    let mut warn = |level, kind, about: &str, text: String, advice: &str| {
        warnings.push(Warning {
            level,
            kind,
            about: about.to_owned(),
            text,
            advice: advice.to_owned(),
        });
    };
    for name in silent {
        warn(
            Level::Error,
            "no-answer",
            name,
            format!("{name} was found, but does not answer"),
            "A firewall is probably in the way. Run the OpenStage Audio installer there, which \
             opens it",
        );
    }
    for sink in &map.sinks {
        let id = Id {
            device: sink.device_id,
            number: sink.record.sink_id,
        };
        let Some(destination) = view.destination(id).filter(|_| !sink.closed) else {
            continue;
        };
        let record = &sink.record;
        let source = destination.source_name.as_deref().unwrap_or_default();
        let about = destination.name.as_str();
        let text = format!(
            "{about} is {}",
            explain_sink(record.status, record.reason, source)
        );
        match record.status {
            SinkStatus::NoAudio => warn(
                Level::Error,
                "no-audio",
                about,
                format!("{about} gets no audio from {source}"),
                "A firewall is probably in the way. Run the OpenStage Audio installer on both \
                 computers, which opens it",
            ),
            SinkStatus::Refused => {
                let advice = match record.reason {
                    Outcome::TooSlow => "Use a cable, or disconnect another receiver",
                    Outcome::Busy => "Disconnect another receiver first",
                    _ => "",
                };
                warn(Level::Error, "refused", about, text, advice);
            }
            SinkStatus::Unreadable => warn(
                Level::Error,
                "unreadable",
                about,
                text,
                "Enter the system code there again",
            ),
            SinkStatus::Looking => warn(
                Level::Warning,
                "source-missing",
                about,
                format!("{about} waits for {source}, which is not there"),
                "Start its OSA program, and check that both computers are on the same network",
            ),
            SinkStatus::NoDevice => warn(
                Level::Warning,
                "source-stopped",
                about,
                format!("{about} waits for {source}, whose audio device does not run"),
                "Connect the device, or open the audio device in the DAW",
            ),
            SinkStatus::Idle | SinkStatus::Playing | SinkStatus::Manual => {}
        }
        if destination.silent_ms_lately > 0 {
            let (pause, delay) = (
                destination.longest_pause_ms,
                destination.delay_ms.unwrap_or(0),
            );
            let missing = destination.silent_ms_lately;
            let mut text = format!(
                "{about} missed {} of audio in the last minute",
                span(missing)
            );
            let advice = if pause > delay {
                text += &format!(", because the network stopped for up to {pause} ms");
                if pause < 450 {
                    "Raise the waiting time above that, or use a cable"
                } else {
                    "That is too long for any waiting time. Use a cable, or move closer to the \
                     Wi-Fi"
                }
            } else if destination.packets_late > 0 {
                "Raise the waiting time a little, or use a cable"
            } else {
                "The network loses packets. Use a cable if this goes on"
            };
            warn(Level::Warning, "audio-missing", about, text, advice);
        }
        if sink.patch.is_none() {
            warn(
                Level::Info,
                "old-version",
                about,
                format!("{about} runs an older version, so its channels cannot be patched"),
                "Run the newest OpenStage Audio installer there",
            );
        }
    }
    for stranger in &view.strangers {
        let name = &stranger.name;
        let (text, advice) = if stranger.has_code {
            (
                format!("{name} has another system code"),
                "To add it to this system, enter this system's code there",
            )
        } else {
            (
                format!("{name} has no system code yet"),
                "To add it to this system, enter this system's code there",
            )
        };
        warn(Level::Info, "stranger", name, text, advice);
    }
    warnings.sort_by_key(|warning| std::cmp::Reverse(warning.level));
    warnings
}

/// Reads a channel number that people type, where the first one is 1, and `off` or 0 is
/// silence.
pub fn number_of(text: &str) -> Result<Option<u16>, String> {
    match text.trim() {
        "off" | "-" | "0" => Ok(None),
        text => match text.parse::<u16>() {
            Ok(number) => Ok(Some(number - 1)),
            Err(_) => Err(format!("{text:?} is not a channel number")),
        },
    }
}

/// Applies changes such as `1=5` and `1-8=17-24` to a patch, where the destination's
/// channel comes first.
pub fn parse_patch(changes: &[&str], mut patch: Vec<Option<u16>>) -> Result<Vec<u16>, String> {
    for change in changes {
        let (to, from) = change
            .split_once('=')
            .ok_or_else(|| format!("{change:?} is not like 1=5 or 1-8=17-24"))?;
        let range = |text: &str| -> Result<Vec<Option<u16>>, String> {
            match text.split_once('-').filter(|(first, _)| !first.is_empty()) {
                None => Ok(vec![number_of(text)?]),
                Some((first, last)) => match (number_of(first)?, number_of(last)?) {
                    (Some(first), Some(last)) if first <= last => {
                        Ok((first..=last).map(Some).collect())
                    }
                    _ => Err(format!("{text:?} is not a range of channels")),
                },
            }
        };
        let (to, from) = (range(to)?, range(from)?);
        if from.len() != 1 && from.len() != to.len() {
            return Err(format!(
                "{change:?} has a different number of channels on each side"
            ));
        }
        for (index, channel) in to.iter().enumerate() {
            let slot = channel.and_then(|channel| patch.get_mut(usize::from(channel)));
            let slot =
                slot.ok_or_else(|| format!("{change:?} is about a channel it does not have"))?;
            *slot = *from.get(index).or(from.first()).unwrap_or(&None);
        }
    }
    let patch = patch.into_iter();
    Ok(patch.map(|channel| channel.unwrap_or(SILENT)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_can_be_typed() {
        let straight = || (0..4).map(Some).collect::<Vec<_>>();
        let patch = |changes: &[&str]| parse_patch(changes, straight());
        assert_eq!(patch(&[]).unwrap(), [0, 1, 2, 3]);
        assert_eq!(patch(&["1=5", "2=off"]).unwrap(), [4, SILENT, 2, 3]);
        assert_eq!(patch(&["1-3=17-19"]).unwrap(), [16, 17, 18, 3]);
        assert_eq!(patch(&["1-4=off"]).unwrap(), [SILENT; 4]);
        assert_eq!(patch(&["1-2=9"]).unwrap(), [8, 8, 2, 3]);
        for bad in ["5=1", "1", "x=1", "1=x", "1-3=1-2", "3-1=1-3", "0=1"] {
            assert!(patch(&[bad]).is_err(), "{bad}");
        }
    }

    #[test]
    fn ids_survive_being_written() {
        let id = Id {
            device: 0xAB,
            number: 1,
        };
        assert_eq!(id.to_string(), "00000000000000ab:1");
        assert_eq!(id.to_string().parse(), Ok(id));
        assert!("ab".parse::<Id>().is_err());
    }

    #[test]
    fn only_trouble_of_the_last_minute_counts() {
        let mut history = History::default();
        let health = |silent_ms, longest_pause_ms| Health {
            silent_ms,
            longest_pause_ms,
            ..Health::default()
        };
        assert_eq!(history.note(0.0, &health(500, 10)), (0, 10));
        assert_eq!(history.note(1.0, &health(620, 300)), (120, 300));
        assert_eq!(history.note(50.0, &health(620, 5)), (120, 300));
        assert_eq!(history.note(70.0, &health(620, 5)), (0, 5));
        // The device was opened again.
        assert_eq!(history.note(71.0, &health(0, 5)), (0, 5));
    }
}
