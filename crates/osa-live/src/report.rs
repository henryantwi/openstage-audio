//! Looks at a running program once a second. It writes down what changes, and keeps a
//! file with how everything is now.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use osa_control::{NodeStatus, level_in_db, place, sink_name, stream_name};
use osa_protocol::{Health, Level, SILENT, SinkStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::journal::{self, Severity};

/// How long to collect trouble before writing it down, so that one bad moment is one line.
const GAP_SECONDS: u64 = 5;
/// How often to write down that all is well.
const HEALTH_EVERY: Duration = Duration::from_secs(60);
/// A report that is older than this belongs to a program that has crashed.
const FRESH: Duration = Duration::from_secs(5);
/// For how many seconds a pause of the network is remembered.
const PAUSE_SECONDS: usize = 10;

/// How a running program is doing, as it is kept in `running/<program>.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    pub time: String,
    pub program: String,
    pub version: String,
    pub process_id: u32,
    pub port: u16,
    pub computer: String,
    pub locked: bool,
    pub has_code: bool,
    pub destination: Option<DestinationReport>,
    pub source: Option<SourceReport>,
    /// What only this kind of program has, such as the name of its audio device.
    pub notes: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DestinationReport {
    pub name: String,
    /// Such as `playing`.
    pub status: String,
    /// The same in plain words.
    pub text: String,
    pub source: Option<String>,
    /// Where the audio comes from.
    pub address: Option<String>,
    pub delay_ms: u16,
    pub least_delay_ms: u16,
    pub adjustable: bool,
    /// For each channel, the channel of the source that it plays, or 0 for silence. Empty
    /// if each one plays the one with the same number.
    pub patch: Vec<u16>,
    /// In decibels below full scale, or nothing for complete silence.
    pub levels_db: Vec<Option<f32>>,
    pub packets_received: u32,
    pub packets_missing: u32,
    pub packets_late: u32,
    pub packets_recovered: u32,
    pub silent_ms: u32,
    pub jumps: u32,
    pub played_seconds: u32,
    /// Within the last 10 seconds.
    pub longest_pause_ms: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceReport {
    pub name: String,
    pub running: bool,
    pub channels: u16,
    pub listeners: Vec<String>,
    pub channel_names: Vec<String>,
    pub levels_db: Vec<Option<f32>>,
}

fn folder() -> io::Result<PathBuf> {
    Ok(crate::folder()?.join("running"))
}

/// How a program on this computer is doing, or None if it does not run.
pub fn running(program: &str) -> Option<Report> {
    let path = folder().ok()?.join(format!("{program}.json"));
    let written = std::fs::metadata(&path).ok()?.modified().ok()?;
    // If the clock was set back since, an old report comes from the future.
    let age = SystemTime::now().duration_since(written);
    if age.unwrap_or_else(|err| err.duration()) > FRESH {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Removes the report of a program that crashed, so that it counts as closed at once.
pub fn forget(program: &str) {
    if let Ok(folder) = folder() {
        let _ = std::fs::remove_file(folder.join(format!("{program}.json")));
    }
}

/// A time for people to read, such as `350 ms` or `17.6 seconds`.
pub fn span(ms: u32) -> String {
    match ms {
        0..1000 => format!("{ms} ms"),
        _ => format!("{:.1} seconds", f64::from(ms) / 1000.0),
    }
}

/// The word for a status in files and JSON.
pub fn status_word(status: SinkStatus) -> &'static str {
    match status {
        SinkStatus::Idle => "not-connected",
        SinkStatus::Looking => "looking",
        SinkStatus::Playing => "playing",
        SinkStatus::NoDevice => "source-not-running",
        SinkStatus::NoAudio => "no-audio",
        SinkStatus::Refused => "refused",
        SinkStatus::Manual => "manual",
        SinkStatus::Unreadable => "unreadable",
    }
}

fn levels_db(levels: &[Level]) -> Vec<Option<f32>> {
    levels.iter().map(|&level| level_in_db(level)).collect()
}

/// A patch with channels counted from 1, and 0 for silence.
pub fn readable_patch(patch: &[u16]) -> Vec<u16> {
    let number = |&channel: &u16| if channel == SILENT { 0 } else { channel + 1 };
    patch.iter().map(number).collect()
}

/// The longest time without a packet in the last seconds.
#[derive(Default)]
pub(crate) struct Pauses(VecDeque<u16>);

impl Pauses {
    /// Adds the longest one of the last second.
    pub fn note(&mut self, pause_ms: u64) -> u16 {
        if self.0.len() == PAUSE_SECONDS {
            self.0.pop_front();
        }
        self.0.push_back(pause_ms.try_into().unwrap_or(u16::MAX));
        self.0.iter().copied().max().unwrap_or(0)
    }
}

/// What a `Reporter` looks at.
pub(crate) struct Scene {
    pub status: NodeStatus,
    pub name: String,
    pub locked: bool,
    pub port: u16,
    pub sink: Option<(Health, Vec<u16>, Vec<Level>)>,
    /// Whether it runs, its channels, their names and levels.
    pub source: Option<SourceScene>,
    pub stray: Option<String>,
    pub notes: Map<String, Value>,
}

pub(crate) struct SourceScene {
    pub stream_id: u16,
    pub running: bool,
    pub channels: u16,
    pub labels: Vec<String>,
    pub levels: Vec<Level>,
}

/// Trouble that is being collected.
struct Gap {
    began: Instant,
    before: Health,
    longest_pause_ms: u16,
}

pub(crate) struct Reporter {
    program: &'static str,
    path: Option<PathBuf>,
    last: Option<Scene>,
    gap: Option<Gap>,
    last_health: (Instant, Health),
}

impl Reporter {
    pub fn new(program: &'static str) -> Self {
        Self {
            program,
            path: folder().ok().map(|f| f.join(format!("{program}.json"))),
            last: None,
            gap: None,
            last_health: (Instant::now(), Health::default()),
        }
    }

    /// Call this once a second.
    pub fn look(&mut self, scene: Scene) {
        self.write_file(&scene);
        match self.last.take() {
            None => self.begin(&scene),
            Some(last) => {
                note_settings(&last, &scene);
                note_connection(&last, &scene);
                note_source(&last, &scene);
                self.note_trouble(&last, &scene);
            }
        }
        self.last = Some(scene);
    }

    fn begin(&mut self, scene: &Scene) {
        let message = format!(
            "{} {} started on {}",
            journal::name_of(self.program),
            env!("CARGO_PKG_VERSION"),
            scene.name
        );
        let data = json!({"version": env!("CARGO_PKG_VERSION"), "port": scene.port,
            "process_id": std::process::id(), "has_code": scene.status.has_key});
        journal::write(Severity::Info, "started", message, data);
        if scene.sink.is_some() {
            note_state(scene, false);
        }
    }

    fn note_trouble(&mut self, last: &Scene, scene: &Scene) {
        let (Some((before, ..)), Some((now, ..))) = (&last.sink, &scene.sink) else {
            return;
        };
        let restarted = now.played_seconds < before.played_seconds
            || now.received < before.received
            || now.silent_ms < before.silent_ms;
        if restarted {
            self.gap = None;
            self.last_health = (Instant::now(), Health::default());
            return;
        }
        if self.gap.is_none() && (now.silent_ms > before.silent_ms || now.jumps > before.jumps) {
            self.gap = Some(Gap {
                began: Instant::now(),
                before: *before,
                longest_pause_ms: 0,
            });
        }
        if let Some(gap) = &mut self.gap {
            gap.longest_pause_ms = gap.longest_pause_ms.max(now.longest_pause_ms);
            if gap.began.elapsed() >= Duration::from_secs(GAP_SECONDS) {
                let (message, data) = describe_gap(gap, now);
                journal::write(Severity::Warning, "audio-gap", message, data);
                self.gap = None;
            }
        }
        let (since, old) = &self.last_health;
        if since.elapsed() >= HEALTH_EVERY {
            if now.received > old.received {
                let seconds = since.elapsed().as_secs();
                let silent = now.silent_ms.saturating_sub(old.silent_ms);
                let message = if silent == 0 && now.jumps > old.jumps {
                    format!("The audio jumped in the last {seconds} seconds")
                } else if silent == 0 {
                    format!("All audio arrived in the last {seconds} seconds")
                } else {
                    format!(
                        "{} of audio was missing in the last {seconds} seconds",
                        span(silent)
                    )
                };
                journal::write(Severity::Info, "health", message, counters(old, now));
            }
            self.last_health = (Instant::now(), *now);
        }
    }

    fn write_file(&self, scene: &Scene) {
        let Some(path) = &self.path else { return };
        let report = self.report(scene);
        // Without waiting for the disk, as this is worthless after a power cut anyway.
        let temporary = path.with_extension("tmp");
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(path));
        let text = serde_json::to_vec_pretty(&report).unwrap_or_default();
        if std::fs::write(&temporary, text).is_ok() {
            let _ = std::fs::rename(&temporary, path);
        }
    }

    fn report(&self, scene: &Scene) -> Report {
        let status = &scene.status;
        let destination = scene.sink.as_ref().map(|(health, patch, levels)| {
            let sink = &status.sink;
            DestinationReport {
                name: sink_name(health.sink_id),
                status: status_word(sink.status).into(),
                text: status.explain(),
                source: status.source(),
                address: sink.address.map(|address| address.to_string()),
                delay_ms: health.delay_ms,
                least_delay_ms: health.least_delay_ms,
                adjustable: health.adjustable,
                patch: readable_patch(patch),
                levels_db: levels_db(levels),
                packets_received: health.received,
                packets_missing: health.missing,
                packets_late: health.late,
                packets_recovered: health.recovered,
                silent_ms: health.silent_ms,
                jumps: health.jumps,
                played_seconds: health.played_seconds,
                longest_pause_ms: health.longest_pause_ms,
            }
        });
        let source = scene.source.as_ref().map(|source| SourceReport {
            name: stream_name(source.stream_id),
            running: source.running,
            channels: source.channels,
            listeners: status.explain_listeners(),
            channel_names: source.labels.clone(),
            levels_db: levels_db(&source.levels),
        });
        Report {
            time: journal::now(),
            program: self.program.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            process_id: std::process::id(),
            port: scene.port,
            computer: scene.name.clone(),
            locked: scene.locked,
            has_code: status.has_key,
            destination,
            source,
            notes: scene.notes.clone(),
        }
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = std::fs::remove_file(path);
        }
        crate::stop::forget_stop(self.program);
        if self.last.is_some() {
            let message = format!("{} stopped", journal::name_of(self.program));
            journal::write(Severity::Info, "stopped", message, Value::Null);
        }
    }
}

fn counters(before: &Health, now: &Health) -> Value {
    json!({
        "silent_ms": now.silent_ms.saturating_sub(before.silent_ms),
        "packets_received": now.received.saturating_sub(before.received),
        "packets_late": now.late.saturating_sub(before.late),
        "packets_missing": now.missing.saturating_sub(before.missing),
        "packets_recovered": now.recovered.saturating_sub(before.recovered),
        "jumps": now.jumps.saturating_sub(before.jumps),
        "longest_pause_ms": now.longest_pause_ms,
        "delay_ms": now.delay_ms,
    })
}

fn describe_gap(gap: &Gap, now: &Health) -> (String, Value) {
    let mut data = counters(&gap.before, now);
    data["longest_pause_ms"] = gap.longest_pause_ms.into();
    data["seconds"] = gap.began.elapsed().as_secs().into();
    let silent = now.silent_ms.saturating_sub(gap.before.silent_ms);
    let (pause, delay) = (gap.longest_pause_ms, now.delay_ms);
    let mut text = match silent {
        0 => "The audio jumped. ".to_owned(),
        _ => format!("{} of audio was missing. ", span(silent)),
    };
    // Writing to a string cannot fail.
    let _ = if pause > delay {
        data["cause"] = "network-pause".into();
        write!(
            text,
            "The network stopped for {pause} ms, which is longer than the waiting time of \
             {delay} ms. A cable prevents this, and a longer waiting time helps with shorter \
             stops"
        )
    } else if now.late > gap.before.late {
        data["cause"] = "late".into();
        write!(
            text,
            "Packets came later than the waiting time of {delay} ms allows. Raise it, or use a \
             cable"
        )
    } else if now.missing > gap.before.missing {
        data["cause"] = "lost".into();
        write!(text, "The network lost packets")
    } else if now.jumps > gap.before.jumps {
        data["cause"] = "jump".into();
        write!(
            text,
            "The sender or this computer stopped for a moment, and the audio had to start again"
        )
    } else {
        data["cause"] = "busy".into();
        write!(
            text,
            "No packets were lost, so the sender or this computer was too busy. Close other \
             programs there"
        )
    };
    (text, data)
}

fn note_settings(last: &Scene, scene: &Scene) {
    let changed = |what: &str, message: String, data: Value| {
        let mut data = data;
        data["setting"] = what.into();
        journal::write(Severity::Info, "setting-changed", message, data);
    };
    if last.name != scene.name {
        let message = format!("This computer is now called {}", scene.name);
        changed(
            "name",
            message,
            json!({"from": last.name, "to": scene.name}),
        );
    }
    if last.locked != scene.locked {
        let message = if scene.locked {
            "This computer is locked now, so nobody can change its connections"
        } else {
            "This computer is not locked any more"
        };
        changed("locked", message.into(), json!({"to": scene.locked}));
    }
    if let (Some((before, ..)), Some((now, ..))) = (&last.sink, &scene.sink)
        && before.delay_ms != now.delay_ms
    {
        let message = format!(
            "The waiting time is now {} ms instead of {} ms",
            now.delay_ms, before.delay_ms
        );
        let data = json!({"from": before.delay_ms, "to": now.delay_ms});
        changed("delay_ms", message, data);
    }
    if let (Some(before), Some(now)) = (&last.source, &scene.source)
        && before.labels != now.labels
    {
        let data = json!({"to": now.labels});
        changed("channel_names", "Channels were renamed".into(), data);
    }
    if last.status.has_key != scene.status.has_key {
        let message = if scene.status.has_key {
            "This computer has a system code now"
        } else {
            "The system code is gone or cannot be read"
        };
        changed(
            "system_code",
            message.into(),
            json!({"to": scene.status.has_key}),
        );
    }
}

fn note_connection(last: &Scene, scene: &Scene) {
    let (Some((.., old_patch, _)), Some((health, patch, _))) = (&last.sink, &scene.sink) else {
        return;
    };
    let wanted = |scene: &Scene| {
        let wanted = scene.status.sink.wanted.as_ref();
        wanted.map(|wanted| wanted.stream)
    };
    let rewired = wanted(last) != wanted(scene);
    if rewired || old_patch != patch {
        let destination = sink_name(health.sink_id);
        let source = scene.status.source();
        let message = match &source {
            None => format!("The {destination} are not connected any more"),
            Some(source) if rewired => format!("The {destination} are connected to {source} now"),
            Some(_) => format!("The channels of the {destination} were patched"),
        };
        let data = json!({"destination": destination, "source": source,
            "patch": readable_patch(patch)});
        journal::write(Severity::Info, "connection-changed", message, data);
    }
    let (before, now) = (last.status.sink.status, scene.status.sink.status);
    if before != now {
        note_state(scene, before == SinkStatus::Playing);
    }
    if scene.stray.is_some() && last.stray != scene.stray {
        let from = scene.stray.as_deref().unwrap_or_default();
        let message = format!("Ignoring audio from {from}, because it is not connected to this");
        journal::write(
            Severity::Warning,
            "ignored-audio",
            message,
            json!({"from": from}),
        );
    }
}

fn note_state(scene: &Scene, was_playing: bool) {
    let status = &scene.status;
    let now = status.sink.status;
    let destination = scene.sink.as_ref().map(|(health, ..)| health.sink_id);
    let destination = place(&scene.name, &sink_name(destination.unwrap_or(0)));
    let (level, event) = match now {
        SinkStatus::Playing => (Severity::Info, "audio-started"),
        SinkStatus::Idle | SinkStatus::Manual => (Severity::Info, "state-changed"),
        SinkStatus::Unreadable | SinkStatus::Refused => (Severity::Error, "state-changed"),
        _ if was_playing => (Severity::Warning, "audio-stopped"),
        _ => (Severity::Info, "state-changed"),
    };
    let message = format!("{destination}: {}", status.explain());
    let data = json!({"status": status_word(now), "source": status.source(),
        "address": status.sink.address.map(|address| address.to_string())});
    journal::write(level, event, message, data);
}

fn note_source(last: &Scene, scene: &Scene) {
    let (Some(before), Some(now)) = (&last.source, &scene.source) else {
        return;
    };
    let name = stream_name(now.stream_id);
    if before.running != now.running {
        let (level, event, message) = if now.running {
            let message = format!("The {name} gives audio: {} channels", now.channels);
            (Severity::Info, "device-started", message)
        } else {
            let message = format!("The {name} gives no audio any more");
            (Severity::Warning, "device-stopped", message)
        };
        journal::write(level, event, message, json!({"channels": now.channels}));
    }
    let ids = |scene: &Scene| -> Vec<_> {
        let listeners = scene.status.listeners.iter();
        listeners.map(|(id, _, address)| (*id, *address)).collect()
    };
    let (old, new) = (ids(last), ids(scene));
    for (scene, others, event, word) in [
        (scene, &old, "listener-joined", "gets"),
        (last, &new, "listener-left", "does not get"),
    ] {
        let names = scene.status.explain_listeners();
        for ((id, _, address), listener) in scene.status.listeners.iter().zip(names) {
            if !others.contains(&(*id, *address)) {
                let message = format!("{listener} {word} the {name} now");
                let data = json!({"listener": listener, "address": address.to_string()});
                journal::write(Severity::Info, event, message, data);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_are_explained() {
        let gap = |longest_pause_ms| Gap {
            began: Instant::now(),
            before: Health::default(),
            longest_pause_ms,
        };
        let now = Health {
            delay_ms: 200,
            silent_ms: 90,
            late: 3,
            ..Health::default()
        };
        let (text, data) = describe_gap(&gap(450), &now);
        assert!(text.contains("stopped for 450 ms"), "{text}");
        assert_eq!(data["cause"], "network-pause");
        let (text, data) = describe_gap(&gap(150), &now);
        assert!(text.contains("later than the waiting time"), "{text}");
        assert_eq!(data["silent_ms"], 90);
        let now = Health { late: 0, ..now };
        assert_eq!(describe_gap(&gap(1), &now).1["cause"], "busy");
        let now = Health { jumps: 1, ..now };
        assert_eq!(describe_gap(&gap(1), &now).1["cause"], "jump");
        let now = Health { missing: 1, ..now };
        assert_eq!(describe_gap(&gap(1), &now).1["cause"], "lost");
    }

    #[test]
    fn pauses_are_remembered_for_a_while() {
        let mut pauses = Pauses::default();
        assert_eq!(pauses.note(70), 70);
        for _ in 0..PAUSE_SECONDS - 1 {
            assert_eq!(pauses.note(3), 70);
        }
        assert_eq!(pauses.note(4), 4);
    }
}
