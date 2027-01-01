//! Writes the status file while a DAW uses the driver.

use std::fmt::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::thread::JoinHandle;
use std::time::Duration;

use osa_live::{ReceiveStats, SendStats, Stats, decibels};

use crate::engine::SAMPLE_RATE;
use crate::mix::MixSender;
use crate::settings::{Settings, write_status};

struct Mix {
    target: SocketAddr,
    sent: Arc<SendStats>,
    audio: Arc<Stats>,
}

/// Writes a last status when dropped.
pub struct Reporter {
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Reporter {
    /// It has a thread of its own, because writing a file can take a while.
    pub fn start(
        settings: Settings,
        received: Option<ReceiveStats>,
        mix: Option<&MixSender>,
    ) -> Result<Self, String> {
        let mix = mix.map(|mix| Mix {
            target: mix.target,
            sent: Arc::clone(&mix.sent),
            audio: Arc::clone(&mix.audio),
        });
        let quit = Arc::new(AtomicBool::new(false));
        let thread_quit = Arc::clone(&quit);
        let work = move || {
            loop {
                let stopped = thread_quit.load(Acquire);
                write_status(&describe(
                    &settings,
                    received.as_ref(),
                    mix.as_ref(),
                    stopped,
                ));
                if stopped {
                    return;
                }
                std::thread::park_timeout(Duration::from_secs(1));
            }
        };
        let thread = std::thread::Builder::new()
            .name("OSA status".into())
            .spawn(work)
            .map_err(|err| format!("a thread could not be started: {err}"))?;
        Ok(Self {
            quit,
            thread: Some(thread),
        })
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        self.quit.store(true, Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn milliseconds(frames: u64) -> f64 {
    frames as f64 * 1000.0 / f64::from(SAMPLE_RATE)
}

fn describe(
    settings: &Settings,
    received: Option<&ReceiveStats>,
    mix: Option<&Mix>,
    stopped: bool,
) -> String {
    let mut text = String::from("OpenStage Audio, updated every second while a DAW uses it\n\n");
    let playing = received.is_some_and(|received| received.player.playing.load(Relaxed));
    let state = if stopped {
        "stopped, because no DAW is using the driver".to_string()
    } else if let Some(received) = received
        && playing
    {
        let channels = received.player.channels.load(Relaxed);
        format!("playing {channels} channels")
    } else if received.is_some() {
        format!("waiting for audio on UDP port {}", settings.port)
    } else {
        "playing test tones".to_string()
    };
    // Writing to a string cannot fail.
    let _ = writeln!(text, "State: {state}");
    if let Some(received) = received {
        let _ = describe_received(&mut text, settings, received);
    }
    let _ = describe_mix(&mut text, mix);
    // Older versions of Notepad only understand Windows line endings.
    text.replace('\n', "\r\n")
}

fn describe_received(
    text: &mut String,
    settings: &Settings,
    received: &ReceiveStats,
) -> std::fmt::Result {
    let (stats, requests) = (&received.player, &received.requests);
    let resending = if requests.unanswered.load(Relaxed) {
        "not working. The sender may be out of date, busy, or unable to hear this computer"
    } else if requests.paused.load(Relaxed) {
        "paused for a moment, because the network is too busy for it to help"
    } else {
        "ready"
    };
    write!(
        text,
        "Delay: {} ms\n\
         Played: {:.0} s\n\
         Silence from missing audio: {:.1} ms\n\
         Jumps after sudden timing changes: {}\n\
         Sender's clock compared with this one: {:+.1} ppm\n\
         \n\
         Packets received: {}\n\
         Packets still missing: {}\n\
         Packets asked for again: {}\n\
         Packets recovered by asking: {}\n\
         Asking again: {resending}\n\
         Packets too late to play: {}\n\
         Packets in a format that cannot be played: {}\n\
         Packets dropped because the DAW was not keeping up: {}\n",
        settings.delay_ms,
        milliseconds(stats.played_frames.load(Relaxed)) / 1000.0,
        milliseconds(stats.silent_frames.load(Relaxed)),
        stats.jumps.load(Relaxed),
        stats.clock_ppb.load(Relaxed) as f64 / 1000.0,
        stats.received.load(Relaxed),
        stats.lost.load(Relaxed),
        requests.asked.load(Relaxed),
        requests.recovered.load(Relaxed),
        stats.late.load(Relaxed),
        stats.rejected.load(Relaxed),
        received.dropped.load(Relaxed),
    )
}

fn describe_mix(text: &mut String, mix: Option<&Mix>) -> std::fmt::Result {
    let Some(mix) = mix else {
        return writeln!(
            text,
            "\nMix: not sent. To send it, set send_to in settings.txt"
        );
    };
    let levels = mix.audio.take_live_peaks();
    let levels: Vec<_> = levels.into_iter().map(decibels).collect();
    write!(
        text,
        "\nMix: sending outputs 1 and 2 to {}\n\
         Mix level: {} dB\n\
         Mix packets sent: {}\n\
         Mix packets sent again: {}\n\
         Mix packets that could not be sent: {}\n\
         Mix lost because this computer was busy: {:.1} ms\n",
        mix.target,
        levels.join(" and "),
        mix.sent.packets.load(Relaxed),
        mix.sent.resent.load(Relaxed),
        mix.sent.failed.load(Relaxed),
        milliseconds(mix.audio.dropped_frames.load(Relaxed)),
    )
}
