//! Sends audio to its receivers, and answers their requests for lost packets.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use osa_transport::{Levels, ResendQueue, StreamConfig, StreamSender, prioritise_thread};

use crate::Piece;
use crate::outbox::Outbox;
use crate::port::{Port, lock};

/// A pause of the sending thread that is worth telling the user about.
const LONG_PAUSE: Duration = Duration::from_millis(100);
/// When this far behind, new audio goes first and resending has to wait.
const RESEND_LAG: Duration = Duration::from_millis(5);

/// Where to send audio. This can change at any time.
#[derive(Default)]
pub struct Targets {
    /// Counts the changes, so that sending only takes the lock when there are some.
    version: AtomicU64,
    list: Mutex<TargetList>,
}

#[derive(Default)]
struct TargetList {
    /// From the settings. It gets audio whether it asks or not.
    fixed: Option<SocketAddr>,
    leased: Vec<(SocketAddr, Instant)>,
}

impl Targets {
    pub fn set_fixed(&self, address: SocketAddr) {
        lock(&self.list).fixed = Some(address);
        self.version.fetch_add(1, Release);
    }

    /// Sets who gets audio because they asked for it, and until when.
    pub(crate) fn set_leased(&self, leased: Vec<(SocketAddr, Instant)>) {
        lock(&self.list).leased = leased;
        self.version.fetch_add(1, Release);
    }

    fn list(&self) -> Vec<(SocketAddr, Option<Instant>)> {
        let list = lock(&self.list);
        let fixed = list.fixed.map(|address| (address, None));
        let leased = list.leased.iter();
        // Nobody gets everything twice.
        let leased = leased.filter(|(address, _)| Some(*address) != list.fixed);
        let leased = leased.map(|&(address, until)| (address, Some(until)));
        fixed.into_iter().chain(leased).collect()
    }
}

/// A receiver, as the sending thread sees it.
struct Listener {
    address: SocketAddr,
    until: Option<Instant>,
    asked: ResendQueue,
    outbox: Outbox,
}

/// Where the audio to send comes from.
pub trait Source {
    /// Call this once per block of time, then `read` until it returns None.
    fn tick(&mut self);

    /// Sending may run this late before the ticks that were missed are left out.
    fn max_lag(&self) -> Duration;

    /// The next piece to send now.
    fn read(&mut self) -> Option<Piece<'_>>;
}

impl<S: Source + ?Sized> Source for Box<S> {
    fn tick(&mut self) {
        (**self).tick();
    }

    fn max_lag(&self) -> Duration {
        (**self).max_lag()
    }

    fn read(&mut self) -> Option<Piece<'_>> {
        (**self).read()
    }
}

/// Live counters, readable while sending.
#[derive(Default)]
pub struct SendStats {
    /// New packets, not counting those sent again.
    pub packets: AtomicU64,
    pub resent: AtomicU64,
    /// Datagrams that were not valid requests for this stream.
    pub bad_requests: AtomicU64,
    /// Packets the system refused to send.
    pub failed: AtomicU64,
    /// New packets that the system refused to send to everybody.
    pub unsent: AtomicU64,
    /// Long pauses of the sending thread.
    pub pauses: AtomicU64,
}

/// How sending ended.
#[derive(Default)]
pub struct Totals {
    pub seconds: f64,
    pub bytes: u64,
    pub last_error: Option<io::Error>,
    /// The device stopped giving audio, without saying why.
    pub device_silent: bool,
}

/// How to send a stream.
pub struct Job {
    pub config: StreamConfig,
    pub socket: Arc<UdpSocket>,
    pub targets: Arc<Targets>,
    pub total_blocks: u64,
    pub resend: bool,
    /// Stop when the source has given no audio for this long.
    pub source_timeout: Option<Duration>,
    /// Where to note how loud it is.
    pub levels: Arc<Levels>,
}

impl Job {
    /// Sends from a port to its targets, for as long as the source gives audio.
    pub fn new(config: StreamConfig, port: &Port) -> Self {
        Self {
            config,
            socket: Arc::clone(&port.socket),
            targets: Arc::clone(&port.targets),
            total_blocks: u64::MAX,
            resend: true,
            source_timeout: None,
            levels: Arc::clone(&port.sent_levels),
        }
    }
}

