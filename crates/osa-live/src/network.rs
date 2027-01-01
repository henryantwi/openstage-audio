//! Finds other programs and keeps the connections to them, on threads of its own.

use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::mpsc::{self, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use osa_control::{
    Action, Connection, Gate, KeyState, Node, NodeConfig, NodeStatus, SinkConfig, SourceConfig,
};
use osa_protocol::MAX_PACKET_LEN;
use socket2::{Domain, Protocol, Socket, Type};

use crate::adapters::{adapters, discovery_port};
use crate::port::{Letter, Port, lock};
use crate::store::{self, Computer};
use crate::{device_id, random_id};

/// How often to look for work when nothing arrives.
const TICK: Duration = Duration::from_millis(20);
/// How often to look whether files or network connections have changed.
const LOOK_EVERY: Duration = Duration::from_secs(1);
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
}

#[derive(Clone, Debug)]
pub struct NetworkConfig {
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
    files: Option<mpsc::Sender<Connection>>,
    threads: Vec<JoinHandle<()>>,
}

/// What the threads share.
struct Core {
    quit: AtomicBool,
    epoch: Instant,
    node: Mutex<Node>,
    wires: Wires,
    sink_id: Option<u16>,
    device_id: u64,
}

/// How a node's decisions are carried out.
struct Wires {
    socket: Arc<UdpSocket>,
    discovery: Mutex<Option<UdpSocket>>,
    port: Arc<crate::port::Shared>,
    targets: Arc<crate::send::Targets>,
    files: Mutex<Option<mpsc::Sender<Connection>>>,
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
                Action::Save(connection) => {
                    if let Some(files) = &*lock(&self.files) {
                        let _ = files.send(connection);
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
    }

    /// Talks to the others.
    fn talk(&self) {
        let port = &self.wires.port;
        let mut reopen = f64::NEG_INFINITY;
        let mut wait = TICK;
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

    /// Reads and writes files and looks at the network adapters. Any of that can take
    /// long, and must not hold up the thread that keeps connections alive.
    fn keep_files(&self, jobs: &mpsc::Receiver<Connection>) {
        // Another program, such as a virus scanner, can have a file open for a moment.
        // So whatever cannot be read is tried again until it can.
        let mut knows_connection = self.load_connection();
        let mut code_changed = None;
        loop {
            knows_connection = knows_connection || self.load_connection();
            if let Ok(computer) = Computer::load() {
                lock(&self.node).set_computer(computer.name, computer.locked);
            }
            let adapters = adapters();
            self.with_node(|node, _, _| node.set_adapters(adapters));
            // Only when the file changes, since unsealing it takes a while.
            let changed = code_time();
            if code_changed != Some(changed) {
                let key = store::key_state();
                code_changed = (!matches!(key, KeyState::Unreadable)).then_some(changed);
                self.with_node(|node, _, out| node.set_key(key, out));
            }
            match jobs.recv_timeout(LOOK_EVERY) {
                Ok(connection) => knows_connection |= self.save(&connection),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Returns whether the program knows now what it should play.
    fn load_connection(&self) -> bool {
        let Some(sink_id) = self.sink_id else {
            return true;
        };
        let connection = store::load_connection(sink_id).ok();
        lock(&self.node).set_connection(connection)
    }

    /// Returns whether that worked.
    fn save(&self, connection: &Connection) -> bool {
        let Some(sink_id) = self.sink_id else {
            return false;
        };
        let saved = store::save_connection(sink_id, connection).is_ok();
        self.with_node(|node, now, out| node.saved(connection.revision, saved, now, out));
        saved
    }
}

/// Tells whether the system code has changed: when, and how long the file is.
fn code_time() -> Option<(SystemTime, u64)> {
    let file = std::fs::metadata(store::code_path().ok()?).ok()?;
    Some((file.modified().ok()?, file.len()))
}

impl Network {
    pub fn start(config: NetworkConfig) -> Result<Self, String> {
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
                }),
                source: config.source,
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
                files: Mutex::new(Some(files.clone())),
                epoch,
            },
            sink_id: sink.map(|sink| sink.sink_id),
            device_id,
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
