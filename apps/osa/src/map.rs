//! Who is there, in a form that people can choose from.

use std::time::{Duration, Instant};

use osa_control::{Found, explain_sink, place, sink_name, stream_name};
use osa_live::Desk;
use osa_protocol::{Record, SinkRecord, StreamRef};

/// Everyone who is there has had several chances to say so by then.
const LEAST: Duration = Duration::from_millis(2200);
const MOST: Duration = Duration::from_secs(5);

/// Something that can be heard.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub name: String,
    pub stream: StreamRef,
    /// What its computer is called.
    pub computer: String,
    pub channels: u16,
    pub running: bool,
}

/// Something that can play.
#[derive(Clone, Debug, PartialEq)]
pub struct Sink {
    pub name: String,
    pub device_id: u64,
    pub port: u16,
    pub record: SinkRecord,
    /// The program that plays is closed. It is on this computer though, so what it
    /// will play can be changed.
    pub closed: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Map {
    pub sources: Vec<Source>,
    pub sinks: Vec<Sink>,
}

/// Waits until everyone has answered.
pub fn look(desk: &mut Desk) -> Map {
    let started = Instant::now();
    desk.run(MOST, |controller| {
        started.elapsed() > LEAST && controller.found().all(|found| !found.records.is_empty())
    });
    Map::new(&desk.controller.found().collect::<Vec<_>>())
}

impl Map {
    pub fn new(found: &[&Found]) -> Self {
        let mut map = Self::default();
        for program in found {
            let twin = |other: &&Found| {
                other.device_id != program.device_id
                    && other.name.eq_ignore_ascii_case(&program.name)
            };
            let mut computer = program.name.clone();
            if found.iter().any(twin) {
                computer = format!("{computer}#{:04x}", program.device_id >> 48);
            }
            for record in &program.records {
                map.add(program, &computer, record);
            }
        }
        map.sort();
        map
    }

    fn add(&mut self, program: &Found, computer: &str, record: &Record) {
        match record {
            &Record::Source {
                stream_id,
                channels,
                running,
                ..
            } => self.sources.push(Source {
                name: place(computer, &stream_name(stream_id)),
                stream: StreamRef {
                    device_id: program.device_id,
                    stream_id,
                },
                computer: computer.to_owned(),
                channels,
                running,
            }),
            Record::Sink(sink) => self.sinks.push(Sink {
                name: place(computer, &sink_name(sink.sink_id)),
                device_id: program.device_id,
                port: program.port,
                record: sink.clone(),
                closed: false,
            }),
            Record::Name(_) | Record::Listener { .. } => {}
        }
    }

    pub fn sort(&mut self) {
        self.sources.sort_by(|a, b| a.name.cmp(&b.name));
        self.sinks.sort_by(|a, b| a.name.cmp(&b.name));
    }

    /// What a destination is connected to.
    pub fn wanted(&self, sink: &SinkRecord) -> String {
        let Some(stream) = sink.wanted else {
            return String::new();
        };
        let known = self.sources.iter().find(|source| source.stream == stream);
        known.map_or_else(
            || place(&sink.wanted_name, &stream_name(stream.stream_id)),
            |source| source.name.clone(),
        )
    }

    pub fn describe(&self, sink: &Sink) -> String {
        let wanted = self.wanted(&sink.record);
        let mut text = match (sink.closed, wanted.as_str()) {
            (true, "") => "closed, and not connected".to_owned(),
            (true, wanted) => format!("closed, and will play {wanted}"),
            (false, wanted) => explain_sink(sink.record.status, sink.record.reason, wanted),
        };
        if sink.record.locked {
            text += " (locked)";
        }
        text
    }
}

impl Source {
    pub fn describe(&self) -> String {
        match (self.running, self.channels) {
            (false, _) => "its audio device is not running".into(),
            (true, 1) => "1 channel".into(),
            (true, channels) => format!("{channels} channels"),
        }
    }
}

/// Finds what somebody typed: a full name such as `stage/console`, or only the name of
/// the computer if it has just one. `names` must not be empty.
pub fn choose(names: &[&str], typed: &str) -> Result<usize, String> {
    let typed = typed.trim().to_lowercase();
    let find = |is_it: &dyn Fn(&str) -> bool| -> Vec<usize> {
        let names = names.iter().enumerate();
        let matches = names.filter(|(_, name)| is_it(&name.to_lowercase()));
        matches.map(|(index, _)| index).collect()
    };
    let exact = find(&|name| name == typed);
    let found = if exact.is_empty() {
        find(&|name| {
            name.rsplit_once('/')
                .is_some_and(|(computer, _)| computer == typed)
        })
    } else {
        exact
    };
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err(format!(
            "there is no {typed:?} here. There is: {}",
            names.join(", ")
        )),
        several => {
            let several: Vec<_> = several.iter().map(|&index| names[index]).collect();
            Err(format!("which one: {}?", several.join(" or ")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use osa_protocol::{Outcome, SinkStatus};

    fn program(device_id: u64, name: &str, records: Vec<Record>) -> Found {
        Found {
            device_id,
            port: 1,
            run_id: 1,
            name: name.into(),
            sources: 0,
            sinks: 0,
            records,
            address: None,
        }
    }

    fn console() -> Record {
        Record::Source {
            stream_id: 0,
            channels: 48,
            running: true,
            sample_rate: 48_000,
            name: "console".into(),
        }
    }

    #[test]
    fn computers_with_the_same_name_can_be_told_apart() {
        let wanted = StreamRef {
            device_id: 2 << 48,
            stream_id: 0,
        };
        let inputs = Record::Sink(SinkRecord {
            sink_id: 0,
            channels: 48,
            status: SinkStatus::Playing,
            reason: Outcome::Ok,
            locked: true,
            revision: 1,
            wanted: Some(wanted),
            wanted_name: "Old".into(),
        });
        let found = [
            program(1 << 48, "Stage", vec![console()]),
            program(2 << 48, "stage", vec![console()]),
            program(3 << 48, "Studio", vec![inputs]),
        ];
        let map = Map::new(&found.iter().collect::<Vec<_>>());
        let names: Vec<_> = map.sources.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Stage#0001/console", "stage#0002/console"]);
        assert_eq!(map.sinks[0].name, "Studio/inputs");
        let text = map.describe(&map.sinks[0]);
        assert_eq!(text, "playing stage#0002/console (locked)");
        // Once it is gone, the saved name has to do.
        let map = Map::new(&[&found[2]]);
        assert_eq!(map.wanted(&map.sinks[0].record), "Old/console");
    }

    #[test]
    fn typed_names_are_found() {
        let names = ["Stage/console", "Studio/mix", "Studio/console"];
        assert_eq!(choose(&names, "STAGE"), Ok(0));
        assert_eq!(choose(&names, " studio/mix "), Ok(1));
        assert!(choose(&names, "studio").unwrap_err().contains(" or "));
        assert!(choose(&names, "stag").unwrap_err().contains("there is no"));
    }
}
