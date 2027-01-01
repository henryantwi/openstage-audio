//! Sends what the DAW plays to another computer.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Release};
use std::thread::JoinHandle;

use osa_live::{
    Job, Paced, QueueWriter, SendStats, Stats, device_id, open_socket, queue, random_id, send,
};
use osa_protocol::SampleFormat;
use osa_transport::StreamConfig;

use crate::engine::{OUTPUTS, SAMPLE_RATE};

/// Tells this stream from the one that `osa-send` sends on the same computer.
const STREAM_ID: u16 = 1;
/// One millisecond per packet.
const PACKET_FRAMES: u16 = SAMPLE_RATE as u16 / 1000;
/// How much audio can wait while this computer is busy: half a second.
const QUEUE_FRAMES: usize = SAMPLE_RATE as usize / 2;

/// Stops sending when dropped.
pub struct MixSender {
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub target: SocketAddr,
    pub sent: Arc<SendStats>,
    /// Levels, and audio lost on the way to the sending thread.
    pub audio: Arc<Stats>,
}

impl MixSender {
    /// Returns the end that the audio thread puts its audio in.
    pub fn start(target: SocketAddr) -> Result<(Self, QueueWriter), String> {
        let failed = |err| format!("the mix cannot be sent to {target}: {err}");
        let job = Job {
            config: StreamConfig {
                device_id: device_id().map_err(failed)?,
                session_id: random_id() as u32,
                stream_id: STREAM_ID,
                sample_rate: SAMPLE_RATE,
                channels: OUTPUTS as u16,
                frames_per_packet: PACKET_FRAMES,
                format: SampleFormat::Int24,
            },
            socket: open_socket(target).map_err(failed)?,
            target,
            total_blocks: u64::MAX,
            resend: true,
            // A DAW may take a long time over one buffer, and then carry on.
            source_timeout: None,
        };
        let audio = Arc::new(Stats::new(OUTPUTS));
        let (writer, reader) = queue(OUTPUTS, QUEUE_FRAMES, PACKET_FRAMES.into(), &audio);
        let (quit, sent) = (Arc::new(AtomicBool::new(false)), Arc::default());
        let (thread_quit, thread_sent) = (Arc::clone(&quit), Arc::clone(&sent));
        let thread = std::thread::Builder::new()
            .name("OSA mix".into())
            .spawn(move || {
                // Problems show up in the counters while it runs.
                let _ = send(Paced::new(reader), &job, &thread_sent, &thread_quit);
            })
            .map_err(failed)?;
        let sender = Self {
            quit,
            thread: Some(thread),
            target,
            sent,
            audio,
        };
        Ok((sender, writer))
    }
}

impl Drop for MixSender {
    fn drop(&mut self) {
        self.quit.store(true, Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
