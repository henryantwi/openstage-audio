//! Receives packets on a thread of its own and hands them to the audio thread.
//!
//! The audio thread must never wait, so packets reach it through a lock-free
//! queue and it does all the buffering itself.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use osa_protocol::MAX_PACKET_LEN;
use osa_transport::{Player, PlayerStats, Requester, RequesterStats, prioritise_thread};
use rtrb::{Consumer, Producer, RingBuffer};
use socket2::SockRef;

/// About 680 ms of 48-channel audio, which is longer than the longest delay.
const QUEUE_PACKETS: usize = 4096;
const SOCKET_BUFFER: usize = 4 << 20;
/// How often a quiet network thread checks whether it should stop.
const READ_TIMEOUT: Duration = Duration::from_millis(50);

struct Packet {
    arrival: Instant,
    length: usize,
    bytes: [u8; MAX_PACKET_LEN],
}

/// What to receive, and how to play it.
#[derive(Clone, Copy, Debug)]
pub struct ReceiveConfig {
    pub port: u16,
    /// Only accept packets from this address.
    pub from: Option<IpAddr>,
    /// Channels to play. Any others in the stream are left out.
    pub channels: usize,
    pub sample_rate: u32,
    /// How long to hold audio before playing it.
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
    sender: Arc<Mutex<Option<SocketAddr>>>,
}

impl ReceiveStats {
    /// Where the stream comes from, or came from last.
    pub fn sender(&self) -> Option<SocketAddr> {
        *self.sender.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The audio thread's end: received audio, ready to play.
pub struct Feed {
    packets: Consumer<Packet>,
    player: Player,
    epoch: Instant,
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
            if let Some(packet) = chunk.as_slices().0.first() {
                let arrival = packet.arrival.duration_since(self.epoch).as_secs_f64();
                self.player.receive(&packet.bytes[..packet.length], arrival);
            }
            chunk.commit_all();
        }
        let due = due.duration_since(self.epoch).as_secs_f64();
        self.player.render(due, out);
    }
}

/// Stops receiving, and frees the port, when dropped.
pub struct Receiver {
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    stats: ReceiveStats,
}

impl Receiver {
    pub fn start(config: ReceiveConfig) -> Result<(Self, Feed), String> {
        let port = config.port;
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).map_err(|err| {
            if err.kind() == ErrorKind::AddrInUse {
                format!("UDP port {port} is in use. Close the other program that receives audio.")
            } else {
                format!("UDP port {port} could not be opened: {err}")
            }
        })?;
        socket
            .set_read_timeout(Some(READ_TIMEOUT))
            .and_then(|()| SockRef::from(&socket).set_recv_buffer_size(SOCKET_BUFFER))
            .map_err(|err| format!("the network could not be set up: {err}"))?;

        let (producer, packets) = RingBuffer::new(QUEUE_PACKETS);
        let (delay, block) = (config.delay.as_secs_f64(), config.block.as_secs_f64());
        let player = Player::new(config.channels, config.sample_rate, delay);
        let requester = Requester::for_player(delay - block, config.sample_rate);
        let stats = ReceiveStats {
            player: player.stats(),
            requests: requester.stats(),
            ..ReceiveStats::default()
        };
        let epoch = Instant::now();
        let feed = Feed {
            packets,
            player,
            epoch,
        };
        let quit = Arc::new(AtomicBool::new(false));
        let (thread_quit, thread_stats) = (Arc::clone(&quit), stats.clone());
        let work = move || {
            receive(
                &socket,
                config.from,
                producer,
                requester,
                epoch,
                &thread_stats,
                &thread_quit,
            );
        };
        let thread = std::thread::Builder::new().name("OSA receive".into());
        let thread = thread
            .spawn(work)
            .map_err(|err| format!("a thread could not be started: {err}"))?;
        let receiver = Self {
            quit,
            thread: Some(thread),
            stats,
        };
        Ok((receiver, feed))
    }

    pub fn stats(&self) -> &ReceiveStats {
        &self.stats
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.quit.store(true, Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn receive(
    socket: &UdpSocket,
    only_from: Option<IpAddr>,
    mut producer: Producer<Packet>,
    mut requester: Requester,
    epoch: Instant,
    stats: &ReceiveStats,
    quit: &AtomicBool,
) {
    prioritise_thread();
    let mut bytes = [0; MAX_PACKET_LEN];
    let mut sender = None;
    while !quit.load(Acquire) {
        match socket.recv_from(&mut bytes) {
            Ok((length, source)) => {
                if only_from.is_some_and(|from| from != source.ip()) {
                    continue;
                }
                let packet = Packet {
                    arrival: Instant::now(),
                    length,
                    bytes,
                };
                let seconds = packet.arrival.duration_since(epoch).as_secs_f64();
                if producer.push(packet).is_err() {
                    stats.dropped.fetch_add(1, Relaxed);
                }
                if requester.receive(&bytes[..length], seconds) && sender != Some(source) {
                    sender = Some(source);
                    *stats.sender.lock().unwrap_or_else(PoisonError::into_inner) = sender;
                }
            }
            Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
            // A packet too big to be ours, or a sender that has gone. Sleeping
            // here would let anyone hold up the audio.
            Err(err)
                if err.raw_os_error() == Some(10_040)
                    || err.kind() == ErrorKind::ConnectionReset => {}
            // Never spin on any other error.
            Err(_) => std::thread::sleep(Duration::from_millis(1)),
        }
        if let Some(sender) = sender {
            let seconds = epoch.elapsed().as_secs_f64();
            // If a request is lost, another one follows.
            requester.poll(seconds, |request| drop(socket.send_to(request, sender)));
        }
    }
}
