//! Sends audio to an OSA receiver: every input channel of an audio device, or test
//! tones that the receiver can check exactly.
//!
//! Without a receiver's address, it waits for others to connect, and keeps running
//! whatever happens to the device.

mod restart;
mod screen;
mod tones;
mod trouble;

use std::error::Error;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use cpal::traits::DeviceTrait;
use cpal::{FromSample, I24, SizedSample};
use osa_control::SourceConfig;
use osa_input::{choose_config, describe, find_device, inputs, is_available, listen, meter_rows};
use osa_live::{
    Job, Network, NetworkConfig, Paced, Port, QueueReader, SendStats, Source, Stats, Totals,
    device_id, journal, load_code, queue, send, session_id, stop_requested,
};
use osa_protocol::SampleFormat;
use osa_transport::{DEFAULT_PORT, SEND_PORT, StreamConfig, stay_awake};

use screen::{say, warn};
use tones::Tones;
use trouble::{Counts, Trouble};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// What this is called in reports and logs.
const PROGRAM: &str = "osa-send";
/// The only rate the OpenStage Audio driver plays.
const SAMPLE_RATE: u32 = 48_000;
/// One millisecond per packet.
const FRAMES: u16 = 48;
/// How much captured audio can wait while this computer is busy: half a second,
/// since receivers never hold audio for longer than that.
const QUEUE_FRAMES: usize = SAMPLE_RATE as usize / 2;
const MAX_CHANNELS: u16 = 256;
/// A device that has given no audio for this long has stopped.
const DEVICE_TIMEOUT: Duration = Duration::from_secs(5);
/// Tells this stream from the DAW's mix on the same computer.
const STREAM_ID: u16 = 0;
/// How often to look for a device that is gone.
const RETRY_AFTER: Duration = Duration::from_secs(2);
/// A driver that takes longer than this to close or open a device hangs. Opening one
/// can rightly take a while. The first time, somebody may have to answer a question.
const CLOSING_TIMEOUT: Duration = Duration::from_secs(5);
const OPENING_TIMEOUT: Duration = Duration::from_secs(30);
const FIRST_TIMEOUT: Duration = Duration::from_secs(120);

const USAGE: &str = "\
Sends every input channel of an audio device to other computers.
Without --device, it sends test tones instead.

Usage: osa-send [receiver address] [options]

  Normally, leave the address out. It then keeps running, and sends to the
  computers that were connected to this one with \"osa connect\".

  [receiver address]  Only send to this computer, whether it asks or not, and stop
                      when the device does. For networks where the computers cannot
                      find each other. For example 192.168.1.20 (port 47800 unless
                      given)
  --device <name>     Device to capture, by any part of its name, or \"default\"
                      for the system's default input
  --host <name>       Only look in this audio system, such as ASIO or WASAPI.
                      Use ASIO for a mixing console, to get all its channels
  --channels <n>      Channels to send, 1 to 256
                      (default: the most the device offers, or 48 test tones)
  --seconds <n>       Stop after this long (default: until Ctrl+C)
  --port <n>          UDP port to use when there is no address (default: 47802)
  --no-resend         Do not send lost packets again when the receiver asks
  --check-options     Only check that these options make sense, and then stop
  --list-devices      Only print the devices that can be captured, as JSON";

#[derive(Debug)]
struct Options {
    /// Without one, whoever is connected gets the audio.
    target: Option<SocketAddr>,
    device: Option<String>,
    host: Option<String>,
    channels: Option<u16>,
    seconds: Option<f64>,
    port: u16,
    resend: bool,
    only_check: bool,
    only_list: bool,
}

fn main() -> ExitCode {
    let code = run().unwrap_or_else(|err| {
        warn(format!("error: {err}"));
        ExitCode::FAILURE
    });
    screen::finish();
    code
}

