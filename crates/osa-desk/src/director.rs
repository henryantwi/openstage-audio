//! Keeps an eye on the whole system, and carries out changes one after another.

use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime};

use osa_control::{
    Connection, Controller, DELAYS_MS, MAX_PATCH, Order, Wanted, explain_outcome, place, sink_name,
    stream_name,
};
use osa_live::journal::{self, Severity};
use osa_live::settings::{Settings, Speakers, delay_of, save_delay};
use osa_live::{
    Computer, Desk, Port, device_id, folder, load_code, load_connection, save_connection,
};
use osa_protocol::{
    Connect, Health, MAX_LABEL_LEN, MAX_NAME_LEN, Message, Outcome, Record, SILENT, Setting,
    SinkRecord, SinkStatus, label_is_valid, name_is_valid,
};
use osa_transport::{DEFAULT_PORT, MIX_PORT};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::map::{Map, Sink, silent};
use crate::view::{Gone, Memory, Stranger, View, warnings};
use crate::{Id, Result};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// How often to look at this computer's files and network connections.
const LOOK_EVERY: Duration = Duration::from_secs(1);
const TICK: Duration = Duration::from_millis(5);
/// Everyone who is there has had several chances to say so by then.
const LEAST: Duration = Duration::from_millis(2200);
const MOST: Duration = Duration::from_secs(5);
/// The DAW's stream and its destination.
const MIX: u16 = 1;
const INPUTS: u16 = 0;
/// This computer's destinations, and the ports of the programs they belong to.
const LOCAL_SINKS: [(u16, u16, u16); 2] = [(INPUTS, DEFAULT_PORT, 48), (1, MIX_PORT, 2)];
/// As many names as surely fit in one packet.
const NAMES_AT_ONCE: usize = 32;

/// Something to change. Channels start at 0 here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Connect {
        destination: Id,
        /// None disconnects.
        source: Option<Id>,
        /// What the source was called, in case it is not there now.
        #[serde(default)]
        source_name: Option<String>,
        /// For each channel, the one of the source, or `osa_protocol::SILENT`. Empty if
        /// each one plays the one with the same number.
        #[serde(default)]
        patch: Vec<u16>,
        /// Only if the destination is still at this revision, so that this does not undo
        /// what somebody else has done since.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<u32>,
    },
    Delay {
        destination: Id,
        delay_ms: u16,
    },
    Lock {
        device: u64,
        locked: bool,
    },
    Rename {
        device: u64,
        name: String,
    },
    Names {
        source: Id,
        first: u16,
        names: Vec<String>,
    },
}

impl Change {
    /// Splits names into as many changes as it takes.
    pub fn names(source: Id, first: u16, names: Vec<String>) -> Vec<Self> {
        let parts = names.chunks(NAMES_AT_ONCE).enumerate();
        let change = |(part, names): (usize, &[String])| Self::Names {
            source,
            first: first + (part * NAMES_AT_ONCE) as u16,
            names: names.to_vec(),
        };
        parts.map(change).collect()
    }
}

/// A change that was carried out, or not.
#[derive(Clone, Debug, PartialEq)]
pub struct Done {
    pub number: u64,
    pub change: Change,
    /// What happened, or why it did not.
    pub result: std::result::Result<String, String>,
    /// The revision of the destination since then, if this connected one.
    pub revision: Option<u32>,
}

struct Task {
    number: u64,
    change: Change,
}

/// A task that waits for an answer.
struct Active {
    task: Task,
    /// What to say if it works, and what it is about.
    success: String,
    about: String,
    since: Instant,
}

/// What can happen when a change is started.
enum Start {
    Asked { success: String, about: String },
    Done(String),
}

pub struct Director {
    desk: Option<Desk>,
    problem: Option<String>,
    has_code: bool,
    code_changed: Option<(SystemTime, u64)>,
    me: u64,
    memory: Memory,
    /// What this computer is called, and whether it is locked.
    here: Option<Computer>,
    /// This computer's own destinations whose programs are closed.
    closed: Vec<Sink>,
    looked: Instant,
    epoch: Instant,
    /// How often to ask everybody, in seconds.
    pace: f64,
    queue: VecDeque<Task>,
    active: Option<Active>,
    done: Vec<Done>,
    numbers: u64,
}

