//! Connects the network to a sound card, and starts again when either breaks.

use std::cell::Cell;
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, ErrorKind, StreamConfig};
use osa_live::settings::Speakers;
use osa_live::{
    Computer, ListenConfig, Network, NetworkConfig, ReceiveStats, SinkSetup, decibels, journal,
    local_address,
};

use crate::output::{Meter, Output};
use crate::resample::CHANNELS;
use crate::{Options, Result, SAMPLE_RATE, Shared};

/// The most audio a sound card is expected to ask for at once. Packets have to be
/// repaired this much earlier than they are played.
const BLOCK: Duration = Duration::from_millis(15);
/// A sound card that has asked for nothing for this long has stopped.
const CARD_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_AFTER: Duration = Duration::from_secs(2);
const LOOK_EVERY: Duration = Duration::from_millis(200);
/// The quietest level that the bars show.
const QUIETEST_DB: f32 = -60.0;
const BAR_WIDTH: usize = 30;

/// Tells this program from the other destinations of this computer.
const SINK_ID: u16 = 1;

/// Plays until `ended` says so. Problems are shown, and then it tries again.
pub fn play(options: &Options, shared: &Shared, ended: &impl Fn() -> bool) {
    let config = || NetworkConfig {
        program: "osa-listen",
        port: options.port,
        sink: Some(SinkSetup {
            sink_id: SINK_ID,
            channels: CHANNELS as u16,
            from: options.from,
            adjustable: options.delay.is_none(),
            least_delay_ms: Speakers::LEAST_DELAY_MS,
        }),
        source: None,
    };
    // It outlives the sound card, so that the connection does too.
    let other = Cell::new(None);
    let start = || match Network::start(config()) {
        Ok(network) => Ok(Some(network)),
        // Otherwise this one would take over as soon as somebody stops the other.
        Err(_) if another_plays(options.port, &other) => Ok(None),
        Err(problem) => Err(problem.into()),
    };
    let network = match keep_trying(shared, ended, start) {
        Some(Some(network)) => {
            // Those were for a program that is gone. Before this, they could be for the one
            // that plays already.
            osa_live::forget_stop("osa-listen");
            network
        }
        Some(None) => {
            shared.show("The mix is played by another window already, so this one closes.".into());
            let shown = Instant::now();
            while shown.elapsed() < Duration::from_secs(4) && !ended() {
                std::thread::sleep(LOOK_EVERY);
            }
            return;
        }
        None => return,
    };
    network.note_options();
    // Again if somebody chose another device.
    while keep_trying(shared, ended, || {
        play_once(options, shared, &network, ended)
    }) == Some(true)
    {}
}

/// Whether another copy of this program has the port. One that crashed leaves a report
/// behind, so only one that wrote a new report since the last look counts.
fn another_plays(port: u16, last: &Cell<Option<String>>) -> bool {
    let report = osa_live::report::running("osa-listen");
    let Some(report) = report.filter(|report| report.port == port) else {
        last.set(None);
        return false;
    };
    let before = last.replace(Some(report.time.clone()));
    before.is_some_and(|before| before != report.time)
}

/// Returns None if it ended before it worked.
fn keep_trying<T>(
    shared: &Shared,
    ended: &impl Fn() -> bool,
    work: impl Fn() -> Result<T>,
) -> Option<T> {
    let mut last_problem = String::new();
    while !ended() {
        let problem = match work() {
            Ok(result) => return Some(result),
            Err(problem) => problem,
        };
        println!("{problem}");
        // Not the same words every two seconds, all night.
        let problem = problem.to_string();
        if problem != last_problem {
            let data = ().into();
            journal::write(journal::Severity::Error, "device-failed", &problem, data);
            last_problem.clone_from(&problem);
        }
        shared.show(format!("{problem}\n\nTrying again every few seconds."));
        let failed = Instant::now();
        while failed.elapsed() < RETRY_AFTER && !ended() {
            std::thread::sleep(LOOK_EVERY);
        }
    }
    None
}