fn parse_options(mut args: impl Iterator<Item = String>) -> Result<Option<Options>> {
    let (mut target, mut device, mut host) = (None, None, None);
    let (mut channels, mut seconds, mut port, mut resend) = (None, None, None, true);
    let (mut only_check, mut only_list) = (false, false);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--help" | "-h" => return Ok(None),
            "--device" => device = Some(value()?),
            "--host" => host = Some(value()?),
            "--channels" => channels = Some(value()?.parse()?),
            "--seconds" => seconds = Some(value()?.parse()?),
            "--port" => port = Some(value()?.parse()?),
            "--no-resend" => resend = false,
            "--check-options" => only_check = true,
            "--list-devices" => only_list = true,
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
    if port.is_some() && target.is_some() {
        return Err("--port cannot be combined with a receiver address".into());
    }
    Ok(Some(Options {
        target,
        device,
        host,
        channels,
        seconds,
        port: port.unwrap_or(SEND_PORT),
        resend,
        only_check,
        only_list,
    }))
}

fn resolve(text: &str) -> Result<SocketAddr> {
    let found = match text.to_socket_addrs() {
        Ok(mut addresses) => addresses.next(),
        Err(_) => (text, DEFAULT_PORT).to_socket_addrs()?.next(),
    };
    found.ok_or_else(|| format!("no address found for {text}").into())
}

fn sending_troubles(stats: &SendStats) -> Counts {
    Counts {
        unsent: stats.unsent.load(Relaxed),
        pauses: stats.pauses.load(Relaxed),
        ..Counts::default()
    }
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
    fn watch(&self, sending: &SendStats, outlet: &Outlet, ended: impl Fn() -> bool) {
        let started = Instant::now();
        let live = screen::can_replace();
        let (mut failed_before, mut unsent_before) = (0, 0);
        let mut log = Log::default();
        let mut trouble_log = Trouble::new();
        while !ended() && self.fatal.get().is_none() {
            std::thread::sleep(Duration::from_millis(200));
            if matches!(outlet, Outlet::Managed(_)) {
                trouble_log.note(Counts {
                    glitches: self.stats.glitches(),
                    lost_ms: self.lost_ms() as u64,
                    ..sending_troubles(sending)
                });
            }
            if !live {
                log.note(outlet);
                continue;
            }
            let mut rows = meter_rows(&self.stats.take_live_peaks());
            rows.push(outlet.describe());
            let failed = sending.failed.load(Relaxed);
            let unsent = sending.unsent.load(Relaxed);
            let mut trouble = String::new();
            if unsent > unsent_before {
                trouble += "NETWORK DOWN, ";
            } else if failed > failed_before {
                trouble += "ONE COMPUTER CANNOT BE REACHED, ";
            }
            (failed_before, unsent_before) = (failed, unsent);
            if failed > 0 {
                trouble += &format!("{failed} packets not sent, ");
            }
            rows.push(format!(
                "{trouble}{:.0} s, {} glitches, {:.0} ms lost on this computer (Ctrl+C to stop)",
                started.elapsed().as_secs_f64(),
                self.stats.glitches(),
                self.lost_ms(),
            ));
            screen::show(rows);
        }
    }

    fn lost_ms(&self) -> f64 {
        let frames = self.stats.dropped_frames.load(Relaxed);
        frames as f64 * 1000.0 / f64::from(SAMPLE_RATE)
    }

    fn report(&self) {
        let peaks = self.stats.overall_peaks();
        say!("\nPeak level of each channel:");
        for row in meter_rows(&peaks) {
            say!("{row}");
        }
        say!(
            "\nCaptured {:.1} s from {}",
            self.stats.captured_frames.load(Relaxed) as f64 / f64::from(SAMPLE_RATE),
            self.name
        );
        say!(
            "Glitches reported by the system: {}, lost because this computer was busy: {:.1} ms",
            self.stats.glitches(),
            self.lost_ms()
        );
        if self.stats.glitches() > 0 {
            let times = self.stats.glitch_times(SAMPLE_RATE);
            say!("First glitches at: {times}");
        }
        if peaks.iter().all(|&peak| peak == 0.0) {
            say!("Every channel is completely silent. Check that the input is not muted.");
        }
    }
}

