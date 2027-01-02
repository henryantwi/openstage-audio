//! Who is there, in a form that people can choose from.

use std::net::SocketAddrV4;

use osa_control::{Found, explain_sink, place, sink_name, stream_name};
use osa_live::{Computer as Here, Desk};
use osa_protocol::{
    Health, Level, LevelsOf, Outcome, Patch, Program, Record, SinkRecord, SinkStatus, StreamRef,
};

use crate::Id;

/// Something that can be heard.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub name: String,
    pub stream: StreamRef,
    pub port: u16,
    /// What its computer is called.
    pub computer: String,
    pub channels: u16,
    pub running: bool,
    /// What its channels are called.
    pub labels: Vec<String>,
    pub levels: Vec<Level>,
    pub listeners: Vec<Id>,
    /// Whether its program is new enough to let its channels have names.
    pub modern: bool,
}

/// Something that can play.
#[derive(Clone, Debug, PartialEq)]
pub struct Sink {
    pub name: String,
    pub device_id: u64,
    pub port: u16,
    pub record: SinkRecord,
    /// None if its program is too old for patching.
    pub patch: Option<Patch>,
    pub health: Option<Health>,
    pub levels: Vec<Level>,
    /// The program that plays is closed. It is on this computer though, so what it
    /// will play can be changed.
    pub closed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Computer {
    pub device_id: u64,
    pub name: String,
    pub locked: bool,
    pub version: Option<[u16; 3]>,
    pub address: Option<SocketAddrV4>,
    /// The ports of its programs.
    pub ports: Vec<u16>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Map {
    pub computers: Vec<Computer>,
    pub sources: Vec<Source>,
    pub sinks: Vec<Sink>,
}

/// Computers that were found, but have a program that does not answer.
pub fn silent(desk: &Desk, me: u64) -> Vec<String> {
    let found = desk.controller.found();
    let silent = found.filter(|found| found.device_id != me && found.records.is_empty());
    unique(silent.map(|found| found.name.as_str()))
}

/// Names in order, each only once.
pub fn unique<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut names: Vec<_> = names.map(str::to_owned).collect();
    names.sort_unstable();
    names.dedup();
    names
}

impl Map {
    /// Shows the programs that were found, and this computer even if it runs none.
    pub fn new(found: &[&Found], here: Option<(u64, &Here)>) -> Self {
        let mut map = Self::default();
        let mut names: Vec<_> = found.iter().map(|f| (f.device_id, &f.name)).collect();
        names.extend(here.map(|(device_id, here)| (device_id, &here.name)));
        let unique = |device_id: u64, name: &str| {
            let is_twin = |&(other, same): &(u64, &String)| {
                other != device_id && same.eq_ignore_ascii_case(name)
            };
            if names.iter().any(is_twin) {
                format!("{name}#{:04x}", device_id >> 48)
            } else {
                name.to_owned()
            }
        };
        for program in found {
            let computer = unique(program.device_id, &program.name);
            map.add_computer(program, &computer);
            for record in &program.records {
                map.add(program, &computer, record);
            }
        }
        if let Some((device_id, here)) = here
            && !map.computers.iter().any(|c| c.device_id == device_id)
        {
            map.computers.push(Computer {
                device_id,
                name: unique(device_id, &here.name),
                locked: here.locked,
                version: Some(osa_control::version()),
                address: None,
                ports: Vec::new(),
            });
        }
        map.sort();
        map
    }

    fn add_computer(&mut self, program: &Found, name: &str) {
        let version = version(program);
        let locked = program.records.iter().any(|record| match record {
            Record::Program(program) => program.locked,
            Record::Sink(sink) => sink.locked,
            _ => false,
        });
        let mut known = self.computers.iter_mut();
        let known = known.find(|c| c.device_id == program.device_id);
        if let Some(computer) = known {
            computer.locked |= locked;
            computer.address = computer.address.or(program.address);
            computer.ports.push(program.port);
            // The oldest, as that is the one to look after.
            computer.version = computer.version.zip(version).map(|(a, b)| a.min(b));
        } else {
            self.computers.push(Computer {
                device_id: program.device_id,
                name: name.to_owned(),
                locked,
                version,
                address: program.address,
                ports: vec![program.port],
            });
        }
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
                port: program.port,
                computer: computer.to_owned(),
                channels,
                running,
                labels: program.labels.clone(),
                levels: levels(program, LevelsOf::Stream(stream_id)),
                listeners: listeners(program, stream_id),
                modern: version(program).is_some(),
            }),
            Record::Sink(sink) => self.sinks.push(Sink {
                name: place(computer, &sink_name(sink.sink_id)),
                device_id: program.device_id,
                port: program.port,
                record: sink.clone(),
                patch: program.records.iter().find_map(|record| match record {
                    Record::Patch { sink_id, patch } if *sink_id == sink.sink_id => {
                        Some(patch.clone())
                    }
                    _ => None,
                }),
                health: program.records.iter().find_map(|record| match record {
                    Record::Health(health) if health.sink_id == sink.sink_id => Some(*health),
                    _ => None,
                }),
                levels: levels(program, LevelsOf::Sink(sink.sink_id)),
                closed: false,
            }),
            _ => {}
        }
    }

    pub fn sort(&mut self) {
        self.computers.sort_by(|a, b| a.name.cmp(&b.name));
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
            (true, _) if sink.record.status == SinkStatus::Manual => {
                format!(
                    "closed, and {}",
                    explain_sink(SinkStatus::Manual, Outcome::Ok, "")
                )
            }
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

/// Older programs do not say.
fn version(program: &Found) -> Option<[u16; 3]> {
    program.records.iter().find_map(|record| match record {
        Record::Program(Program { version, .. }) => Some(*version),
        _ => None,
    })
}

fn levels(program: &Found, wanted: LevelsOf) -> Vec<Level> {
    let levels = program.records.iter().find_map(|record| match record {
        Record::Levels { of, levels } if *of == wanted => Some(levels.clone()),
        _ => None,
    });
    levels.unwrap_or_default()
}

fn listeners(program: &Found, stream: u16) -> Vec<Id> {
    let records = program.records.iter();
    let listener = records.filter_map(|record| match record {
        &Record::Listener {
            stream_id,
            sink_id,
            device_id,
        } if stream_id == stream => Some(Id {
            device: device_id,
            number: sink_id,
        }),
        _ => None,
    });
    listener.collect()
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
    use osa_protocol::Announcement;

    use super::*;

    fn program(device_id: u64, name: &str, records: Vec<Record>) -> Found {
        let announcement = Announcement {
            device_id,
            key_tag: 1,
            run_id: 1,
            address: "10.0.0.1:1".parse().unwrap(),
            asking: false,
            leaving: false,
            sources: 0,
            sinks: 0,
            revision: 0,
            name: name.into(),
        };
        let mut found = Found::new(&announcement);
        found.records = records;
        found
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
        let map = Map::new(&found.iter().collect::<Vec<_>>(), None);
        let names: Vec<_> = map.sources.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Stage#0001/console", "stage#0002/console"]);
        assert_eq!(map.sinks[0].name, "Studio/inputs");
        let text = map.describe(&map.sinks[0]);
        assert_eq!(text, "playing stage#0002/console (locked)");
        // Once it is gone, the saved name has to do.
        let here = Here {
            name: "studio".into(),
            locked: false,
        };
        let map = Map::new(&[&found[2]], Some((4 << 48, &here)));
        assert_eq!(map.wanted(&map.sinks[0].record), "Old/console");
        // This computer runs nothing, and is called like the other one.
        let names: Vec<_> = map.computers.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Studio#0003", "studio#0004"]);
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