/// Sends until `quit` is set, all blocks have gone out or the source stops.
/// `requests` comes from the port.
pub fn send(
    mut source: impl Source,
    job: &Job,
    requests: &Receiver<(SocketAddr, Vec<u8>)>,
    stats: &SendStats,
    quit: &AtomicBool,
) -> Totals {
    let mut stream = StreamSender::new(job.config);
    let mut totals = Totals::default();
    let (mut listeners, mut version) = (Vec::<Listener>::new(), None);
    let (mut bytes, mut last_error) = (0, None);
    // Returns whether it worked.
    let mut send = |packet: &[u8], outbox: &mut Outbox| match outbox.send(packet) {
        Ok(()) => {
            bytes += packet.len() as u64;
            true
        }
        Err(err) => {
            stats.failed.fetch_add(1, Relaxed);
            last_error = Some(err);
            false
        }
    };
    // Of those who get nothing more. Calling back what is still on the way would hold
    // up the others, and the system soon gives up on it by itself.
    let mut ending = Vec::<Outbox>::new();

    prioritise_thread();
    let block_frames = u64::from(job.config.frames_per_packet);
    let block_seconds = block_frames as f64 / f64::from(job.config.sample_rate);
    let block_time = Duration::from_secs_f64(block_seconds);
    let started = Instant::now();
    let mut due = started;
    let mut last_audio = started;
    let mut blocks = 0;
    while blocks < job.total_blocks && !quit.load(Relaxed) {
        due += block_time;
        let now = Instant::now();
        let lag = now.saturating_duration_since(due);
        if lag > LONG_PAUSE {
            stats.pauses.fetch_add(1, Relaxed);
        }
        if lag > source.max_lag() {
            due = now;
        }
        std::thread::sleep(due.saturating_duration_since(now));

        let newest = job.targets.version.load(Acquire);
        if version != Some(newest) {
            version = Some(newest);
            let gone = update(&mut listeners, job.targets.list(), &job.socket);
            ending.extend(gone.into_iter().map(|listener| listener.outbox));
        }
        // This thread checks the time itself, so that audio stops even if whatever
        // keeps the list has failed.
        let now = Instant::now();
        let over = |listener: &mut Listener| listener.until.is_some_and(|until| now >= until);
        let gone = listeners.extract_if(.., over);
        ending.extend(gone.map(|listener| listener.outbox));
        ending.retain_mut(|outbox| !outbox.is_empty());

        source.tick();
        while blocks < job.total_blocks
            && let Some(piece) = source.read()
        {
            last_audio = Instant::now();
            match piece {
                Piece::Audio(block) => {
                    job.levels.note(block, job.config.channels.into());
                    let count = |packet: &[u8]| {
                        if listeners.is_empty() {
                            return;
                        }
                        stats.packets.fetch_add(1, Relaxed);
                        let mut sent = false;
                        for listener in &mut listeners {
                            sent |= send(packet, &mut listener.outbox);
                        }
                        if !sent {
                            stats.unsent.fetch_add(1, Relaxed);
                        }
                    };
                    stream
                        .send_block(block, count)
                        .expect("a whole block always fits the packets");
                    blocks += 1;
                }
                Piece::Lost(frames) => {
                    stream.skip(frames);
                    blocks += frames / block_frames;
                }
            }
        }
        if job
            .source_timeout
            .is_some_and(|limit| last_audio.elapsed() > limit)
        {
            totals.device_silent = true;
            break;
        }

        for (from, request) in requests.try_iter() {
            // Only for those who get the audio anyway, and only to them. Otherwise a
            // forged request could aim traffic at someone else.
            let listener = listeners.iter_mut().find(|l| l.address == from);
            let valid = job.resend
                && listener.is_some_and(|listener| stream.request(&mut listener.asked, &request));
            if !valid {
                stats.bad_requests.fetch_add(1, Relaxed);
            }
        }
        for listener in &mut listeners {
            if started.elapsed() > due - started + RESEND_LAG {
                break;
            }
            let Listener { asked, outbox, .. } = listener;
            let resent = stream.resend(asked, |packet| {
                send(packet, outbox);
            });
            stats.resent.fetch_add(resent as u64, Relaxed);
        }
    }
    Totals {
        seconds: started.elapsed().as_secs_f64(),
        bytes,
        last_error,
        ..totals
    }
}