/// Where the audio leaves this computer.
enum Outlet {
    /// To one address from the command line.
    Fixed(Port, SocketAddr),
    /// To whoever is connected.
    Managed(Network),
}

impl Outlet {
    fn open(options: &Options) -> Result<Self> {
        let Some(target) = options.target else {
            let source = SourceConfig {
                stream_id: STREAM_ID,
                name: osa_control::stream_name(STREAM_ID),
                channels: 0,
                sample_rate: SAMPLE_RATE,
            };
            let network = Network::start(NetworkConfig {
                program: PROGRAM,
                port: options.port,
                sink: None,
                source: Some(source),
            })?;
            network.note_options();
            return Ok(Self::Managed(network));
        };
        let any = match target {
            SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
            SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
        };
        let port = Port::open(any)?;
        port.set_fixed_target(target);
        Ok(Self::Fixed(port, target))
    }

    fn port(&self) -> &Port {
        match self {
            Self::Fixed(port, _) => port,
            Self::Managed(network) => network.port(),
        }
    }

    fn set_session(&self, session_id: u32, channels: u16) {
        if let Self::Managed(network) = self {
            network.set_session(session_id, channels);
        }
    }

    fn describe(&self) -> String {
        let network = match self {
            Self::Fixed(_, target) => return format!("Going to {target}"),
            Self::Managed(network) => network,
        };
        let status = network.status();
        match status.explain_listeners().as_slice() {
            _ if status.is_starting => "Starting".into(),
            _ if !status.has_key => "Nobody can connect yet. Run \"osa pair\" first".into(),
            [] => "Nobody is listening yet. Connect with \"osa connect\"".into(),
            listeners => format!("Going to {}", listeners.join(", ")),
        }
    }
}

/// Prints where the audio goes each time that changes, when there is no live display.
#[derive(Default)]
struct Log(String);

impl Log {
    fn note(&mut self, outlet: &Outlet) {
        let text = outlet.describe();
        if text != self.0 {
            say!("{text}");
            self.0 = text;
        }
    }
}

/// Writes down why it does not run. Without a window, nobody would know.
fn not_started(problem: &impl ToString) {
    journal::open(PROGRAM);
    let message = format!("The sender did not start: {}", problem.to_string());
    let severity = journal::Severity::Error;
    journal::write(severity, "not-started", message, serde_json::Value::Null);
}

fn run() -> Result<ExitCode> {
    let arguments = || std::env::args().skip(1);
    let asks = ["--check-options", "--list-devices"];
    let only_asks = arguments().any(|argument| asks.contains(&argument.as_str()));
    let options = parse_options(arguments()).inspect_err(|problem| {
        if !only_asks {
            not_started(problem);
        }
    });
    let Some(options) = options? else {
        say!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };
    if options.only_list {
        say!("{}", serde_json::to_string(&inputs())?);
        return Ok(ExitCode::SUCCESS);
    }
    if options.only_check {
        // Whether the device is there does not matter, as it may come later.
        return match &options.host {
            Some(host) if !is_available(host) => {
                Err(format!("this osa-send was built without {}", host.to_uppercase()).into())
            }
            _ => Ok(ExitCode::SUCCESS),
        };
    }
    let before = restart::worked_before();
    if options.target.is_none() && before.is_none() {
        return restart::supervise();
    }
    work(&options, before.unwrap_or(0.0))?;
    Ok(ExitCode::SUCCESS)
}

/// How sending is going.
struct Progress {
    quit: Arc<AtomicBool>,
    /// When to stop.
    end: Option<Instant>,
    /// Whether opening the device was tried before.
    tried: bool,
}

impl Progress {
    fn left(&self) -> Option<Duration> {
        let end = self.end?;
        Some(end.saturating_duration_since(Instant::now()))
    }

    fn time_is_up(&self) -> bool {
        self.left() == Some(Duration::ZERO)
    }

    fn quit(&self) -> bool {
        self.quit.load(Relaxed) || stop_requested()
    }
}

