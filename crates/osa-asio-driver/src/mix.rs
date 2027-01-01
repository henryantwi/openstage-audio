//! Sends what the DAW plays to the computers that ask for it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Release};
use std::thread::JoinHandle;

use osa_control::SourceConfig;
use osa_live::{Job, Network, Paced, QueueWriter, SendStats, Stats, queue, send, session_id};
use osa_protocol::SampleFormat;
use osa_transport::StreamConfig;

use crate::engine::{OUTPUTS, SAMPLE_RATE};

/// Tells this stream from the one that `osa-send` sends on the same computer.
const STREAM_ID: u16 = 1;
/// One millisecond per packet.
const PACKET_FRAMES: u16 = SAMPLE_RATE as u16 / 1000;
/// How much audio can wait while this computer is busy: half a second.
const QUEUE_FRAMES: usize = SAMPLE_RATE as usize / 2;

/// How other computers see the mix.
pub fn describe() -> SourceConfig {
    SourceConfig {
        stream_id: STREAM_ID,
        name: osa_control::stream_name(STREAM_ID),
        channels: OUTPUTS as u16,
        sample_rate: SAMPLE_RATE,
    }
}

/// Stops sending when dropped.
pub struct MixSender {
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub sent: Arc<SendStats>,
    /// Levels, and audio lost on the way to the sending thread.
    pub audio: Arc<Stats>,
}

impl MixSender {
    /// Returns the end that the audio thread puts its audio in.
    pub fn start(network: &Network) -> Result<(Self, QueueWriter), String> {
        let config = StreamConfig {
            device_id: network.device_id(),
            session_id: session_id(),
            stream_id: STREAM_ID,
            sample_rate: SAMPLE_RATE,
            channels: OUTPUTS as u16,
            frames_per_packet: PACKET_FRAMES,
            format: SampleFormat::Int24,
        };
        // A DAW may take a long time over one buffer, and then carry on. So unlike
        // other devices, this one is never given up on.
        let job = Job::new(config, network.port());
        let requests = network.port().requests();
        let audio = Arc::new(Stats::new(OUTPUTS));
        let (writer, reader) = queue(OUTPUTS, QUEUE_FRAMES, PACKET_FRAMES.into(), &audio);
        let (quit, sent) = (Arc::new(AtomicBool::new(false)), Arc::default());
        let (thread_quit, thread_sent) = (Arc::clone(&quit), Arc::clone(&sent));
        let thread = std::thread::Builder::new()
            .name("OSA mix".into())
            .spawn(move || {
                // Problems show up in the counters while it runs.
                let source = Paced::new(reader);
                send(source, &job, &requests, &thread_sent, &thread_quit);
            })
            .map_err(|err| format!("a thread could not be started: {err}"))?;
        network.set_session(config.session_id, OUTPUTS as u16);
        let sender = Self {
            quit,
            thread: Some(thread),
            sent,
            audio,
        };
        Ok((sender, writer))
    }

    /// Tells it to end, without waiting for that.
    pub fn quit(&self) {
        self.quit.store(true, Release);
    }
}

impl Drop for MixSender {
    fn drop(&mut self) {
        self.quit();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
