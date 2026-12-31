//! Sends audio to an OSA receiver: every input channel of an audio device, or test
//! tones that the receiver can check exactly.

mod source;
mod stream;

use std::error::Error;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{IsTerminal, Write};
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use cpal::traits::DeviceTrait;
use cpal::{FromSample, I24, SizedSample};
use osa_input::{
    QueueReader, Stats, choose_config, describe, find_device, listen, meter_rows, queue,
};
use osa_protocol::SampleFormat;
use osa_transport::{DEFAULT_PORT, StreamConfig, stay_awake};

use source::{Paced, Source, Tones};
use stream::{Job, Problems, Totals};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The only rate the OpenStage Audio driver plays.
const SAMPLE_RATE: u32 = 48_000;
/// One millisecond per packet.
const FRAMES: u16 = 48;
/// How much captured audio can wait while this computer is busy: half a second,
/// since receivers never hold audio for longer than that.
const QUEUE_FRAMES: usize = SAMPLE_RATE as usize / 2;
const MAX_CHANNELS: u16 = 256;

const USAGE: &str = "\
Sends every input channel of an audio device to an OSA receiver.
Without --device, it sends test tones instead.

Usage: osa-send <receiver address> [options]

  <receiver address>  For example 192.168.1.20 (port 47800 unless given)
  --device <name>     Device to capture, by any part of its name, or \"default\"
                      for the system's default input
  --host <name>       Only look in this audio system, such as ASIO or WASAPI.
                      Use ASIO for a mixing console, to get all its channels
  --channels <n>      Channels to send, 1 to 256
                      (default: the most the device offers, or 48 test tones)
  --seconds <n>       Stop after this long (default: until Ctrl+C)
  --no-resend         Do not send lost packets again when the receiver asks";

struct Options {
    target: SocketAddr,
    device: Option<String>,
    host: Option<String>,
    channels: Option<u16>,
    seconds: Option<f64>,
    resend: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn parse_options(mut args: impl Iterator<Item = String>) -> Result<Option<Options>> {
    let (mut target, mut device, mut host) = (None, None, None);
    let (mut channels, mut seconds, mut resend) = (None, None, true);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--help" | "-h" => return Ok(None),
            "--device" => device = Some(value()?),
            "--host" => host = Some(value()?),
            "--channels" => channels = Some(value()?.parse()?),
            "--seconds" => seconds = Some(value()?.parse()?),
            "--no-resend" => resend = false,
            _ if arg.starts_with('-') || target.is_some() => {
                return Err(format!("unexpected {arg:?}\n\n{USAGE}").into());
            }
            _ => target = Some(resolve(&arg)?),
        }
    }
    if channels.is_some_and(|channels| !(1..=MAX_CHANNELS).contains(&channels)) {
        return Err(format!("--channels must be from 1 to {MAX_CHANNELS}").into());
    }
    if seconds.is_some_and(|seconds: f64| seconds.is_nan() || seconds <= 0.0) {
        return Err("--seconds must be above zero".into());
    }
    if host.is_some() && device.is_none() {
        return Err("--host needs --device too, for example --device default".into());
    }
    let target = target.ok_or(format!("no receiver address given\n\n{USAGE}"))?;
    Ok(Some(Options {
        target,
        device,
        host,
        channels,
        seconds,
        resend,
    }))
}

fn resolve(text: &str) -> Result<SocketAddr> {
    let found = match text.to_socket_addrs() {
        Ok(mut addresses) => addresses.next(),
        Err(_) => (text, DEFAULT_PORT).to_socket_addrs()?.next(),
    };
    found.ok_or_else(|| format!("no address found for {text}").into())
}

/// A random number from the operating system's seed, which is enough for IDs.
fn random_id() -> u64 {
    RandomState::new().build_hasher().finish()
}

/// This computer's permanent ID, chosen the first time it is needed.
fn device_id() -> Result<u64> {
    let settings = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("HOME"));
    let folder = PathBuf::from(settings.ok_or("no folder for settings was found")?);
    let folder = folder.join("OpenStage Audio");
    let file = folder.join("device-id.txt");
    if let Ok(text) = std::fs::read_to_string(&file)
        && let Ok(id) = u64::from_str_radix(text.trim(), 16)
    {
        return Ok(id);
    }
    let id = random_id();
    std::fs::create_dir_all(&folder)?;
    std::fs::write(&file, format!("{id:016x}\n"))?;
    Ok(id)
}

/// A device that is being captured. It stops when this is dropped.
struct Capture {
    _stream: cpal::Stream,
    name: String,
    channels: u16,
    stats: Arc<Stats>,
    /// Set by an error that ends the audio.
    fatal: Arc<OnceLock<cpal::Error>>,
}