impl Director {
    /// Asks each program this often how it is doing, in seconds.
    pub fn open(pace: f64) -> Result<Self> {
        let mut director = Self {
            desk: None,
            problem: None,
            has_code: false,
            code_changed: None,
            me: device_id()?,
            memory: Memory::default(),
            here: None,
            closed: Vec::new(),
            looked: Instant::now(),
            epoch: Instant::now(),
            pace,
            queue: VecDeque::new(),
            active: None,
            done: Vec::new(),
            numbers: 0,
        };
        director.open_desk();
        director.look_at_files();
        Ok(director)
    }

    pub fn this_device(&self) -> u64 {
        self.me
    }

    fn open_desk(&mut self) {
        self.code_changed = code_time();
        self.memory.clear();
        let code = load_code();
        self.problem = code.as_ref().err().map(|err| {
            format!("This computer's system code cannot be read. Enter it again. ({err})")
        });
        let key = code.ok().flatten().map(|code| code.key());
        self.has_code = key.is_some();
        // The old one first, or else both would answer for a moment.
        self.desk = None;
        match Desk::open(key) {
            Ok(mut desk) => {
                desk.controller.look_every(self.pace);
                self.desk = Some(desk);
            }
            Err(err) => self.problem = Some(format!("The network cannot be used: {err}")),
        }
    }

    /// Asks everybody this often from now on, in seconds.
    pub fn set_pace(&mut self, seconds: f64) {
        self.pace = seconds;
        if let Some(desk) = &mut self.desk {
            desk.controller.look_every(seconds);
        }
    }

    /// Does what is due, without waiting for anyone. Call this every few milliseconds.
    pub fn step(&mut self) {
        if let Some(desk) = &mut self.desk {
            desk.step();
        }
        if self.looked.elapsed() >= LOOK_EVERY {
            self.looked = Instant::now();
            // Not in the middle of something, which would then never be answered.
            if self.active.is_none() && (self.desk.is_none() || code_time() != self.code_changed) {
                self.open_desk();
            }
            if let Some(desk) = &mut self.desk {
                desk.refresh();
            }
            self.look_at_files();
        }
        self.finish_active();
        while self.active.is_none()
            && let Some(task) = self.queue.pop_front()
        {
            let mut task = task;
            if let Change::Connect {
                destination,
                expected_revision: revision @ None,
                ..
            } = &mut task.change
            {
                let now = find(&self.map(), *destination).map(|sink| sink.record.revision);
                *revision = now.ok();
            }
            match self.start(&task.change) {
                Ok(Start::Asked { success, about }) => {
                    self.active = Some(Active {
                        task,
                        success,
                        about,
                        since: Instant::now(),
                    });
                }
                Ok(Start::Done(text)) => self.finish(task, Ok(text)),
                Err(problem) => self.finish(task, Err(problem.to_string())),
            }
        }
    }

    /// Runs until `done` says so or the time is up. Returns whether it was done.
    pub fn run(&mut self, limit: Duration, mut done: impl FnMut(&mut Self) -> bool) -> bool {
        let started = Instant::now();
        loop {
            self.step();
            if done(self) {
                return true;
            }
            if started.elapsed() > limit {
                return false;
            }
            std::thread::sleep(TICK);
        }
    }

    /// Waits until everyone who is there has answered.
    pub fn look(&mut self) {
        let started = Instant::now();
        self.run(MOST, |director| {
            let answered = director.controller().is_none_or(|controller| {
                let mut found = controller.found();
                found.all(|found| !found.records.is_empty() && found.knows_labels())
            });
            started.elapsed() > LEAST && answered
        });
    }

    /// Takes on a change, and returns its number.
    pub fn give(&mut self, change: Change) -> u64 {
        self.numbers += 1;
        let number = self.numbers;
        self.queue.push_back(Task { number, change });
        number
    }

    /// What was finished since the last call.
    pub fn take_done(&mut self) -> Vec<Done> {
        std::mem::take(&mut self.done)
    }