/// Takes over a new list, without forgetting what those who stay have asked for.
/// Returns the others.
fn update(
    listeners: &mut Vec<Listener>,
    list: Vec<(SocketAddr, Option<Instant>)>,
    socket: &Arc<UdpSocket>,
) -> Vec<Listener> {
    let mut old = std::mem::take(listeners);
    for (address, until) in list {
        let known = old.iter().position(|listener| listener.address == address);
        let listener = known.map(|index| old.swap_remove(index));
        let listener = listener.unwrap_or_else(|| Listener {
            address,
            until,
            asked: ResendQueue::default(),
            outbox: Outbox::new(socket, address),
        });
        listeners.push(Listener { until, ..listener });
    }
    old
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Paced, QueueWriter, Stats, queue};
    use osa_protocol::{MAX_PACKET_LEN, MediaPacket, ResendRequest, SampleFormat, SequenceRange};
    use socket2::SockRef;

    const FRAMES: u16 = 48;

    fn receiver() -> UdpSocket {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        SockRef::from(&receiver)
            .set_recv_buffer_size(1 << 20)
            .unwrap();
        let timeout = Some(Duration::from_secs(1));
        receiver.set_read_timeout(timeout).unwrap();
        receiver
    }

    /// A two-channel device, and a job that sends it.
    fn device(port: &Port, total_blocks: u64) -> (QueueWriter, Paced, Job) {
        let (writer, reader) = queue(2, 24_000, FRAMES.into(), &Arc::new(Stats::new(2)));
        let config = StreamConfig {
            device_id: 1,
            session_id: 1,
            stream_id: 0,
            sample_rate: 48_000,
            channels: 2,
            frames_per_packet: FRAMES,
            format: SampleFormat::Int24,
        };
        let job = Job {
            total_blocks,
            source_timeout: Some(Duration::from_millis(500)),
            ..Job::new(config, port)
        };
        (writer, Paced::new(reader), job)
    }

    fn port() -> Port {
        Port::open("127.0.0.1:0".parse().unwrap()).unwrap()
    }

    /// Receives the next packet and returns the block it belongs to.
    fn receive(receiver: &UdpSocket) -> u64 {
        let mut buffer = [0; MAX_PACKET_LEN];
        let length = receiver.recv(&mut buffer).unwrap();
        let packet = MediaPacket::parse(&buffer[..length]).unwrap();
        assert!(packet.samples().all(|sample| sample == 1 << 8));
        assert_eq!(packet.header.timestamp % 48, 0);
        packet.header.timestamp / 48
    }

    #[test]
    fn a_device_that_goes_quiet_ends_the_stream() {
        let (port, receiver) = (port(), receiver());
        port.targets.set_fixed(receiver.local_addr().unwrap());
        let (mut writer, source, job) = device(&port, u64::MAX);
        writer.push(&[1_i32 << 8; 2 * 9_610]);
        let (stats, quit) = (SendStats::default(), AtomicBool::new(false));
        let totals = send(source, &job, &port.requests(), &stats, &quit);
        assert!(totals.device_silent);
        assert_eq!(
            (stats.packets.into_inner(), stats.failed.into_inner()),
            (200, 0)
        );
        for block in 0..200 {
            assert_eq!(receive(&receiver), block);
        }
    }

    #[test]
    fn audio_lost_before_sending_leaves_a_gap_in_time() {
        let (port, receiver) = (port(), receiver());
        port.targets.set_fixed(receiver.local_addr().unwrap());
        let (mut writer, source, job) = device(&port, 640);
        let callback = [1_i32 << 8; 2 * 480];
        // The queue holds 500 blocks, so the last 130 of these 630 are lost.
        for _ in 0..63 {
            writer.push(&callback);
        }
        let device = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            writer.push(&callback);
        });
        let (stats, quit) = (SendStats::default(), AtomicBool::new(false));
        send(source, &job, &port.requests(), &stats, &quit);
        device.join().unwrap();
        assert_eq!(stats.packets.into_inner(), 510);
        for block in (0..500).chain(630..640) {
            assert_eq!(receive(&receiver), block);
        }
    }

    #[test]
    fn each_receiver_gets_its_own_answers_until_its_time_is_up() {
        let port = port();
        let address = port.socket.local_addr().unwrap();
        let [fixed, leased, stranger] = [(); 3].map(|()| receiver());
        port.targets.set_fixed(fixed.local_addr().unwrap());
        let until = Instant::now() + Duration::from_millis(600);
        let target = (leased.local_addr().unwrap(), until);
        port.targets.set_leased(vec![target]);
        let (mut writer, source, job) = device(&port, 1200);
        let requests = port.requests();
        let (stats, quit) = (SendStats::default(), AtomicBool::new(false));
        std::thread::scope(|scope| {
            let (job, stats, quit) = (&job, &stats, &quit);
            scope.spawn(move || send(source, job, &requests, stats, quit));
            scope.spawn(move || {
                // By the clock, since sleeping can take much longer than asked for.
                let started = Instant::now();
                for block in 0..1200 {
                    while started.elapsed() < Duration::from_millis(block) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    writer.push(&[1_i32 << 8; 96]);
                }
            });
            scope.spawn(|| {
                for block in 0..100 {
                    assert_eq!(receive(&leased), block);
                }
                let range = SequenceRange {
                    first: 10,
                    count: 3,
                };
                let mut request = [0; 100];
                let length = ResendRequest::encode(1, 1, 0, &[range], &mut request).unwrap();
                for socket in [&leased, &stranger] {
                    socket.send_to(&request[..length], address).unwrap();
                }
                let (mut again, mut newest) = (Vec::new(), 0);
                let mut buffer = [0; MAX_PACKET_LEN];
                while let Ok(length) = leased.recv(&mut buffer) {
                    let header = MediaPacket::parse(&buffer[..length]).unwrap().header;
                    if header.resent {
                        again.push(header.sequence);
                    }
                    newest = newest.max(header.sequence);
                }
                assert_eq!(again, [10, 11, 12]);
                assert!((300..900).contains(&newest), "{newest}");
            });
        });
        // The fixed one gets everything, once, and nobody else gets anything.
        for block in 0..1200 {
            assert_eq!(receive(&fixed), block);
        }
        stranger.set_nonblocking(true).unwrap();
        assert!(stranger.recv(&mut [0; 1452]).is_err());
        assert_eq!(stats.resent.into_inner(), 3);
        assert_eq!(stats.bad_requests.into_inner(), 1);
    }

    /// When the time of a computer that is gone is up, a lot is still on the way to it.
    /// See the test of `Outbox` for what to give in OSA_GONE.
    #[test]
    #[ignore = "needs a network"]
    fn giving_up_on_a_computer_holds_nobody_up() {
        struct Silence(bool);
        impl Source for Silence {
            fn tick(&mut self) {
                self.0 = true;
            }

            fn max_lag(&self) -> Duration {
                Duration::from_millis(500)
            }

            fn read(&mut self) -> Option<Piece<'_>> {
                std::mem::take(&mut self.0).then_some(Piece::Audio(&[0; 48 * 48]))
            }
        }

        let gone: SocketAddr = std::env::var("OSA_GONE").unwrap().parse().unwrap();
        let (port, here) = (
            Port::open("0.0.0.0:0".parse().unwrap()).unwrap(),
            receiver(),
        );
        port.targets.set_fixed(here.local_addr().unwrap());
        let (_, _, job) = device(&port, 6000);
        let job = Job {
            config: StreamConfig {
                channels: 48,
                ..job.config
            },
            source_timeout: None,
            ..job
        };
        let started = Instant::now();
        let gaps = std::thread::spawn(move || {
            prioritise_thread();
            let (mut last, mut gaps) = (Instant::now(), Vec::new());
            while here.recv(&mut [0; MAX_PACKET_LEN]).is_ok() {
                gaps.push((last.elapsed(), started.elapsed()));
                last = Instant::now();
            }
            gaps
        });
        // A new one is given up on every half second, as it is not always that many.
        let until = |n| started + Duration::from_millis(1500 + 500 * n);
        let address = |n| SocketAddr::new(gone.ip(), gone.port() + n);
        let leased = (0..8).map(|n| (address(n), until(u64::from(n)))).collect();
        port.targets.set_leased(leased);
        let (stats, quit) = (SendStats::default(), AtomicBool::new(false));
        send(Silence(false), &job, &port.requests(), &stats, &quit);
        let mut gaps = gaps.join().unwrap();
        gaps.retain(|(_, when)| *when > Duration::from_secs(1));
        gaps.sort();
        let failed = stats.failed.into_inner();
        println!("{failed} failed, longest gaps {:?}", gaps.last_chunk::<5>());
        assert_eq!(stats.unsent.into_inner(), 0);
        assert!(gaps.last().unwrap().0 < Duration::from_millis(15));
    }
}