impl Capture {
    fn start(name: &str, options: &Options) -> Result<(Self, QueueReader)> {
        let name = (!name.eq_ignore_ascii_case("default")).then_some(name);
        let device = find_device(options.host.as_deref(), name)?;
        // Opening an ASIO device at another rate would change its clock, which could
        // interrupt a show. The rate is 0 if the driver does not know it yet.
        let current = device.default_input_config()?.sample_rate();
        if current != 0 && current != SAMPLE_RATE {
            return Err(format!(
                "the device runs at {current} Hz. Set it to {SAMPLE_RATE} Hz first"
            )
            .into());
        }
        let config = choose_config(&device, options.channels, SAMPLE_RATE)?;
        if config.channels() > MAX_CHANNELS {
            return Err(format!(
                "the device has {} channels. Choose up to {MAX_CHANNELS} with --channels",
                config.channels()
            )
            .into());
        }
        let format = config.sample_format();
        let config = config.config();
        match format {
            cpal::SampleFormat::I16 => Self::open::<i16>(&device, config),
            cpal::SampleFormat::I24 => Self::open::<I24>(&device, config),
            cpal::SampleFormat::I32 => Self::open::<i32>(&device, config),
            cpal::SampleFormat::F32 => Self::open::<f32>(&device, config),
            other => Err(format!("sample format {other} is not supported").into()),
        }
    }

    fn open<T: SizedSample + Send>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
    ) -> Result<(Self, QueueReader)>
    where
        i32: FromSample<T>,
    {
        let channels = config.channels;
        let stats = Arc::new(Stats::new(channels.into()));
        let fatal = Arc::new(OnceLock::new());
        let (mut writer, reader) = queue(channels.into(), QUEUE_FRAMES, FRAMES.into(), &stats);
        let push = move |samples: &[T]| writer.push(samples);
        let capture = Self {
            _stream: listen(device, config, &stats, &fatal, push)?,
            name: describe(device)?,
            channels,
            stats,
            fatal,
        };
        Ok((capture, reader))
    }

    /// Shows levels until sending ends or the device fails.
    fn watch(&self, problems: &Problems, ended: impl Fn() -> bool) {
        let started = Instant::now();
        let live = std::io::stdout().is_terminal();
        let mut drawn = false;
        let mut failed_before = 0;
        while !ended() && self.fatal.get().is_none() {
            std::thread::sleep(Duration::from_millis(200));
            if !live {
                continue;
            }
            let rows = meter_rows(&self.stats.take_live_peaks());
            if drawn {
                print!("\x1b[{}A", rows.len() + 1);
            }
            for row in rows {
                println!("\x1b[2K{row}");
            }
            let failed = problems.failed.load(Relaxed);
            let mut trouble = String::new();
            if failed > failed_before {
                trouble += "NETWORK DOWN, ";
            }
            failed_before = failed;
            if failed > 0 {
                trouble += &format!("{failed} packets not sent, ");
            }
            println!(
                "\x1b[2K{trouble}{:.0} s, {} glitches, {:.0} ms lost on this computer (Ctrl+C to stop)",
                started.elapsed().as_secs_f64(),
                self.stats.glitches(),
                self.lost_ms(),
            );
            let _ = std::io::stdout().flush();
            drawn = true;
        }
    }

    fn lost_ms(&self) -> f64 {
        let frames = self.stats.dropped_frames.load(Relaxed);
        frames as f64 * 1000.0 / f64::from(SAMPLE_RATE)
    }

    fn report(&self) {
        let peaks = self.stats.overall_peaks();
        println!("\nPeak level of each channel:");
        for row in meter_rows(&peaks) {
            println!("{row}");
        }
        println!(
            "\nCaptured {:.1} s from {}",
            self.stats.captured_frames.load(Relaxed) as f64 / f64::from(SAMPLE_RATE),
            self.name
        );
        println!(
            "Glitches reported by the system: {}, lost because this computer was busy: {:.1} ms",
            self.stats.glitches(),
            self.lost_ms()
        );
        if self.stats.glitches() > 0 {
            let times = self.stats.glitch_times(SAMPLE_RATE);
            println!("First glitches at: {times}");
        }
        if peaks.iter().all(|&peak| peak == 0.0) {
            println!("Every channel is completely silent. Check that the input is not muted.");
        }
    }
}