    pub fn is_busy(&self) -> bool {
        self.active.is_some() || !self.queue.is_empty()
    }

    /// Makes a change and waits for the answer.
    pub fn change(&mut self, change: Change) -> Result<String> {
        let number = self.give(change);
        loop {
            self.step();
            let mine = self.done.iter().position(|done| done.number == number);
            if let Some(index) = mine {
                return self.done.remove(index).result.map_err(Into::into);
            }
            std::thread::sleep(TICK);
        }
    }

    pub fn controller(&self) -> Option<&Controller> {
        self.desk.as_ref().map(|desk| &desk.controller)
    }

    pub fn desk(&self) -> Option<&Desk> {
        self.desk.as_ref()
    }

    /// Everyone on the network, and this computer's own programs even if they are closed.
    pub fn map(&self) -> Map {
        let found: Vec<_> = self
            .controller()
            .into_iter()
            .flat_map(Controller::found)
            .collect();
        let here = self.here.as_ref().map(|here| (self.me, here));
        let mut map = Map::new(&found, here);
        let me = map.computers.iter().find(|c| c.device_id == self.me);
        let me = me.map_or_else(String::new, |me| me.name.clone());
        for closed in &self.closed {
            let open = |sink: &Sink| {
                let id = |sink: &Sink| (sink.device_id, sink.record.sink_id);
                id(sink) == id(closed)
            };
            if !map.sinks.iter().any(open) {
                map.sinks.push(Sink {
                    name: place(&me, &sink_name(closed.record.sink_id)),
                    ..closed.clone()
                });
            }
        }
        map.sort();
        map
    }

    pub fn view(&mut self) -> View {
        let map = self.map();
        let now = self.epoch.elapsed().as_secs_f64();
        let desk = self.desk.as_ref();
        let left = |device, port| {
            let Some(controller) = desk.map(|desk| &desk.controller) else {
                return Gone::Lost;
            };
            let id = (device, port);
            if controller.found().any(|f| (f.device_id, f.port) == id) {
                Gone::Silent
            } else if controller.said_goodbye(device, port) {
                Gone::Closed
            } else {
                Gone::Lost
            }
        };
        let mut view = self.memory.view(&map, self.me, now, &left);
        view.has_code = self.has_code;
        view.problem.clone_from(&self.problem);
        let strangers = self
            .controller()
            .into_iter()
            .flat_map(Controller::strangers);
        // They show up once for each of their programs.
        for stranger in strangers.filter(|stranger| stranger.device_id != self.me) {
            let stranger = Stranger {
                name: stranger.name.clone(),
                has_code: stranger.has_key,
            };
            if !view.strangers.contains(&stranger) {
                view.strangers.push(stranger);
            }
        }
        let silent = self.desk.as_ref().map(|desk| silent(desk, self.me));
        view.warnings = warnings(&view, &map, &silent.unwrap_or_default());
        view
    }

    /// Stops showing a computer that is not there any more.
    pub fn forget(&mut self, device: u64) {
        self.memory.forget(device);
    }

    fn look_at_files(&mut self) {
        // It can be unreadable for a moment, and then the last one counts.
        if let Ok(here) = Computer::load() {
            self.here = Some(here);
        }
        self.closed = closed_sinks(self.me).unwrap_or_default();
    }

    fn finish_active(&mut self) {
        let Some(active) = &self.active else { return };
        let outcome = self.controller().and_then(Controller::outcome);
        let result = match outcome {
            Some(Outcome::Ok) => Ok(active.success.clone()),
            Some(outcome) => {
                let why = explain_outcome(outcome);
                Err(format!("{} was not changed: {why}", active.about))
            }
            None if active.since.elapsed() > ANSWER_TIMEOUT => Err(format!(
                "{} did not answer. It may have changed or not",
                active.about
            )),
            None => return,
        };
        if let Some(active) = self.active.take() {
            // Or else it would still be carried out when somebody comes back much later.
            if let Some(desk) = &mut self.desk {
                desk.controller.cancel();
            }
            self.finish(active.task, result);
        }
    }

