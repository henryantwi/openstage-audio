//! Finds other programs and keeps the connections to them, on threads of its own.

use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::mpsc::{self, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use osa_control::{
    Action, Gate, KeyState, Node, NodeConfig, NodeStatus, Save, SinkConfig, SourceConfig, level_of,
};
use osa_protocol::{Health, MAX_PACKET_LEN, Outcome};
use osa_transport::Levels;
use serde_json::{Map, Value, json};
use socket2::{Domain, Protocol, Socket, Type};

use crate::adapters::{adapters, discovery_port};
use crate::journal::{self, Severity};
use crate::port::{Letter, Port, lock};
use crate::report::{Pauses, Reporter, Scene, SourceScene};
use crate::store::{self, Computer};
use crate::{device_id, random_id, settings};

/// How often to look for work when nothing arrives.
const TICK: Duration = Duration::from_millis(20);
/// How often to look whether files or network connections have changed.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// How often to look how loud the audio is, in seconds.
const MEASURE_EVERY: f64 = 0.1;
/// How often to try again if the discovery port cannot be opened.
const REOPEN_EVERY: f64 = 5.0;
/// The most announcements to read in a row, so that a flood cannot hold up the rest.
const MAX_ANNOUNCEMENTS: usize = 32;
/// Room for a flood until the next look.
const DISCOVERY_BUFFER: usize = 1 << 20;

/// A place that audio can go to.
#[derive(Clone, Copy, Debug)]
pub struct SinkSetup {
    pub sink_id: u16,
    pub channels: u16,
    /// Only accept audio from this computer, whatever the network says.
    pub from: Option<IpAddr>,
    /// Whether the delay comes from a settings file, where others can change it.
    pub adjustable: bool,
    /// The shortest delay that works.
    pub least_delay_ms: u16,
}

#[derive(Clone, Debug)]
pub struct NetworkConfig {
    /// What the program is called in reports and logs.
    pub program: &'static str,
    /// The program's own UDP port. 0 takes any free one.
    pub port: u16,
    pub sink: Option<SinkSetup>,
    pub source: Option<SourceConfig>,
}

/// Says goodbye and frees the port when dropped.
pub struct Network {
    core: Arc<Core>,
    port: Port,
    /// Ending this ends the thread that reads and writes files.
    files: Option<mpsc::Sender<Job>>,
    threads: Vec<JoinHandle<()>>,
}

/// Something to write to disk, and its number.
type Job = (u64, Save);

/// What the threads share.
struct Core {
    quit: AtomicBool,
    epoch: Instant,
    node: Mutex<Node>,
    wires: Wires,
    program: &'static str,
    sink: Option<SinkSetup>,
    stream_id: Option<u16>,
    port: u16,
    device_id: u64,
    notes: Mutex<Map<String, Value>>,
}

/// How a node's decisions are carried out.
struct Wires {
    socket: Arc<UdpSocket>,
    discovery: Mutex<Option<UdpSocket>>,
    port: Arc<crate::port::Shared>,
    targets: Arc<crate::send::Targets>,
    sent_levels: Arc<Levels>,
    files: Mutex<Option<mpsc::Sender<Job>>>,
    epoch: Instant,
}

/// Opens the port that all programs share. Only broadcasts reach all of them.
pub(crate) fn open_discovery() -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.set_broadcast(true)?;
    socket.set_recv_buffer_size(DISCOVERY_BUFFER)?;
    let address = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, discovery_port());
    socket.bind(&SocketAddr::from(address).into())?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

/// Passes on what has arrived on the discovery port. Returns whether there may be more.
pub(crate) fn read_discovery(
    socket: &UdpSocket,
    mut take: impl FnMut(&[u8], SocketAddrV4),
) -> bool {
    let mut bytes = [0; MAX_PACKET_LEN];
    for _ in 0..MAX_ANNOUNCEMENTS {
        match socket.recv_from(&mut bytes) {
            Ok((length, SocketAddr::V4(from))) => take(&bytes[..length], from),
            Err(err) if err.kind() == ErrorKind::WouldBlock => return false,
            // Such as a packet that is too long. There may be more behind it.
            Ok(_) | Err(_) => {}
        }
    }
    true
}

