//! Sends audio to one receiver, and answers its requests for lost packets.

use std::io::{self, ErrorKind};
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::{Duration, Instant};

use osa_protocol::MAX_PACKET_LEN;
use osa_transport::{StreamConfig, StreamSender, prioritise_thread};
use socket2::SockRef;

use crate::Piece;

/// A pause of the sending thread that is worth telling the user about.
const LONG_PAUSE: Duration = Duration::from_millis(100);
/// When this far behind, new audio goes first and resending has to wait.
const RESEND_LAG: Duration = Duration::from_millis(5);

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

pub fn open_socket(target: SocketAddr) -> io::Result<UdpSocket> {
    let local = if target.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = UdpSocket::bind(local)?;
    SockRef::from(&socket).set_send_buffer_size(1 << 20)?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok(socket)
}

/// Reads what receivers send back and passes it to the sending thread.
fn listen(socket: &UdpSocket, requests: &SyncSender<Vec<u8>>, quit: &AtomicBool) {
    // Late answers are useless, so this must not wait for other programs.
    prioritise_thread();
    let mut buffer = [0; MAX_PACKET_LEN];
    while !quit.load(Relaxed) {
        match socket.recv_from(&mut buffer) {
            // If the queue is full, receivers ask again.
            Ok((length, _)) => drop(requests.try_send(buffer[..length].to_vec())),
            Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
            // Windows says so when the receiver is not running. It may start later.
            Err(err) if err.kind() == ErrorKind::ConnectionReset => {}
            // A datagram too big for the buffer, so not a request.
            Err(err) if err.raw_os_error() == Some(10_040) => {}
            // Whatever it is, never give up, and never spin.
            Err(_) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

/// How to send a stream.
pub struct Job {
    pub config: StreamConfig,
    pub socket: UdpSocket,
    pub target: SocketAddr,
    pub total_blocks: u64,
    pub resend: bool,
    /// Stop when the source has given no audio for this long.
    pub source_timeout: Option<Duration>,
}

/// Sends until `quit` is set, all blocks have gone out or the source stops. Then
/// sets `quit` itself.
pub fn send(
    source: impl Source,
    job: &Job,
    stats: &SendStats,
    quit: &Arc<AtomicBool>,
) -> io::Result<Totals> {
    let (sender, requests) = sync_channel(64);
    let listener = if job.resend {
        let (socket, quit) = (job.socket.try_clone()?, Arc::clone(quit));
        Some(std::thread::spawn(move || listen(&socket, &sender, &quit)))
    } else {
        None
    };
    let totals = run(source, job, stats, &requests, quit);
    quit.store(true, Relaxed);
    if let Some(listener) = listener {
        listener.join().expect("the listening thread panicked");
    }
    Ok(totals)
}

fn run(
    mut source: impl Source,
    job: &Job,
    stats: &SendStats,
    requests: &Receiver<Vec<u8>>,
    quit: &AtomicBool,
) -> Totals {
    let mut stream = StreamSender::new(job.config);
    let mut totals = Totals::default();
    let (mut bytes, mut last_error) = (0, None);
    let mut send = |packet: &[u8]| match job.socket.send_to(packet, job.target) {
        Ok(_) => bytes += packet.len() as u64,
        Err(err) => {
            stats.failed.fetch_add(1, Relaxed);
            last_error = Some(err);
        }
    };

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

        source.tick();
        while blocks < job.total_blocks
            && let Some(piece) = source.read()
        {
            last_audio = Instant::now();
            match piece {
                Piece::Audio(block) => {
                    let count = |packet: &[u8]| {
                        stats.packets.fetch_add(1, Relaxed);
                        send(packet);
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

        for request in requests.try_iter() {
            if !stream.request(&request) {
                stats.bad_requests.fetch_add(1, Relaxed);
            }
        }
        if started.elapsed() <= due - started + RESEND_LAG {
            let resent = stream.resend(&mut send) as u64;
            stats.resent.fetch_add(resent, Relaxed);
        }
    }
    Totals {
        seconds: started.elapsed().as_secs_f64(),
        bytes,
        last_error,
        ..totals
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Paced, QueueWriter, Stats, queue};
    use osa_protocol::{MediaPacket, SampleFormat};

    const FRAMES: u16 = 48;

    /// A two-channel device, a job that sends it, and the socket it arrives at.
    fn device(total_blocks: u64) -> (QueueWriter, Paced, Job, UdpSocket) {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        SockRef::from(&receiver)
            .set_recv_buffer_size(1 << 20)
            .unwrap();
        let timeout = Some(Duration::from_secs(1));
        receiver.set_read_timeout(timeout).unwrap();
        let target = receiver.local_addr().unwrap();
        let (writer, reader) = queue(2, 24_000, FRAMES.into(), &Arc::new(Stats::new(2)));
        let job = Job {
            config: StreamConfig {
                device_id: 1,
                session_id: 1,
                stream_id: 0,
                sample_rate: 48_000,
                channels: 2,
                frames_per_packet: FRAMES,
                format: SampleFormat::Int24,
            },
            socket: open_socket(target).unwrap(),
            target,
            total_blocks,
            resend: true,
            source_timeout: Some(Duration::from_millis(500)),
        };
        (writer, Paced::new(reader), job, receiver)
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
        let (mut writer, source, job, receiver) = device(u64::MAX);
        writer.push(&[1_i32 << 8; 2 * 9_610]);
        let quit = Arc::new(AtomicBool::new(false));
        let stats = SendStats::default();
        let totals = send(source, &job, &stats, &quit).unwrap();
        assert!(totals.device_silent);
        assert!(quit.load(Relaxed));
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
        let (mut writer, source, job, receiver) = device(640);
        let callback = [1_i32 << 8; 2 * 480];
        // The queue holds 500 blocks, so the last 130 of these 630 are lost.
        for _ in 0..63 {
            writer.push(&callback);
        }
        let device = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            writer.push(&callback);
        });
        let quit = Arc::new(AtomicBool::new(false));
        let stats = SendStats::default();
        send(source, &job, &stats, &quit).unwrap();
        device.join().unwrap();
        assert_eq!(stats.packets.into_inner(), 510);
        for block in (0..500).chain(630..640) {
            assert_eq!(receive(&receiver), block);
        }
    }
}
