//! Receives packets on a thread of its own and hands them to the audio thread.
//!
//! The audio thread must never wait, so packets reach it through a lock-free
//! queue and it does all the buffering itself.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use osa_protocol::MAX_PACKET_LEN;
use osa_transport::{Player, PlayerStats, Requester, RequesterStats, prioritise_thread};
use rtrb::{Consumer, Producer, RingBuffer};
use socket2::SockRef;

use crate::engine::{INPUTS, SAMPLE_RATE};
use crate::settings::{Settings, write_status};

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
pub struct Network {
    quit: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Network {
    /// The DAW takes `buffer_frames` frames at a time.
    pub fn start(settings: &Settings, buffer_frames: usize) -> Result<(Self, Feed), String> {
        let port = settings.port;
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).map_err(|err| {
            if err.kind() == ErrorKind::AddrInUse {
                format!("UDP port {port} is in use. Close osa-receive or the other DAW.")
            } else {
                format!("UDP port {port} could not be opened: {err}")
            }
        })?;
        socket
            .set_read_timeout(Some(READ_TIMEOUT))
            .and_then(|()| SockRef::from(&socket).set_recv_buffer_size(SOCKET_BUFFER))
            .map_err(|err| format!("the network could not be set up: {err}"))?;

        let (producer, packets) = RingBuffer::new(QUEUE_PACKETS);
        let delay = f64::from(settings.delay_ms) / 1000.0;
        let player = Player::new(INPUTS, SAMPLE_RATE, delay);
        // A whole buffer is played at once, so its last frame is needed early.
        let buffer = buffer_frames as f64 / f64::from(SAMPLE_RATE);
        let requester = Requester::for_player(delay - buffer, SAMPLE_RATE);
        let stats = (player.stats(), requester.stats());
        let epoch = Instant::now();
        let feed = Feed {
            packets,
            player,
            epoch,
        };
        let dropped = Arc::new(AtomicU64::new(0));

        let mut network = Self {
            quit: Arc::default(),
            threads: Vec::new(),
        };
        let settings = *settings;
        let (quit, count) = (Arc::clone(&network.quit), Arc::clone(&dropped));
        network.spawn("OSA network", move || {
            receive(
                &socket, &settings, producer, requester, epoch, &count, &quit,
            );
        })?;
        let quit = Arc::clone(&network.quit);
        // Separate from receiving, because writing a file can take a while.
        network.spawn("OSA status", move || {
            report(&settings, &stats.0, &stats.1, &dropped, &quit);
        })?;
        Ok((network, feed))
    }

    fn spawn(&mut self, name: &str, work: impl FnOnce() + Send + 'static) -> Result<(), String> {
        let thread = std::thread::Builder::new().name(name.into()).spawn(work);
        self.threads
            .push(thread.map_err(|err| format!("a thread could not be started: {err}"))?);
        Ok(())
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.quit.store(true, Release);
        for thread in self.threads.drain(..) {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn receive(
    socket: &UdpSocket,
    settings: &Settings,
    mut producer: Producer<Packet>,
    mut requester: Requester,
    epoch: Instant,
    dropped: &AtomicU64,
    quit: &AtomicBool,
) {
    prioritise_thread();
    let mut bytes = [0; MAX_PACKET_LEN];
    let mut sender = None;
    while !quit.load(Acquire) {
        match socket.recv_from(&mut bytes) {
            Ok((length, source)) => {
                if settings.from.is_some_and(|from| from != source.ip()) {
                    continue;
                }
                let packet = Packet {
                    arrival: Instant::now(),
                    length,
                    bytes,
                };
                let seconds = packet.arrival.duration_since(epoch).as_secs_f64();
                if producer.push(packet).is_err() {
                    dropped.fetch_add(1, Relaxed);
                }
                if requester.receive(&bytes[..length], seconds) {
                    sender = Some(source);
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

fn report(
    settings: &Settings,
    stats: &PlayerStats,
    requests: &RequesterStats,
    dropped: &AtomicU64,
    quit: &AtomicBool,
) {
    loop {
        let stopped = quit.load(Acquire);
        let text = describe(settings, stats, requests, dropped.load(Relaxed), stopped);
        write_status(&text);
        if stopped {
            return;
        }
        std::thread::park_timeout(Duration::from_secs(1));
    }
}

fn describe(
    settings: &Settings,
    stats: &PlayerStats,
    requests: &RequesterStats,
    dropped: u64,
    stopped: bool,
) -> String {
    let state = if stopped {
        "stopped, because no DAW is using the driver".to_string()
    } else if stats.playing.load(Relaxed) {
        format!("playing {} channels", stats.channels.load(Relaxed))
    } else {
        format!("waiting for audio on UDP port {}", settings.port)
    };
    let asked = requests.asked.load(Relaxed);
    let recovered = requests.recovered.load(Relaxed);
    let resending = if requests.unanswered.load(Relaxed) {
        "not working. The sender may be out of date, busy, or unable to hear this computer"
    } else if requests.paused.load(Relaxed) {
        "paused for a moment, because the network is too busy for it to help"
    } else {
        "ready"
    };
    let milliseconds = |frames: u64| frames as f64 * 1000.0 / f64::from(SAMPLE_RATE);
    format!(
        "OpenStage Audio, updated every second while a DAW uses the driver\r\n\
         \r\n\
         State: {state}\r\n\
         Delay: {} ms\r\n\
         Played: {:.0} s\r\n\
         Silence from missing audio: {:.1} ms\r\n\
         Jumps after sudden timing changes: {}\r\n\
         Sender's clock compared with this one: {:+.1} ppm\r\n\
         \r\n\
         Packets received: {}\r\n\
         Packets still missing: {}\r\n\
         Packets asked for again: {asked}\r\n\
         Packets recovered by asking: {recovered}\r\n\
         Asking again: {resending}\r\n\
         Packets too late to play: {}\r\n\
         Packets in a format that cannot be played: {}\r\n\
         Packets dropped because the DAW was not keeping up: {dropped}\r\n",
        settings.delay_ms,
        milliseconds(stats.played_frames.load(Relaxed)) / 1000.0,
        milliseconds(stats.silent_frames.load(Relaxed)),
        stats.jumps.load(Relaxed),
        stats.clock_ppb.load(Relaxed) as f64 / 1000.0,
        stats.received.load(Relaxed),
        stats.lost.load(Relaxed),
        stats.late.load(Relaxed),
        stats.rejected.load(Relaxed),
    )
}