impl Wires {
    fn perform(&self, actions: Vec<Action>) {
        for action in actions {
            match action {
                // What gets lost is sent again, so errors do not matter.
                Action::Send { to, packet } => drop(self.socket.send_to(&packet, to)),
                Action::Broadcast { to, packet } => {
                    if let Some(discovery) = &*lock(&self.discovery) {
                        let _ = discovery.send_to(&packet, (to, discovery_port()));
                    }
                }
                Action::Gate(gate) => self.port.set_gate(gate),
                Action::Targets(targets) => {
                    let time = |seconds| self.epoch + Duration::from_secs_f64(seconds);
                    let targets = targets.iter();
                    let leased = targets.map(|t| (t.address.into(), time(t.until)));
                    self.targets.set_leased(leased.collect());
                }
                Action::Save { id, what } => {
                    if let Some(files) = &*lock(&self.files) {
                        let _ = files.send((id, what));
                    }
                }
            }
        }
    }
}

impl Core {
    fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    /// Decisions are carried out before anyone else can make new ones, so that they
    /// stay in order. Nothing in here waits.
    fn with_node(&self, work: impl FnOnce(&mut Node, f64, &mut Vec<Action>)) {
        let mut node = lock(&self.node);
        let mut actions = Vec::new();
        work(&mut node, self.now(), &mut actions);
        self.wires.perform(actions);
        self.wires.port.set_patch(node.playing_patch());
    }

    /// Talks to the others.
    fn talk(&self) {
        let port = &self.wires.port;
        let mut reopen = f64::NEG_INFINITY;
        let mut wait = TICK;
        let mut measured = f64::NEG_INFINITY;
        while !self.quit.load(Acquire) {
            if lock(&self.wires.discovery).is_none() && self.now() > reopen {
                reopen = self.now() + REOPEN_EVERY;
                *lock(&self.wires.discovery) = open_discovery().ok();
            }
            if let Some(Letter { from, bytes }) = port.mailbox.take(wait) {
                self.with_node(|node, now, out| node.receive(&bytes, from, now, out));
            }
            let mut heard = Vec::new();
            wait = TICK;
            if let Some(discovery) = &*lock(&self.wires.discovery)
                && read_discovery(discovery, |bytes, from| heard.push((bytes.to_vec(), from)))
            {
                // During a flood, real announcements would get lost while this waits.
                wait = Duration::ZERO;
            }
            if self.now() - measured >= MEASURE_EVERY {
                measured = self.now();
                self.measure();
            }
            self.with_node(|node, now, out| {
                for (bytes, from) in heard {
                    node.receive(&bytes, from, now, out);
                }
                if port.unknown_session.swap(false, Relaxed) {
                    node.unknown_session(now);
                }
                node.poll(now, port.audio_arrives(), out);
                port.mailbox.set_friends(node.friends());
            });
        }
        self.with_node(|node, now, out| node.stop(now, out));
    }

    /// Notes how loud the audio is.
    fn measure(&self) {
        let levels = |levels: &Levels, channels: usize| -> Vec<_> {
            levels.take(channels).into_iter().map(level_of).collect()
        };
        let listening = self.wires.port.listening();
        let played = listening.map(|l| levels(&l.levels, l.controls.channels()));
        let mut node = lock(&self.node);
        let source = node.source().filter(|(.., running)| *running);
        let channels = source.map_or(0, |(_, channels, _)| channels);
        let sent = levels(&self.wires.sent_levels, channels.into());
        node.note_levels(&sent, &played.unwrap_or_default(), self.now());
    }