    fn finish(&mut self, task: Task, result: std::result::Result<String, String>) {
        let (level, message) = match &result {
            Ok(text) => (Severity::Info, text),
            Err(problem) => (Severity::Warning, problem),
        };
        let data = json!({"change": task.change, "worked": result.is_ok()});
        journal::write(level, "change", message, data);
        let revision = match &task.change {
            Change::Connect {
                expected_revision, ..
            } if result.is_ok() => expected_revision.map(|revision| revision.wrapping_add(1)),
            _ => None,
        };
        self.done.push(Done {
            number: task.number,
            change: task.change,
            result,
            revision,
        });
    }

    /// Sends an instruction to a program.
    fn ask(&mut self, device_id: u64, port: u16, message: Message) -> Result<()> {
        let desk = self.desk.as_mut().ok_or("the network cannot be used")?;
        let now = desk.now();
        let order = Order {
            device_id,
            port,
            message,
        };
        desk.controller.give(order, now);
        Ok(())
    }

    /// Any program of a computer that is new enough for settings.
    fn program_of(&self, device: u64) -> Result<(u16, String)> {
        let is_new = |record: &Record| matches!(record, Record::Program(_));
        let found = self.controller().into_iter().flat_map(Controller::found);
        let found: Vec<_> = found.filter(|found| found.device_id == device).collect();
        let new = found.iter().find(|found| found.records.iter().any(is_new));
        match (new, found.first()) {
            (Some(program), _) => Ok((program.port, program.name.clone())),
            (None, Some(old)) => Err(format!(
                "{} runs an older version. Run the newest installer there",
                old.name
            )
            .into()),
            (None, None) => Err("no OSA program runs on that computer now".into()),
        }
    }

    fn start(&mut self, change: &Change) -> Result<Start> {
        match change {
            Change::Connect {
                destination,
                source,
                source_name,
                patch,
                expected_revision,
            } => self.connect(
                *destination,
                *source,
                source_name.as_deref(),
                patch,
                *expected_revision,
            ),
            Change::Delay {
                destination,
                delay_ms,
            } => {
                let map = self.map();
                let sink = find(&map, *destination)?;
                let least = least_delay_ms(sink);
                if !(least..=*DELAYS_MS.end()).contains(delay_ms) {
                    let most = DELAYS_MS.end();
                    return Err(format!("the waiting time can be {least} to {most} ms").into());
                }
                if sink.closed {
                    if sink.record.locked {
                        let why = explain_outcome(Outcome::Locked);
                        return Err(format!("{} was not changed: {why}", sink.name).into());
                    }
                    save_delay(sink.record.sink_id, *delay_ms)?;
                    let name = &sink.name;
                    let text = format!("{name} will wait {delay_ms} ms when it is opened");
                    self.look_at_files();
                    return Ok(Start::Done(text));
                }
                let setting = Setting::Delay {
                    sink_id: sink.record.sink_id,
                    delay_ms: *delay_ms,
                };
                self.ask(sink.device_id, sink.port, Message::Set(setting))?;
                Ok(Start::Asked {
                    success: format!("{} waits {delay_ms} ms now", sink.name),
                    about: sink.name.clone(),
                })
            }
            &Change::Lock { device, locked } => {
                let state = if locked {
                    "locked"
                } else {
                    "not locked any more"
                };
                if device == self.me {
                    Computer::change(|computer| computer.locked = locked)?;
                    self.look_at_files();
                    let name = Computer::load()?.name;
                    return Ok(Start::Done(format!("{name} is {state}")));
                }
                let (port, name) = self.program_of(device)?;
                self.ask(device, port, Message::Set(Setting::Locked(locked)))?;
                Ok(Start::Asked {
                    success: format!("{name} is {state}"),
                    about: name,
                })
            }
            Change::Rename { device, name } => {
                let name = name.trim();
                check_name(name)?;
                if *device == self.me {
                    Computer::change(|computer| name.clone_into(&mut computer.name))?;
                    self.look_at_files();
                    return Ok(Start::Done(format!("This computer is now called {name}")));
                }
                let (port, old) = self.program_of(*device)?;
                let message = Message::Set(Setting::Name(name.to_owned()));
                self.ask(*device, port, message)?;
                Ok(Start::Asked {
                    success: format!("{old} is now called {name}"),
                    about: old,
                })
            }
            Change::Names {
                source,
                first,
                names,
            } => {
                if !names.iter().all(|name| label_is_valid(name)) {
                    let problem = format!("a channel's name has up to {MAX_LABEL_LEN} letters");
                    return Err(problem.into());
                }
                let map = self.map();
                let found = map.sources.iter().find(|s| s.stream == source.stream());
                let found = found.ok_or("that is not there any more")?;
                if !found.modern {
                    let problem = "runs an older version. Run the newest installer there";
                    return Err(format!("{} {problem}", found.name).into());
                }
                let message = Message::Set(Setting::Labels {
                    stream_id: source.number,
                    first: *first,
                    labels: names.clone(),
                });
                self.ask(source.device, found.port, message)?;
                let success = match names.as_slice() {
                    [name] if name.is_empty() => {
                        format!("Channel {} of {} has no name now", first + 1, found.name)
                    }
                    [name] => format!("Channel {} of {} is {name} now", first + 1, found.name),
                    _ => format!("The channels of {} have new names", found.name),
                };
                Ok(Start::Asked {
                    success,
                    about: found.name.clone(),
                })
            }
        }
    }