/// Sends until the time is up or Ctrl+C. `before` is for how many seconds this has gone
/// on already.
fn work(options: &Options, before: f64) -> Result<()> {
    let quit = Arc::new(AtomicBool::new(false));
    let on_ctrl_c = Arc::clone(&quit);
    ctrlc::set_handler(move || {
        // The second time, do not wait for an audio driver that may be stuck.
        if on_ctrl_c.swap(true, Relaxed) {
            std::process::exit(1);
        }
    })?;
    stay_awake();

    let outlet = Outlet::open(options).inspect_err(|problem| {
        if options.target.is_none() {
            not_started(problem);
        }
    })?;
    let left = options.seconds.map(|seconds| (seconds - before).max(0.0));
    let left = left.and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    let mut progress = Progress {
        quit,
        end: left.and_then(|left| Instant::now().checked_add(left)),
        tried: before > 0.0,
    };
    if let Outlet::Fixed(..) = outlet {
        return send_once(options, &outlet, &mut progress);
    }
    if let Err(err) = load_code() {
        warn(format!(
            "This computer's system code cannot be read, so nobody can connect: {err}"
        ));
    }
    let mut last_problem = String::new();
    while !progress.time_is_up() {
        let result = send_once(options, &outlet, &mut progress);
        let Err(problem) = result else {
            return Ok(());
        };
        let problem = problem.to_string();
        // Not the same words every two seconds, all night.
        if problem != last_problem {
            let data = serde_json::json!({"device": options.device});
            journal::write(journal::Severity::Error, "device-failed", &problem, data);
            warn(format!(
                "{problem}\nTrying again every {} seconds.",
                RETRY_AFTER.as_secs()
            ));
            last_problem.clone_from(&problem);
        }
        let failed = Instant::now();
        while failed.elapsed() < RETRY_AFTER && !progress.quit() && !progress.time_is_up() {
            std::thread::sleep(Duration::from_millis(50));
        }
        if progress.quit() {
            return Ok(());
        }
        if progress.time_is_up() {
            return Err(problem.into());
        }
    }
    Ok(())
}