    /// How well the audio arrives.
    fn health(&self, sink: &SinkSetup, pauses: &mut Pauses) -> Health {
        let port = &self.wires.port;
        let mut health = Health {
            sink_id: sink.sink_id,
            // Also before its audio device is open.
            delay_ms: port.delay().map_or(0, |delay| delay.as_millis() as u16),
            least_delay_ms: sink.least_delay_ms,
            adjustable: sink.adjustable,
            ..Health::default()
        };
        let Some(listening) = port.listening() else {
            return health;
        };
        let milliseconds = |frames: u64| frames / 48;
        let small = |number: u64| u32::try_from(number).unwrap_or(u32::MAX);
        let (player, requests) = (&listening.stats.player, &listening.stats.requests);
        let pause = listening.stats.longest_pause.swap(0, Relaxed) / 1000;
        let playing = player.playing.load(Relaxed);
        let quiet = port.quiet_for().filter(|_| playing);
        let quiet = quiet.map_or(0, |quiet| quiet.as_millis() as u64);
        health.longest_pause_ms = pauses.note(pause.max(quiet));
        health.received = small(player.received.load(Relaxed));
        health.missing = small(player.lost.load(Relaxed));
        health.late = small(player.late.load(Relaxed));
        health.recovered = small(requests.recovered.load(Relaxed));
        health.silent_ms = small(milliseconds(player.silent_frames.load(Relaxed)));
        health.jumps = small(player.jumps.load(Relaxed));
        health.played_seconds = small(milliseconds(player.played_frames.load(Relaxed)) / 1000);
        health
    }

    /// Everything that a report shows.
    fn scene(&self, computer: &Computer) -> Scene {
        let node = lock(&self.node);
        let now = self.now();
        let (source_levels, sink_levels) = node.levels(now);
        let source = node
            .source()
            .map(|(stream_id, channels, running)| SourceScene {
                stream_id,
                running,
                channels,
                labels: node.labels().to_vec(),
                levels: source_levels,
            });
        let sink = self.sink.map(|_| {
            let patch = node.patch().to_vec();
            (*node.health(), patch, sink_levels)
        });
        Scene {
            status: node.status(now),
            name: computer.name.clone(),
            locked: computer.locked,
            port: self.port,
            sink,
            source,
            stray: self.wires.port.stray().map(|stray| stray.ip().to_string()),
            notes: lock(&self.notes).clone(),
        }
    }