    fn connect(
        &mut self,
        destination: Id,
        source: Option<Id>,
        source_name: Option<&str>,
        patch: &[u16],
        expected_revision: Option<u32>,
    ) -> Result<Start> {
        let map = self.map();
        let sink = find(&map, destination)?;
        let expected_revision = expected_revision.unwrap_or(sink.record.revision);
        if patch.len() > MAX_PATCH {
            return Err("that patch has too many channels".into());
        }
        let too_high = |&channel: &u16| channel != SILENT && usize::from(channel) >= MAX_PATCH;
        if patch.iter().any(too_high) {
            let problem = format!("only the first {MAX_PATCH} channels of a source can be chosen");
            return Err(problem.into());
        }
        if !patch.is_empty() && sink.patch.is_none() {
            let problem = "runs an older version, which cannot patch channels";
            return Err(format!("{} {problem}", sink.name).into());
        }
        let howls = Id {
            device: destination.device,
            number: MIX,
        };
        if destination.number == INPUTS && source == Some(howls) {
            return Err(
                "that would send the DAW's mix back into its own inputs, which howls".into(),
            );
        }
        let known = source.and_then(|id| map.sources.iter().find(|s| s.stream == id.stream()));
        // The computer's name, which is saved for when it is gone.
        let computer = match (known, source_name) {
            (Some(source), _) => source.computer.clone(),
            (None, Some(name)) => {
                let computer = name.rsplit_once('/').map_or(name, |(computer, _)| computer);
                let mut end = computer.len().min(MAX_NAME_LEN);
                while !computer.is_char_boundary(end) {
                    end -= 1;
                }
                computer[..end].to_owned()
            }
            (None, None) => sink.record.wanted_name.clone(),
        };
        let name = source.map(|id| place(&computer, &stream_name(id.number)));
        let success = match &name {
            None => format!("{} is disconnected", sink.name),
            Some(name) if sink.record.wanted == source.map(Id::stream) => {
                format!("{} was patched to {name}", sink.name)
            }
            Some(name) => format!("{} is connected to {name}", sink.name),
        };
        let computer = if source.is_some() {
            computer
        } else {
            String::new()
        };
        if sink.closed {
            if expected_revision != sink.record.revision {
                let why = explain_outcome(Outcome::Changed);
                return Err(format!("{} was not changed: {why}", sink.name).into());
            }
            change_closed(sink, source, computer, patch)?;
            self.look_at_files();
            return Ok(Start::Done(match name {
                Some(name) => format!("{} will play {name} when it is opened", sink.name),
                None => success,
            }));
        }
        let message = Message::Connect(Connect {
            sink_id: sink.record.sink_id,
            expected_revision,
            source: source.map(Id::stream),
            name: computer,
            patch: patch.to_vec(),
        });
        self.ask(sink.device_id, sink.port, message)?;
        Ok(Start::Asked {
            success,
            about: sink.name.clone(),
        })
    }
}

