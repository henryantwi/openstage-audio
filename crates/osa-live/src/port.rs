//! A program's own UDP port, and the thread that sorts what arrives there.
//!
//! Audio, requests for lost packets and instructions all use the same port. Firewalls
//! then treat each of them as an answer to the others.
//!
//! The audio thread must never wait, so audio reaches it through a lock-free queue
//! and it does all the buffering itself.

use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::net::{SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::mpsc::{self, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use osa_control::Gate;
use osa_protocol::{MAX_PACKET_LEN, MediaPacket, PacketKind, StreamRef};
use osa_transport::{
    Controls, Levels, Player, PlayerStats, Requester, RequesterStats, prioritise_thread,
};
use rtrb::{Consumer, Producer, RingBuffer};
use socket2::{Domain, Protocol, SockRef, Socket, Type};

use crate::send::Targets;

/// About 680 ms of 48-channel audio, which is longer than the longest delay.
const QUEUE_PACKETS: usize = 4096;
const RECEIVE_BUFFER: usize = 4 << 20;
const SEND_BUFFER: usize = 1 << 20;
/// How often a quiet network thread checks whether it should stop.
const READ_TIMEOUT: Duration = Duration::from_millis(50);
/// How many requests for lost packets can wait. If there are more, receivers ask again.
const QUEUE_REQUESTS: usize = 64;
/// How many channels of a stream can be chosen from.
const SOURCE_CHANNELS: usize = osa_control::MAX_PATCH;
/// For how long audio may still come from somewhere that was just disconnected.
const LEAVING: Duration = Duration::from_secs(2);
/// The most channels of a stream that are measured.
const MEASURED_CHANNELS: usize = 256;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Packet {
    arrival: Instant,
    /// 0 means that the stream ends here, and another one may follow.
    length: usize,
    bytes: [u8; MAX_PACKET_LEN],
}

/// How to play what arrives.
#[derive(Clone, Copy, Debug)]
pub struct ListenConfig {
    /// Channels to play, each of which gets one channel of the stream.
    pub channels: usize,
    pub sample_rate: u32,
    /// How long to hold audio before playing it, unless `Port::set_delay` says otherwise.
    pub delay: Duration,
    /// The most audio that is played at once, which is therefore needed early.
    pub block: Duration,
}

/// Live counters, readable from any thread.
#[derive(Clone, Default)]
pub struct ReceiveStats {
    pub player: Arc<PlayerStats>,
    pub requests: Arc<RequesterStats>,
    /// Packets lost because the audio thread was not keeping up.
    pub dropped: Arc<AtomicU64>,
    /// The longest time between two packets since somebody last looked, in microseconds.
    pub(crate) longest_pause: Arc<AtomicU64>,
    sender: Arc<Mutex<Option<SocketAddr>>>,
}

impl ReceiveStats {
    /// Where the stream comes from, or came from last.
    pub fn sender(&self) -> Option<SocketAddr> {
        *lock(&self.sender)
    }
}

/// The audio thread's end: received audio, ready to play.
pub struct Feed {
    packets: Consumer<Packet>,
    player: Player,
    epoch: Instant,
    levels: Arc<Levels>,
    channels: usize,
}

impl Feed {
    /// How fast to ask for audio, compared with this computer's clock.
    pub fn speed(&self) -> f64 {
        self.player.speed()
    }

    /// Fills `out` with interleaved audio for a buffer that is due at `due`.
    pub fn render(&mut self, due: Instant, out: &mut [i32]) {
        // Only what is already waiting, so that this always ends.
        for _ in 0..self.packets.slots() {
            let Ok(chunk) = self.packets.read_chunk(1) else {
                break;
            };
            match chunk.as_slices().0.first() {
                Some(packet) if packet.length == 0 => self.player.forget(),
                Some(packet) => {
                    let arrival = packet.arrival.duration_since(self.epoch).as_secs_f64();
                    self.player.receive(&packet.bytes[..packet.length], arrival);
                }
                None => {}
            }
            chunk.commit_all();
        }
        let due = due.duration_since(self.epoch).as_secs_f64();
        self.player.render(due, out);
        self.levels.note(out, self.channels);
    }
}

/// The network thread's end of a `Feed`.
struct Path {
    packets: Producer<Packet>,
    requester: Requester,
    epoch: Instant,
    sender: Option<SocketAddr>,
    controls: Arc<Controls>,
    delay: Duration,
    block: Duration,
    last_arrival: Option<Instant>,
    stats: ReceiveStats,
    /// The player still has to be told that the stream ended.
    ended: bool,
}

impl Path {
    fn receive(&mut self, packet: Packet, source: SocketAddr) {
        let arrival = packet.arrival;
        let seconds = arrival.duration_since(self.epoch).as_secs_f64();
        let follows = self
            .requester
            .receive(&packet.bytes[..packet.length], seconds);
        self.pass_on_end();
        if self.ended || self.packets.push(packet).is_err() {
            self.stats.dropped.fetch_add(1, Relaxed);
        }
        if follows && let Some(last) = self.last_arrival.replace(arrival) {
            let pause = arrival.duration_since(last).as_micros() as u64;
            self.stats.longest_pause.fetch_max(pause, Relaxed);
        }
        if follows && self.sender != Some(source) {
            self.sender = Some(source);
            *lock(&self.stats.sender) = self.sender;
        }
    }

    fn end(&mut self) {
        self.requester.forget();
        self.sender = None;
        self.last_arrival = None;
        self.ended = true;
    }

    /// The player has to know before it gets anything of the next stream.
    fn pass_on_end(&mut self) {
        if self.ended {
            let end = Packet {
                arrival: Instant::now(),
                length: 0,
                bytes: [0; MAX_PACKET_LEN],
            };
            self.ended = self.packets.push(end).is_err();
        }
    }

    fn poll(&mut self, socket: &UdpSocket) {
        self.pass_on_end();
        let delay = self.controls.delay();
        if delay != self.delay {
            self.delay = delay;
            let early = delay.as_secs_f64() - self.block.as_secs_f64();
            self.requester.set_delay(early);
        }
        if let Some(sender) = self.sender {
            let seconds = self.epoch.elapsed().as_secs_f64();
            // If a request is lost, another one follows.
            self.requester
                .poll(seconds, |request| drop(socket.send_to(request, sender)));
        }
    }
}

pub(crate) struct Letter {
    pub from: SocketAddrV4,
    pub bytes: Vec<u8>,
}

/// Announcements and instructions that wait to be read.
///
/// Anyone can send them, so those from the other end of a connection go first and
/// have a place of their own. Otherwise a flood could end connections.
#[derive(Default)]
pub(crate) struct Mailbox {
    inside: Mutex<Letters>,
    arrived: Condvar,
}

#[derive(Default)]
struct Letters {
    friends: Vec<SocketAddrV4>,
    first: VecDeque<Letter>,
    others: VecDeque<Letter>,
}

impl Mailbox {
    const ROOM: usize = 64;

    fn put(&self, letter: Letter) {
        let mut inside = lock(&self.inside);
        let queue = if inside.friends.contains(&letter.from) {
            &mut inside.first
        } else {
            &mut inside.others
        };
        if queue.len() < Self::ROOM {
            queue.push_back(letter);
            self.arrived.notify_one();
        }
    }

    pub fn set_friends(&self, friends: Vec<SocketAddrV4>) {
        lock(&self.inside).friends = friends;
    }

    /// Waits a while for the next letter.
    pub fn take(&self, wait: Duration) -> Option<Letter> {
        let empty = |inside: &mut Letters| inside.first.is_empty() && inside.others.is_empty();
        let inside = lock(&self.inside);
        let waited = self.arrived.wait_timeout_while(inside, wait, empty);
        let (mut inside, _) = waited.unwrap_or_else(PoisonError::into_inner);
        let first = inside.first.pop_front();
        first.or_else(|| inside.others.pop_front())
    }

    pub fn wake(&self) {
        self.arrived.notify_all();
    }
}

type Request = (SocketAddr, Vec<u8>);

/// What the network thread has to pick up.
#[derive(Default)]
struct Changes {
    gate: Gate,
    path: Option<Path>,
    requests: Option<SyncSender<Request>>,
}

/// Audio that was not let in.
#[derive(Clone, Copy, Debug)]
struct Stray {
    from: SocketAddr,
    at: Instant,
}

pub(crate) struct Shared {
    quit: AtomicBool,
    /// Counts the changes, so that the thread only takes the lock when there are some.
    version: AtomicU64,
    changes: Mutex<Changes>,
    pub mailbox: Mailbox,
    epoch: Instant,
    /// When audio was last let in, in milliseconds since `epoch`, plus 1.
    last_audio: AtomicU64,
    /// Audio came from the right place, but from an unknown session.
    pub unknown_session: AtomicBool,
    stray: Mutex<Option<Stray>>,
    /// When it was last decided what to let in.
    decided: Mutex<Option<Instant>>,
    knobs: Mutex<Knobs>,
}

/// What `listen` returned last, and how it should play.
#[derive(Default)]
struct Knobs {
    delay: Option<Duration>,
    patch: Vec<u16>,
    listening: Option<Listening>,
}

/// Audio that is being played, as other threads see it.
#[derive(Clone)]
pub(crate) struct Listening {
    pub controls: Arc<Controls>,
    pub stats: ReceiveStats,
    pub levels: Arc<Levels>,
}

impl Shared {
    /// Changes how long audio is held, now and whenever somebody listens.
    pub fn set_delay(&self, delay: Duration) {
        let mut knobs = lock(&self.knobs);
        knobs.delay = Some(delay);
        if let Some(listening) = &knobs.listening {
            listening.controls.set_delay(delay);
        }
    }

    pub fn set_patch(&self, patch: &[u16]) {
        let mut knobs = lock(&self.knobs);
        if knobs.patch != patch {
            knobs.patch = patch.to_vec();
            if let Some(listening) = &knobs.listening {
                listening.controls.set_patch(patch);
            }
        }
    }

    /// How long audio is held now, or will be once somebody listens.
    pub fn delay(&self) -> Option<Duration> {
        let knobs = lock(&self.knobs);
        let now = knobs.listening.as_ref().map(|l| l.controls.delay());
        now.or(knobs.delay)
    }

    pub fn listening(&self) -> Option<Listening> {
        lock(&self.knobs).listening.clone()
    }

    /// For how long nothing was let in.
    pub fn quiet_for(&self) -> Option<Duration> {
        let last = self.last_audio.load(Relaxed).checked_sub(1)?;
        let now = self.epoch.elapsed();
        Some(now.saturating_sub(Duration::from_millis(last)))
    }

    fn change(&self, work: impl FnOnce(&mut Changes)) {
        work(&mut lock(&self.changes));
        self.version.fetch_add(1, Release);
    }

    pub fn set_gate(&self, gate: Gate) {
        *lock(&self.decided) = Some(Instant::now());
        self.change(|changes| changes.gate = gate);
    }

    pub fn stray(&self) -> Option<SocketAddr> {
        let stray = (*lock(&self.stray))?;
        (stray.at.elapsed() < Duration::from_secs(3)).then_some(stray.from)
    }

    pub fn audio_arrives(&self) -> bool {
        let last = self.last_audio.load(Relaxed);
        last != 0 && self.epoch.elapsed().as_millis() as u64 + 1 - last < 1000
    }
}

/// Frees the port when dropped.
pub struct Port {
    pub(crate) socket: Arc<UdpSocket>,
    pub(crate) shared: Arc<Shared>,
    pub(crate) targets: Arc<Targets>,
    /// Of the audio that is sent.
    pub(crate) sent_levels: Arc<Levels>,
    thread: Option<JoinHandle<()>>,
}

fn open(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(
        Domain::for_address(address),
        Type::DGRAM,
        Some(Protocol::UDP),
    )?;
    // Otherwise another program could take our packets away without a word.
    #[cfg(windows)]
    socket.set_exclusive_address(true)?;
    socket.bind(&address.into())?;
    Ok(socket.into())
}

impl Port {
    /// Opens a port that lets no audio in yet. Port 0 takes any free one.
    pub fn open(address: SocketAddr) -> Result<Self, String> {
        let number = address.port();
        let socket = open(address).map_err(|err| match err.kind() {
            ErrorKind::AddrInUse | ErrorKind::PermissionDenied => format!(
                "UDP port {number} is in use. Close the other program that uses OpenStage Audio."
            ),
            _ => format!("UDP port {number} could not be opened: {err}"),
        })?;
        socket
            .set_read_timeout(Some(READ_TIMEOUT))
            .and_then(|()| SockRef::from(&socket).set_recv_buffer_size(RECEIVE_BUFFER))
            .and_then(|()| SockRef::from(&socket).set_send_buffer_size(SEND_BUFFER))
            .map_err(|err| format!("the network could not be set up: {err}"))?;
        let socket = Arc::new(socket);
        let shared = Arc::new(Shared {
            quit: AtomicBool::new(false),
            version: AtomicU64::new(0),
            changes: Mutex::default(),
            mailbox: Mailbox::default(),
            epoch: Instant::now(),
            last_audio: AtomicU64::new(0),
            unknown_session: AtomicBool::new(false),
            stray: Mutex::default(),
            decided: Mutex::default(),
            knobs: Mutex::default(),
        });
        let (thread_socket, thread_shared) = (Arc::clone(&socket), Arc::clone(&shared));
        let thread = std::thread::Builder::new()
            .name("OSA receive".into())
            .spawn(move || receive(&thread_socket, &thread_shared))
            .map_err(|err| format!("a thread could not be started: {err}"))?;
        Ok(Self {
            socket,
            shared,
            targets: Arc::default(),
            sent_levels: Arc::new(Levels::new(MEASURED_CHANNELS)),
            thread: Some(thread),
        })
    }

    pub fn number(&self) -> u16 {
        self.socket.local_addr().map_or(0, |address| address.port())
    }

    /// Chooses which audio to let in. Programs that find their sources themselves
    /// leave this to `Network`.
    pub fn set_gate(&self, gate: Gate) {
        self.shared.set_gate(gate);
    }

    /// Changes how long audio is held before it is played.
    pub fn set_delay(&self, delay: Duration) {
        self.shared.set_delay(delay);
    }

    /// How long audio is held now, if anybody listens.
    pub fn delay(&self) -> Option<Duration> {
        Some(self.shared.listening()?.controls.delay())
    }

    /// Always sends this program's audio to an address from the settings.
    pub fn set_fixed_target(&self, address: SocketAddr) {
        self.targets.set_fixed(address);
    }

    /// Gets the audio that is let in from now on, instead of whoever got it before.
    pub fn listen(&self, config: ListenConfig) -> (Feed, ReceiveStats) {
        let (producer, packets) = RingBuffer::new(QUEUE_PACKETS);
        let mut knobs = lock(&self.shared.knobs);
        let delay = knobs.delay.unwrap_or(config.delay);
        let controls = Arc::new(Controls::new(config.channels, delay));
        controls.set_patch(&knobs.patch);
        let stored = config.channels.max(SOURCE_CHANNELS);
        let player = Player::with_controls(stored, config.sample_rate, Arc::clone(&controls));
        let early = delay.as_secs_f64() - config.block.as_secs_f64();
        let requester = Requester::for_player(early, config.sample_rate);
        let levels = Arc::new(Levels::new(config.channels));
        let stats = ReceiveStats {
            player: player.stats(),
            requests: requester.stats(),
            ..ReceiveStats::default()
        };
        knobs.listening = Some(Listening {
            controls: Arc::clone(&controls),
            stats: stats.clone(),
            levels: Arc::clone(&levels),
        });
        drop(knobs);
        let epoch = Instant::now();
        let path = Path {
            packets: producer,
            requester,
            epoch,
            sender: None,
            controls,
            delay,
            block: config.block,
            last_arrival: None,
            stats: stats.clone(),
            ended: false,
        };
        self.shared.change(|changes| changes.path = Some(path));
        let feed = Feed {
            packets,
            player,
            epoch,
            levels,
            channels: config.channels,
        };
        (feed, stats)
    }

    /// Gets what receivers ask for from now on, with their addresses.
    pub fn requests(&self) -> mpsc::Receiver<Request> {
        let (sender, requests) = sync_channel(QUEUE_REQUESTS);
        self.shared
            .change(|changes| changes.requests = Some(sender));
        requests
    }

    /// Where audio came from lately that was not let in.
    pub fn stray(&self) -> Option<SocketAddr> {
        self.shared.stray()
    }

    /// Tells the thread to end, without waiting for it.
    pub(crate) fn quit(&self) {
        self.shared.quit.store(true, Release);
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        self.quit();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

enum Verdict {
    Welcome,
    UnknownSession,
    Stray,
}

fn judge(gate: &Gate, packet: &[u8], from: SocketAddr) -> Verdict {
    match gate {
        Gate::Closed => Verdict::Stray,
        Gate::Anyone => Verdict::Welcome,
        Gate::From(address) if *address == from.ip() => Verdict::Welcome,
        Gate::From(_) => Verdict::Stray,
        Gate::Only {
            address,
            stream,
            session_id,
        } => match MediaPacket::parse(packet) {
            Ok(MediaPacket { header, .. })
                if from == SocketAddr::V4(*address)
                    && (header.device_id, header.stream_id)
                        == (stream.device_id, stream.stream_id) =>
            {
                if header.session_id == *session_id {
                    Verdict::Welcome
                } else {
                    Verdict::UnknownSession
                }
            }
            _ => Verdict::Stray,
        },
    }
}

fn stream_of(gate: &Gate) -> Option<StreamRef> {
    match gate {
        Gate::Only { stream, .. } => Some(*stream),
        _ => None,
    }
}

fn receive(socket: &UdpSocket, shared: &Shared) {
    prioritise_thread();
    let mut bytes = [0; MAX_PACKET_LEN];
    let (mut gate, mut path, mut requests) = (Gate::Closed, None::<Path>, None);
    let mut version = 0;
    while !shared.quit.load(Acquire) {
        let received = socket.recv_from(&mut bytes);
        // Only now, because waiting for the packet may have taken a while.
        let newest = shared.version.load(Acquire);
        if newest != version {
            version = newest;
            let mut changes = lock(&shared.changes);
            let same = gate == changes.gate
                || stream_of(&gate).is_some() && stream_of(&gate) == stream_of(&changes.gate);
            gate = changes.gate;
            if let Some(new) = changes.path.take() {
                path = Some(new);
            }
            if !same && let Some(path) = &mut path {
                path.end();
            }
            if let Some(new) = changes.requests.take() {
                requests = Some(new);
            }
        }
        match received {
            Ok((length, source)) => {
                let arrival = Instant::now();
                match (PacketKind::of(&bytes[..length]), source) {
                    (Some(PacketKind::Resend), _) => {
                        if let Some(requests) = &requests {
                            let _ = requests.try_send((source, bytes[..length].to_vec()));
                        }
                    }
                    (
                        Some(PacketKind::Announcement | PacketKind::Control),
                        SocketAddr::V4(from),
                    ) => {
                        let bytes = bytes[..length].to_vec();
                        shared.mailbox.put(Letter { from, bytes });
                    }
                    _ if length == 0 => {}
                    // Whatever else it is, the player counts it.
                    _ => match judge(&gate, &bytes[..length], source) {
                        Verdict::Welcome => {
                            let now = arrival.duration_since(shared.epoch).as_millis() as u64;
                            shared.last_audio.store(now + 1, Relaxed);
                            if let Some(path) = &mut path {
                                let packet = Packet {
                                    arrival,
                                    length,
                                    bytes,
                                };
                                path.receive(packet, source);
                            }
                        }
                        Verdict::UnknownSession => shared.unknown_session.store(true, Relaxed),
                        Verdict::Stray => note_stray(shared, source, arrival),
                    },
                }
            }
            Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
            // A packet too big to be ours, or somebody who has gone. Sleeping here
            // would let anyone hold up the audio.
            Err(err)
                if err.raw_os_error() == Some(10_040)
                    || err.kind() == ErrorKind::ConnectionReset => {}
            // Never spin on any other error.
            Err(_) => std::thread::sleep(Duration::from_millis(1)),
        }
        if let Some(path) = &mut path {
            path.poll(socket);
        }
    }
}

fn note_stray(shared: &Shared, from: SocketAddr, at: Instant) {
    let decided = *lock(&shared.decided);
    if decided.is_some_and(|decided| at.duration_since(decided) < LEAVING) {
        return;
    }
    let mut stray = lock(&shared.stray);
    let fresh = |stray: &Stray| at.duration_since(stray.at) < Duration::from_secs(1);
    if !stray.as_ref().is_some_and(fresh) {
        *stray = Some(Stray { from, at });
    }
}