    /// Reads and writes files and looks at the network adapters. Any of that can take
    /// long, and must not hold up the thread that keeps connections alive.
    fn keep_files(&self, jobs: &mpsc::Receiver<Job>) {
        // Another program, such as a virus scanner, can have a file open for a moment.
        // So whatever cannot be read is tried again until it can.
        let mut knows_connection = self.load_connection();
        let mut code_changed = None;
        let (mut labels_changed, mut delay_changed) = (None, None);
        let (mut reporter, mut pauses) = (Reporter::new(self.program), Pauses::default());
        let mut computer = Computer {
            name: String::new(),
            locked: false,
        };
        let mut reported = None::<Instant>;
        loop {
            knows_connection = knows_connection || self.load_connection();
            if let Ok(now) = Computer::load() {
                lock(&self.node).set_computer(now.name.clone(), now.locked);
                computer = now;
            }
            if let Some(stream_id) = self.stream_id {
                let changed = store::labels_path(stream_id).ok().and_then(time_of);
                if labels_changed != Some(changed)
                    && let Ok(labels) = store::load_labels(stream_id)
                {
                    labels_changed = Some(changed);
                    lock(&self.node).set_labels(labels);
                }
            }
            if let Some(sink) = self.sink.filter(|sink| sink.adjustable) {
                let delay = settings::delay_of(sink.sink_id);
                if delay.is_some() && delay != delay_changed {
                    delay_changed = delay;
                    let delay = delay.unwrap_or_default().max(sink.least_delay_ms);
                    let port = &self.wires.port;
                    port.set_delay(Duration::from_millis(delay.into()));
                }
            }
            let adapters = adapters();
            self.with_node(|node, _, _| node.set_adapters(adapters));
            // Only when the file changes, since unsealing it takes a while.
            let changed = store::code_path().ok().and_then(time_of);
            if code_changed != Some(changed) {
                let key = store::key_state();
                code_changed = (!matches!(key, KeyState::Unreadable)).then_some(changed);
                self.with_node(|node, _, out| node.set_key(key, out));
            }
            if reported.is_none_or(|at| at.elapsed() >= LOOK_EVERY - TICK) {
                reported = Some(Instant::now());
                if let Some(sink) = &self.sink {
                    let health = self.health(sink, &mut pauses);
                    lock(&self.node).set_health(health);
                }
                reporter.look(self.scene(&computer));
                crate::stop::look(self.program);
            }
            match jobs.recv_timeout(LOOK_EVERY) {
                Ok((id, what)) => knows_connection |= self.save(id, &what),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Returns whether the program knows now what it should play.
    fn load_connection(&self) -> bool {
        let Some(sink) = self.sink else {
            return true;
        };
        let connection = store::load_connection(sink.sink_id).ok();
        lock(&self.node).set_connection(connection)
    }

    /// Returns whether that was a connection, and it worked.
    fn save(&self, id: u64, what: &Save) -> bool {
        let missing = || io::Error::from(ErrorKind::NotFound);
        let free = matches!(what, Save::Address(_) | Save::Locked(_));
        // Somebody may have locked it a moment ago, in another program.
        if !free && Computer::load().is_ok_and(|computer| computer.locked) {
            self.with_node(|node, now, out| node.saved(id, Outcome::Locked, now, out));
            return false;
        }
        let sink_id = self.sink.map(|sink| sink.sink_id).ok_or_else(missing);
        let result = match what {
            Save::Connection(connection) | Save::Address(connection) => {
                sink_id.and_then(|sink_id| store::save_connection(sink_id, connection))
            }
            Save::Name(name) => Computer::change(|computer| computer.name.clone_from(name)),
            Save::Locked(locked) => Computer::change(|computer| computer.locked = *locked),
            Save::Delay(delay_ms) => {
                sink_id.and_then(|sink_id| settings::save_delay(sink_id, *delay_ms))
            }
            Save::Labels(labels) => {
                let stream_id = self.stream_id.ok_or_else(missing);
                stream_id.and_then(|stream_id| store::save_labels(stream_id, labels))
            }
        };
        if let Err(err) = &result {
            let message = format!("A change could not be saved: {err}");
            journal::write(Severity::Error, "not-saved", message, json!({}));
        }
        if let (Save::Delay(delay_ms), Ok(())) = (what, &result) {
            let delay = Duration::from_millis((*delay_ms).into());
            self.wires.port.set_delay(delay);
        }
        let saved = result.is_ok();
        let outcome = if saved {
            Outcome::Ok
        } else {
            Outcome::NotSaved
        };
        self.with_node(|node, now, out| node.saved(id, outcome, now, out));
        saved && matches!(what, Save::Connection(_) | Save::Address(_))
    }
}

/// Tells whether a file has changed: when, and how long it is.
fn time_of(path: PathBuf) -> Option<(SystemTime, u64)> {
    let file = std::fs::metadata(path).ok()?;
    Some((file.modified().ok()?, file.len()))
}

impl Network {
    pub fn start(config: NetworkConfig) -> Result<Self, String> {
        journal::open(config.program);
        let device_id = device_id()
            .map_err(|err| format!("this computer's identity could not be read: {err}"))?;
        let port = Port::open((Ipv4Addr::UNSPECIFIED, config.port).into())?;
        let sink = config.sink;
        if let Some(from) = sink.and_then(|sink| sink.from) {
            port.set_gate(Gate::From(from));
        }
        let epoch = Instant::now();
        let node = Node::new(
            NodeConfig {
                device_id,
                run_id: random_id() as u32,
                port: port.number(),
                sink: sink.map(|sink| SinkConfig {
                    sink_id: sink.sink_id,
                    channels: sink.channels,
                    manual: sink.from.is_some(),
                    least_delay_ms: sink.least_delay_ms,
                }),
                source: config.source.clone(),
                without_key: Gate::Anyone,
            },
            Box::new(random_id),
            0.0,
        );
        let (files, jobs) = channel();
        let core = Arc::new(Core {
            quit: AtomicBool::new(false),
            epoch,
            node: Mutex::new(node),
            wires: Wires {
                socket: Arc::clone(&port.socket),
                discovery: Mutex::default(),
                port: Arc::clone(&port.shared),
                targets: Arc::clone(&port.targets),
                sent_levels: Arc::clone(&port.sent_levels),
                files: Mutex::new(Some(files.clone())),
                epoch,
            },
            program: config.program,
            sink,
            stream_id: config.source.map(|source| source.stream_id),
            port: port.number(),
            device_id,
            notes: Mutex::default(),
        });
        // From here on, dropping this ends whatever was started.
        let mut network = Self {
            core,
            port,
            files: Some(files),
            threads: Vec::new(),
        };
        let core = Arc::clone(&network.core);
        network.spawn("OSA connect", move || core.talk())?;
        let core = Arc::clone(&network.core);
        network.spawn("OSA files", move || core.keep_files(&jobs))?;
        Ok(network)
    }

    fn spawn(&mut self, name: &str, work: impl FnOnce() + Send + 'static) -> Result<(), String> {
        let thread = std::thread::Builder::new().name(name.into()).spawn(work);
        let thread = thread.map_err(|err| format!("a thread could not be started: {err}"))?;
        self.threads.push(thread);
        Ok(())
    }

    pub fn port(&self) -> &Port {
        &self.port
    }

    /// Adds something to the report that only this kind of program knows.
    pub fn note(&self, name: &str, value: impl Into<Value>) {
        lock(&self.core.notes).insert(name.to_owned(), value.into());
    }

    /// Makes the options of this program part of its report, so that it can be started
    /// again in the same way.
    pub fn note_options(&self) {
        let options: Vec<String> = std::env::args().skip(1).collect();
        self.note("options", options);
    }

    pub fn device_id(&self) -> u64 {
        self.core.device_id
    }

    /// Always sends this program's audio to an address from the settings.
    pub fn set_fixed_target(&self, address: SocketAddr) {
        self.port.targets.set_fixed(address);
    }

    /// The device started giving audio, or stopped if `session_id` is 0.
    pub fn set_session(&self, session_id: u32, channels: u16) {
        self.core
            .with_node(|node, _, out| node.set_session(session_id, channels, out));
    }

    pub fn status(&self) -> NodeStatus {
        self.core.status()
    }

    /// Gives the status to other threads, for as long as this runs.
    pub fn watcher(&self) -> Watcher {
        Watcher(Arc::clone(&self.core))
    }

    /// Tells everything to end, without waiting for it.
    pub fn quit(&self) {
        self.core.quit.store(true, Release);
        self.port.shared.mailbox.wake();
        self.port.quit();
    }
}

impl Core {
    fn status(&self) -> NodeStatus {
        lock(&self.node).status(self.now())
    }
}

/// Reads a network's status.
#[derive(Clone)]
pub struct Watcher(Arc<Core>);

impl Watcher {
    pub fn status(&self) -> NodeStatus {
        self.0.status()
    }

    /// How long audio is held now, if anybody listens.
    pub fn delay(&self) -> Option<Duration> {
        self.0.wires.port.delay()
    }

    /// Where audio came from lately that was not let in.
    pub fn stray(&self) -> Option<SocketAddr> {
        self.0.wires.port.stray()
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.quit();
        *lock(&self.core.wires.files) = None;
        self.files = None;
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
