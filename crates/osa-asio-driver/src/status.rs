//! Writes the status file while a DAW uses the driver.

use std::fmt::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::thread::JoinHandle;
use std::time::Duration;

use osa_live::{ReceiveStats, SendStats, Stats, Watcher, decibels};

use crate::engine::SAMPLE_RATE;
use crate::mix::MixSender;
use osa_live::settings::Settings;

use crate::settings::write_status;

/// What there is to report.
struct Scene {
    settings: Settings,
    received: Option<ReceiveStats>,
    sent: Arc<SendStats>,
    audio: Arc<Stats>,
    network: Watcher,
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
        mix: &MixSender,
        network: Watcher,
    ) -> Result<Self, String> {
        let scene = Scene {
            settings,
            received,
            sent: Arc::clone(&mix.sent),
            audio: Arc::clone(&mix.audio),
            network,
        };
        let quit = Arc::new(AtomicBool::new(false));
        let thread_quit = Arc::clone(&quit);
        let work = move || {
            loop {
                let stopped = thread_quit.load(Acquire);
                write_status(&scene.describe(stopped));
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

impl Scene {
    fn describe(&self, stopped: bool) -> String {
        let mut text =
            String::from("OpenStage Audio, updated every second while a DAW uses it\n\n");
        // Writing to a string cannot fail.
        let _ = self.write(&mut text, stopped);
        // Older versions of Notepad only understand Windows line endings.
        text.replace('\n', "\r\n")
    }

    fn write(&self, text: &mut String, stopped: bool) -> std::fmt::Result {
        let Some(received) = &self.received else {
            let state = if stopped {
                "stopped, because no DAW is using the driver"
            } else {
                "playing test tones"
            };
            writeln!(text, "State: {state}")?;
            return self.write_mix(text, stopped);
        };
        let network = self.network.status();
        if stopped {
            writeln!(text, "State: stopped, because no DAW is using the driver")?;
        } else if received.player.playing.load(Relaxed) {
            let channels = received.player.channels.load(Relaxed);
            let sender = received.sender();
            let sender = sender.map_or_else(String::new, |sender| sender.ip().to_string());
            match network.source().filter(|_| network.has_key) {
                Some(source) => {
                    writeln!(text, "State: playing {channels} channels of {source}")?;
                    writeln!(text, "Address of the sender: {sender}")?;
                }
                None => writeln!(text, "State: playing {channels} channels from {sender}")?,
            }
        } else {
            match self.settings.from {
                Some(from) => writeln!(text, "State: waiting for audio from {from}")?,
                None => writeln!(text, "State: {}", network.explain())?,
            }
            writeln!(text, "UDP port: {}", self.settings.port)?;
        }
        if let Some(stray) = self.network.stray().filter(|_| !stopped) {
            writeln!(
                text,
                "Ignored: audio from {}, because this computer is not connected to it",
                stray.ip()
            )?;
        }
        let delay = self.network.delay();
        let delay = delay.map_or(self.settings.delay_ms, |delay| delay.as_millis() as u32);
        describe_received(text, delay, received)?;
        self.write_mix(text, stopped)
    }

    fn write_mix(&self, text: &mut String, stopped: bool) -> std::fmt::Result {
        let mut listeners = self.network.status().explain_listeners();
        listeners.extend(self.settings.send_to.map(|address| address.to_string()));
        let listeners = match listeners.as_slice() {
            _ if stopped => "nobody, because no DAW is using the driver".into(),
            [] => "nobody. To hear it on another computer, run \"osa connect\"".into(),
            listeners => listeners.join(", "),
        };
        let levels = self.audio.take_live_peaks();
        let levels: Vec<_> = levels.into_iter().map(decibels).collect();
        write!(
            text,
            "\nMix: outputs 1 and 2 go to {listeners}\n\
             Mix level: {} dB\n\
             Mix packets sent: {}\n\
             Mix packets sent again: {}\n\
             Mix packets that could not be sent: {}\n\
             Mix lost because this computer was busy: {:.1} ms\n",
            levels.join(" and "),
            self.sent.packets.load(Relaxed),
            self.sent.resent.load(Relaxed),
            self.sent.failed.load(Relaxed),
            milliseconds(self.audio.dropped_frames.load(Relaxed)),
        )
    }
}

fn describe_received(
    text: &mut String,
    delay_ms: u32,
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
        delay_ms,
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