fn run() -> Result<()> {
    let Some(options) = parse_options(std::env::args().skip(1))? else {
        println!("{USAGE}");
        return Ok(());
    };
    let quit = Arc::new(AtomicBool::new(false));
    let on_ctrl_c = Arc::clone(&quit);
    ctrlc::set_handler(move || {
        // The second time, do not wait for an audio driver that may be stuck.
        if on_ctrl_c.swap(true, Relaxed) {
            std::process::exit(1);
        }
    })?;
    stay_awake();

    let socket = stream::open_socket(options.target)?;
    let device_id = device_id()?;
    let (capture, source, channels) = match &options.device {
        Some(name) => {
            let (capture, reader) = Capture::start(name, &options)?;
            let channels = capture.channels;
            println!(
                "Sending {channels} channels from {} to {} (Ctrl+C to stop)",
                capture.name, options.target
            );
            (Some(capture), Source::Device(Paced::new(reader)), channels)
        }
        None => {
            let channels = options.channels.unwrap_or(48);
            println!(
                "Sending {channels} channels of test tones to {} (Ctrl+C to stop)",
                options.target
            );
            let tones = Tones::new(channels.into());
            (None, Source::Tones(tones), channels)
        }
    };
    let job = Job {
        config: StreamConfig {
            device_id,
            session_id: random_id() as u32,
            stream_id: 0,
            sample_rate: SAMPLE_RATE,
            channels,
            frames_per_packet: FRAMES,
            format: SampleFormat::Int24,
        },
        socket,
        target: options.target,
        total_blocks: match options.seconds {
            Some(seconds) => (seconds * f64::from(SAMPLE_RATE) / f64::from(FRAMES)) as u64,
            None => u64::MAX,
        },
        resend: options.resend,
    };

    // Sending has a thread of its own, because writing to a console can block.
    let problems = Arc::new(Problems::default());
    let sending = {
        let (problems, quit) = (Arc::clone(&problems), Arc::clone(&quit));
        std::thread::spawn(move || stream::run(source, &job, &problems, &quit))
    };
    if let Some(capture) = &capture {
        capture.watch(&problems, || sending.is_finished());
        quit.store(true, Relaxed);
    }
    let totals = sending.join().expect("the sending thread panicked")?;

    if let Some(capture) = &capture {
        capture.report();
    }
    report(&totals, &problems, options.resend);
    if let Some(err) = capture.as_ref().and_then(|capture| capture.fatal.get()) {
        // Said now, because closing a driver whose device has gone can take a while.
        eprintln!("The audio device stopped. Closing it.");
        return Err(format!("the audio device stopped: {err}").into());
    }
    if totals.device_silent {
        eprintln!("The audio device gives no audio. Closing it.");
        return Err("the audio device stopped giving audio".into());
    }
    match totals.last_error {
        Some(err) => {
            let failed = problems.failed.load(Relaxed);
            Err(format!("{failed} packets could not be sent: {err}").into())
        }
        None => Ok(()),
    }
}

fn report(totals: &Totals, problems: &Problems, resend: bool) {
    let pauses = problems.pauses.load(Relaxed);
    println!(
        "Sent {} packets in {:.1} s ({:.1} Mbit/s)",
        totals.packets,
        totals.seconds,
        totals.bytes as f64 * 8.0 / totals.seconds / 1e6
    );
    if resend {
        println!(
            "Sent {} of them again, because the receiver asked",
            totals.resent
        );
    }
    if totals.bad_requests > 0 {
        println!(
            "Ignored {} packets that were not valid requests for this stream",
            totals.bad_requests
        );
    }
    if pauses > 0 {
        println!("This computer paused the sender {pauses} times for over 100 ms");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<Options>> {
        parse_options(args.iter().map(ToString::to_string))
    }

    #[test]
    fn a_device_is_only_captured_when_asked_for() {
        let options = parse(&["127.0.0.1"]).unwrap().unwrap();
        assert_eq!(options.device, None);
        assert_eq!(options.target.port(), DEFAULT_PORT);
        let options = parse(&["127.0.0.1:5", "--device", "wing", "--host", "asio"]);
        let options = options.unwrap().unwrap();
        assert_eq!(options.device.as_deref(), Some("wing"));
        assert_eq!(options.target.port(), 5);
    }

    #[test]
    fn bad_options_are_rejected() {
        for args in [
            &["--device", "wing"][..],
            &["127.0.0.1", "--device"],
            &["127.0.0.1", "--channels", "0"],
            &["127.0.0.1", "--channels", "257"],
            &["127.0.0.1", "--host", "asio"],
            &["127.0.0.1", "--seconds", "-1"],
            &["127.0.0.1", "--seconds", "nan"],
            &["127.0.0.1", "127.0.0.1"],
            &["127.0.0.1", "--nope"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }
}