fn find(map: &Map, id: Id) -> Result<&Sink> {
    let is_it = |sink: &&Sink| (sink.device_id, sink.record.sink_id) == (id.device, id.number);
    let sink = map.sinks.iter().find(is_it);
    sink.ok_or_else(|| "that is not running now".into())
}

/// The shortest delay that works there, as far as anybody knows.
pub(crate) fn least_delay_ms(sink: &Sink) -> u16 {
    let least = sink.health.map_or(0, |health| health.least_delay_ms);
    match sink.record.sink_id {
        INPUTS => least.max(*DELAYS_MS.start()),
        _ => least.max(Speakers::LEAST_DELAY_MS),
    }
}

/// Whether a computer can be called like this.
pub fn check_name(name: &str) -> std::result::Result<(), String> {
    if name.is_empty() || !name_is_valid(name) || name.contains(['/', '#']) {
        return Err(format!(
            "a name has 1 to {MAX_NAME_LEN} letters, without / and #"
        ));
    }
    Ok(())
}

fn code_time() -> Option<(SystemTime, u64)> {
    let path = folder().ok()?.join("system-code.bin");
    let file = std::fs::metadata(path).ok()?;
    Some((file.modified().ok()?, file.len()))
}

/// What this computer's destinations will play when their programs are opened.
fn closed_sinks(me: u64) -> Result<Vec<Sink>> {
    let computer = Computer::load()?;
    // Without a valid file, the driver does not start at all.
    let settings = Settings::load().unwrap_or_default();
    let mut sinks = Vec::new();
    for (sink_id, usual_port, channels) in LOCAL_SINKS {
        // Once it was connected, or else the driver has been used here.
        let file = match sink_id {
            INPUTS => "status.txt".to_owned(),
            _ => format!("connection-{sink_id}.txt"),
        };
        if !folder()?.join(file).exists() {
            continue;
        }
        let Ok(connection) = load_connection(sink_id) else {
            continue;
        };
        let (port, by_hand) = match sink_id {
            INPUTS => (settings.port, settings.from.is_some()),
            _ => (usual_port, false),
        };
        let status = if by_hand {
            SinkStatus::Manual
        } else {
            SinkStatus::Idle
        };
        sinks.push(Sink {
            name: place(&computer.name, &sink_name(sink_id)),
            device_id: me,
            port,
            record: SinkRecord {
                sink_id,
                channels,
                status,
                reason: Outcome::Ok,
                locked: computer.locked,
                revision: connection.revision,
                wanted: connection.wanted.as_ref().map(|wanted| wanted.stream),
                wanted_name: connection.wanted.map_or_else(String::new, |w| w.name),
            },
            patch: Some(connection.patch),
            health: delay_of(sink_id).map(|delay_ms| Health {
                sink_id,
                delay_ms,
                adjustable: true,
                ..Health::default()
            }),
            levels: Vec::new(),
            closed: true,
        });
    }
    Ok(sinks)
}

/// Changes what a program on this computer will play when it is started.
fn change_closed(sink: &Sink, source: Option<Id>, name: String, patch: &[u16]) -> Result<()> {
    let refusal = if sink.record.status == SinkStatus::Manual {
        Some(Outcome::Manual)
    } else if sink.record.locked {
        Some(Outcome::Locked)
    } else {
        None
    };
    if let Some(refusal) = refusal {
        let why = explain_outcome(refusal);
        return Err(format!("{} was not changed: {why}", sink.name).into());
    }
    // While we have the port, the program cannot start and write the same file.
    let _closed = Port::open(([0, 0, 0, 0], sink.port).into()).map_err(|_| {
        format!(
            "{} was not changed, because another program uses its port: one that is just \
             starting, an older version, or osa-receive. Close it, or try again in a moment",
            sink.name
        )
    })?;
    let connection = Connection {
        revision: sink.record.revision.wrapping_add(1),
        wanted: source.map(|source| Wanted {
            stream: source.stream(),
            name,
            address: None,
        }),
        patch: osa_control::tidy_patch(patch, sink.record.channels),
    };
    Ok(save_connection(sink.record.sink_id, &connection)?)
}