/// Sends until the time is up, Ctrl+C or the device fails.
fn send_once(options: &Options, outlet: &Outlet, progress: &mut Progress) -> Result<()> {
    let managed = matches!(outlet, Outlet::Managed(_));
    let limit = if progress.tried {
        OPENING_TIMEOUT
    } else {
        FIRST_TIMEOUT
    };
    progress.tried = true;
    let progress = &*progress;
    // How to end if the driver hangs, where `failed` says whether anything else did.
    let code = |failed: bool| match () {
        () if managed && !progress.quit() && !progress.time_is_up() => restart::AGAIN,
        () => u32::from(failed),
    };
    let (capture, source, channels): (_, Box<dyn Source + Send>, _) = match &options.device {
        Some(name) => {
            let open = || Capture::start(name, options);
            let (capture, reader) = if managed {
                restart::unless_stuck(limit, &|| code(!progress.quit()), open)?
            } else {
                open()?
            };
            let channels = capture.channels;
            if let Outlet::Managed(network) = outlet {
                network.note("device", capture.name.as_str());
                let message = format!("Capturing {channels} channels from {}", capture.name);
                let data = serde_json::json!({"device": capture.name, "channels": channels});
                journal::write(journal::Severity::Info, "device-opened", message, data);
            }
            say!(
                "Sending {channels} channels from {} (Ctrl+C to stop)",
                capture.name
            );
            (Some(capture), Box::new(Paced::new(reader)), channels)
        }
        None => {
            let channels = options.channels.unwrap_or(48);
            if let Outlet::Managed(network) = outlet {
                network.note("device", "test tones");
            }
            say!("Sending {channels} channels of test tones (Ctrl+C to stop)");
            let tones = Tones::new(channels.into());
            (None, Box::new(tones), channels)
        }
    };
    // What was spent on trying and starting again counts, if there was anything.
    let seconds = match outlet {
        Outlet::Fixed(..) => options.seconds,
        Outlet::Managed(_) => progress.left().map(|left| left.as_secs_f64()),
    };
    let config = StreamConfig {
        device_id: device_id()?,
        session_id: session_id(),
        stream_id: STREAM_ID,
        sample_rate: SAMPLE_RATE,
        channels,
        frames_per_packet: FRAMES,
        format: SampleFormat::Int24,
    };
    let job = Job {
        total_blocks: match seconds {
            Some(seconds) => (seconds * f64::from(SAMPLE_RATE) / f64::from(FRAMES)) as u64,
            None => u64::MAX,
        },
        resend: options.resend,
        source_timeout: Some(DEVICE_TIMEOUT),
        ..Job::new(config, outlet.port())
    };

    // Sending has a thread of its own, so that nothing holds it up.
    let stats = SendStats::default();
    let requests = outlet.port().requests();
    let stop = AtomicBool::new(false);
    outlet.set_session(config.session_id, channels);
    let totals = std::thread::scope(|scope| {
        let (job, sent, quit_sending) = (&job, &stats, &stop);
        let sending = scope.spawn(move || send(source, job, &requests, sent, quit_sending));
        let ended = || sending.is_finished() || progress.quit();
        match &capture {
            Some(capture) => capture.watch(&stats, outlet, ended),
            None => {
                let mut log = Log::default();
                let mut trouble = Trouble::new();
                while !ended() {
                    log.note(outlet);
                    if managed {
                        trouble.note(sending_troubles(&stats));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        stop.store(true, Relaxed);
        sending.join().expect("the sending thread panicked")
    });
    outlet.set_session(0, channels);

    if let Some(capture) = &capture {
        capture.report();
    }
    report(&totals, &stats, options.resend);
    let fatal = capture.as_ref().and_then(|capture| capture.fatal.get());
    let problem = match fatal {
        Some(err) => Some(format!("the audio device stopped: {err}")),
        None if totals.device_silent => Some("the audio device stopped giving audio".into()),
        None => None,
    };
    if let Some(problem) = &problem {
        // Said now, because closing a driver whose device has gone can take a while.
        warn(format!("{problem}. Closing it."));
    }
    let failed = problem.is_some() || options.target.is_some() && totals.last_error.is_some();
    restart::unless_stuck(CLOSING_TIMEOUT, &|| code(failed), || drop(capture));
    if let Some(problem) = problem {
        return Err(problem.into());
    }
    match totals.last_error {
        // Receivers come and go, and the others still got everything.
        Some(err) if options.target.is_some() => {
            let failed = stats.failed.load(Relaxed);
            Err(format!("{failed} packets could not be sent: {err}").into())
        }
        _ => Ok(()),
    }
}

fn report(totals: &Totals, stats: &SendStats, resend: bool) {
    let pauses = stats.pauses.load(Relaxed);
    let bad_requests = stats.bad_requests.load(Relaxed);
    say!(
        "Sent {} packets in {:.1} s ({:.1} Mbit/s)",
        stats.packets.load(Relaxed),
        totals.seconds,
        totals.bytes as f64 * 8.0 / totals.seconds / 1e6
    );
    if resend {
        say!(
            "Sent {} of them again, because the receiver asked",
            stats.resent.load(Relaxed)
        );
    }
    if bad_requests > 0 {
        say!("Ignored {bad_requests} packets that were not valid requests for this stream");
    }
    if pauses > 0 {
        say!("This computer paused the sender {pauses} times for over 100 ms");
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
        assert_eq!(options.target.unwrap().port(), DEFAULT_PORT);
        let options = parse(&["127.0.0.1:5", "--device", "wing", "--host", "asio"]);
        let options = options.unwrap().unwrap();
        assert_eq!(options.device.as_deref(), Some("wing"));
        assert_eq!(options.target.unwrap().port(), 5);
        let options = parse(&["--device", "wing"]).unwrap().unwrap();
        assert_eq!((options.target, options.port), (None, SEND_PORT));
    }

    #[test]
    fn bad_options_are_rejected() {
        for args in [
            &["127.0.0.1", "--device"][..],
            &["127.0.0.1", "--port", "5"],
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