/// Everything that can play, as JSON.
pub fn outputs() -> serde_json::Value {
    let host = cpal::default_host();
    let system = host.id().name();
    let devices = host.output_devices().into_iter().flatten();
    let show = |device: Device| {
        let configs = device.supported_output_configs().ok()?;
        let channels = configs.map(|config| config.channels()).max()?;
        let name = device.description().ok()?.name().to_owned();
        Some(serde_json::json!({"name": name, "system": system, "channels": channels}))
    };
    devices.filter_map(show).collect()
}

fn find_device(name: Option<&str>) -> Result<Device> {
    let host = cpal::default_host();
    let Some(wanted) = name else {
        let device = host.default_output_device();
        return device.ok_or_else(|| "This computer has nothing to play sound on.".into());
    };
    let mut names = Vec::new();
    for device in host.output_devices()? {
        let name = device.description()?.name().to_owned();
        if name.to_lowercase().contains(&wanted.to_lowercase()) {
            return Ok(device);
        }
        names.push(name);
    }
    let names = names.join("\n");
    Err(format!("No output has \"{wanted}\" in its name. Outputs found:\n{names}").into())
}

/// Returns whether another device is wanted now.
fn play_once(
    options: &Options,
    shared: &Shared,
    network: &Network,
    ended: &impl Fn() -> bool,
) -> Result<bool> {
    let saved = Speakers::load()?;
    // A device that was given when starting this goes first.
    let wanted = |saved: &Speakers| options.device.clone().or(saved.device.clone());
    let device = find_device(wanted(&saved).as_deref())?;
    let name = device.description()?.name().to_owned();

    let meter = Arc::new(Meter::default());
    let glitches = Arc::new(AtomicU64::new(0));
    let fatal = Arc::new(OnceLock::new());
    let (feed, stats) = network.port().listen(ListenConfig {
        channels: CHANNELS,
        sample_rate: SAMPLE_RATE,
        delay: options
            .delay
            .unwrap_or(Duration::from_millis(saved.delay_ms.into())),
        block: BLOCK,
    });
    let mut output = Output::new(feed, Arc::clone(&meter));
    let (glitch_count, failure) = (Arc::clone(&glitches), Arc::clone(&fatal));
    let stream = device.build_output_stream(
        StreamConfig {
            channels: CHANNELS as u16,
            sample_rate: SAMPLE_RATE,
            buffer_size: BufferSize::Default,
        },
        move |out: &mut [f32], _: &cpal::OutputCallbackInfo| output.fill(Instant::now(), out),
        move |err: cpal::Error| match err.kind() {
            ErrorKind::Xrun => {
                glitch_count.fetch_add(1, Relaxed);
            }
            ErrorKind::RealtimeDenied => {}
            _ => {
                let _ = failure.set(err);
            }
        },
        Some(Duration::from_secs(10)),
    )?;
    stream.play()?;
    network.note("device", name.as_str());
    journal::write(
        journal::Severity::Info,
        "device-opened",
        format!("Playing on {name}"),
        ().into(),
    );
    println!("Listening on UDP port {}, playing on {name}", options.port);

    let (mut buffers, mut last_buffer) = (0, Instant::now());
    let mut looked = Instant::now();
    let result = loop {
        if ended() {
            break Ok(false);
        }
        std::thread::sleep(LOOK_EVERY);
        if let Some(err) = fatal.get() {
            break Err(format!("The sound output \"{name}\" stopped: {err}").into());
        }
        let now = meter.buffers.load(Relaxed);
        if now != buffers {
            (buffers, last_buffer) = (now, Instant::now());
        } else if last_buffer.elapsed() > CARD_TIMEOUT {
            break Err(format!("The sound output \"{name}\" stopped.").into());
        }
        if looked.elapsed() > Duration::from_secs(1) {
            looked = Instant::now();
            // Another program can have the file open for a moment.
            if Speakers::load().is_ok_and(|now| wanted(&now) != wanted(&saved)) {
                break Ok(true);
            }
        }
        let levels = meter.take_peaks();
        shared.show(describe(options, network, &stats, levels, &name));
    };
    report(&stats, glitches.load(Relaxed));
    result
}

fn bar(peak: f32) -> String {
    let level = 20.0 * peak.max(1e-6).log10();
    let part = ((level - QUIETEST_DB) / -QUIETEST_DB).clamp(0.0, 1.0);
    let filled = (part * BAR_WIDTH as f32).round() as usize;
    "\u{2588}".repeat(filled) + &"\u{2591}".repeat(BAR_WIDTH - filled)
}

fn capitalised(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|first| first.to_ascii_uppercase());
    first.into_iter().chain(letters).collect()
}

fn milliseconds(frames: u64) -> f64 {
    frames as f64 * 1000.0 / f64::from(SAMPLE_RATE)
}

fn describe(
    options: &Options,
    network: &Network,
    stats: &ReceiveStats,
    levels: [f32; CHANNELS],
    device: &str,
) -> String {
    let mut text = String::new();
    let status = network.status();
    let sender = stats.sender().map(|sender| sender.ip());
    // Writing to a string cannot fail.
    let _ = match (sender, status.source().filter(|_| status.has_key)) {
        (Some(sender), source) if stats.player.playing.load(Relaxed) => match source {
            Some(source) => writeln!(text, "Playing {source} ({sender})"),
            None => writeln!(text, "Playing the mix from {sender}"),
        },
        _ => match options.from {
            Some(from) => writeln!(text, "Waiting for the mix from {from}"),
            None => writeln!(text, "{}", capitalised(&status.explain())),
        },
    };
    if let Some(stray) = network.port().stray() {
        let _ = writeln!(
            text,
            "Ignoring {}, which is not connected to this",
            stray.ip()
        );
    }
    let _ = writeln!(text);
    for (side, peak) in ["Left ", "Right"].iter().zip(levels) {
        let _ = writeln!(text, "{side} {} {:>4} dB", bar(peak), decibels(peak));
    }
    let port = match options.port {
        osa_transport::MIX_PORT => String::new(),
        port => format!(":{port}"),
    };
    let address = match local_address() {
        Some(address) => format!("{address}{port}"),
        None => "no network".to_owned(),
    };
    let name = Computer::load().map_or_else(|_| "?".into(), |computer| computer.name);
    let _ = write!(
        text,
        "\nSilence from missing audio: {:.0} ms\n\
         Lost packets repaired:      {}\n\
         Playing on:                 {device}\n\
         This computer:              {name} ({address})",
        milliseconds(stats.player.silent_frames.load(Relaxed)),
        stats.requests.recovered.load(Relaxed),
    );
    text
}

/// For logs, when the output goes to a file.
fn report(stats: &ReceiveStats, glitches: u64) {
    let (player, requests) = (&stats.player, &stats.requests);
    println!(
        "Played {:.1} s, {:.1} ms of silence, {} jumps, {glitches} glitches, clock {:+.1} ppm",
        milliseconds(player.played_frames.load(Relaxed)) / 1000.0,
        milliseconds(player.silent_frames.load(Relaxed)),
        player.jumps.load(Relaxed),
        player.clock_ppb.load(Relaxed) as f64 / 1000.0,
    );
    println!(
        "{} packets received, {} missing, {} asked for again, {} recovered, {} too late",
        player.received.load(Relaxed),
        player.lost.load(Relaxed),
        requests.asked.load(Relaxed),
        requests.recovered.load(Relaxed),
        player.late.load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_grow_with_the_level() {
        let filled = |peak| bar(peak).chars().filter(|&c| c == '\u{2588}').count();
        assert_eq!([0.0, 0.001, 1.0, 2.0].map(filled), [0, 0, 30, 30]);
        assert_eq!(filled(0.031_623), 15);
        assert_eq!(bar(0.1).chars().count(), BAR_WIDTH);
    }
}
